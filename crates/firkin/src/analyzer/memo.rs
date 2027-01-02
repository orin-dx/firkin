//! State one analysis pass shares across its worker threads: each file's facts and finished star-walk results.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use camino::{Utf8Path, Utf8PathBuf};
use oxc_allocator::Allocator;
use rustc_hash::{FxHashMap, FxHashSet};

use super::AnalyzeContext;
use super::cache::Lookup;
use super::node::StarNode;
use super::parse::{SingleFileParse, parse_single_file};
use crate::file_io::{ContentHash, FileSnapshot, FileStamp, read_snapshot};
use crate::types::LoadEffect;

/// One file's policy-free facts with the stamp and content hash of the bytes they were parsed from.
#[derive(Debug)]
pub(super) struct FileFacts {
    pub(super) path: Utf8PathBuf,
    pub(super) stamp: FileStamp,
    pub(super) hash: ContentHash,
    pub(super) parse: Arc<SingleFileParse>,
}

impl FileFacts {
    /// The same facts under the stamp of a read that found the same content.
    pub(super) fn restamped(&self, snap: &FileSnapshot) -> Self {
        Self { path: self.path.clone(), stamp: snap.stamp, hash: snap.hash, parse: Arc::clone(&self.parse) }
    }
}

/// A file's facts, or the message of the error that kept it from being read.
pub(super) type FactsOutcome = Result<Arc<FileFacts>, String>;

/// Per-pass memo. The pass reads and parses each file at most once, however many walks reach it and on however many
/// threads, and computes a file's star-walk result once whenever that result does not depend on the path that reached
/// it.
#[derive(Default)]
pub(super) struct RunMemo {
    facts: Mutex<FxHashMap<Utf8PathBuf, Arc<OnceLock<FactsOutcome>>>>,
    nodes: RwLock<FxHashMap<Utf8PathBuf, Arc<StarNode>>>,
    reported: Mutex<FxHashSet<Utf8PathBuf>>,
    /// Paths a relative re-export named that resolved to no file, and their directories.
    missing: Mutex<FxHashSet<Utf8PathBuf>>,
}

impl RunMemo {
    /// Takes `path`'s facts from the parse cache, or reads and parses it, the first time any thread asks for it; later
    /// callers, and callers that arrive while the parse runs, get the same result.
    pub(super) fn facts(&self, path: &Utf8Path, allocator: &mut Allocator, ctx: &AnalyzeContext<'_>) -> FactsOutcome {
        let cell = {
            let mut guard = self.facts.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(guard.entry(path.to_owned()).or_default())
        };
        cell.get_or_init(|| load_facts(path, allocator, ctx)).clone()
    }

    /// Returns the finished, path-independent star-walk result for `path`, if this pass has one.
    pub(super) fn node(&self, path: &Utf8Path) -> Option<Arc<StarNode>> {
        let guard = self.nodes.read().unwrap_or_else(PoisonError::into_inner);
        guard.get(path).cloned()
    }

    /// Records a path-independent result; a result another thread recorded first is kept, since both are equal.
    pub(super) fn insert_node(&self, node: &Arc<StarNode>) {
        let mut guard = self.nodes.write().unwrap_or_else(PoisonError::into_inner);
        guard.entry(node.path.clone()).or_insert_with(|| Arc::clone(node));
    }

    /// Records that a relative re-export named `path` and found no file there, so creating one changes the result.
    pub(super) fn note_missing(&self, path: &Utf8Path) {
        let mut guard = self.missing.lock().unwrap_or_else(PoisonError::into_inner);
        guard.insert(path.to_owned());
        if let Some(parent) = path.parent() {
            guard.insert(parent.to_owned());
        }
    }

    /// Every path this pass read or looked for, sorted: each file whose facts it asked for, whether or not the read
    /// succeeded, and each missing re-export target with its directory.
    pub(super) fn inputs(&self) -> Vec<Utf8PathBuf> {
        let mut inputs: Vec<Utf8PathBuf> = {
            let guard = self.facts.lock().unwrap_or_else(PoisonError::into_inner);
            guard.keys().cloned().collect()
        };
        inputs.extend(self.missing.lock().unwrap_or_else(PoisonError::into_inner).iter().cloned());
        inputs.sort();
        inputs.dedup();
        inputs
    }

    /// The paths this pass read whose module may have an effect at load, with how sure that is. A path whose read
    /// failed has a possible effect, since nothing shows it is free of one.
    pub(super) fn side_effect_modules(&self) -> BTreeMap<Utf8PathBuf, LoadEffect> {
        let guard = self.facts.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .iter()
            .filter_map(|(path, cell)| {
                let effect = match cell.get() {
                    Some(Ok(facts)) => facts.parse.load_effect,
                    Some(Err(_)) | None => Some(LoadEffect::Possible),
                };
                effect.map(|effect| (path.clone(), effect))
            })
            .collect()
    }

    /// Whether this is the first time this pass reports `path`'s shared result.
    pub(super) fn first_report(&self, path: &Utf8Path) -> bool {
        let mut guard = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
        guard.insert(path.to_owned())
    }
}

fn load_facts(path: &Utf8Path, allocator: &mut Allocator, ctx: &AnalyzeContext<'_>) -> FactsOutcome {
    // A peer barrel planned in this run is read from its plan, never from disk, and never enters the parse cache, whose
    // entries must match the bytes on disk.
    if let Some((_, content)) = ctx.peer_plans.iter().find(|(peer, _)| peer == path) {
        let parse = Arc::new(parse_single_file(allocator, path, content));
        let stamp = FileStamp { mtime: None, len: u64::try_from(content.len()).unwrap_or(u64::MAX) };
        return Ok(Arc::new(FileFacts {
            path: path.to_owned(),
            stamp,
            hash: ContentHash::of(content.as_bytes()),
            parse,
        }));
    }
    let key = (path.to_owned(), ctx.tsconfig_key.map(Utf8Path::to_path_buf));
    let previous = match ctx.cache.lookup(&key) {
        Lookup::Fresh(facts) => {
            ctx.cache.record_hit();
            return Ok(facts);
        }
        Lookup::Stale(facts) => Some(facts),
        Lookup::Missing => None,
    };
    let snap = read_snapshot(path).map_err(|err| err.to_string())?;
    // Same bytes under a new stamp, as after a touch: the facts hold.
    let same = previous.as_deref().filter(|prev| prev.hash == snap.hash).map(|prev| Arc::new(prev.restamped(&snap)));
    let facts = if let Some(same) = same {
        ctx.cache.record_hit();
        same
    } else {
        ctx.cache.record_parse();
        let parse = Arc::new(parse_single_file(allocator, path, &snap.content));
        let fresh = FileFacts { path: path.to_owned(), stamp: snap.stamp, hash: snap.hash, parse };
        ctx.cache.settle(previous.as_deref(), fresh)
    };
    ctx.cache.insert(key, Arc::clone(&facts));
    Ok(facts)
}
