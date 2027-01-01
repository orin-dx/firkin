//! State one analysis pass shares across its worker threads: each file's facts and finished star-walk results.

use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use camino::{Utf8Path, Utf8PathBuf};
use oxc_allocator::Allocator;
use rustc_hash::{FxHashMap, FxHashSet};

use super::AnalyzeContext;
use super::cache::Lookup;
use super::node::StarNode;
use super::parse::{SingleFileParse, parse_single_file};
use crate::file_io::{ContentHash, FileSnapshot, FileStamp, read_snapshot};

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

    /// Whether this is the first time this pass reports `path`'s shared result.
    pub(super) fn first_report(&self, path: &Utf8Path) -> bool {
        let mut guard = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
        guard.insert(path.to_owned())
    }
}

fn load_facts(path: &Utf8Path, allocator: &mut Allocator, ctx: &AnalyzeContext<'_>) -> FactsOutcome {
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
