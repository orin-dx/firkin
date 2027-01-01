//! State one analysis pass shares across its worker threads: each file's parse, finished star-walk results and
//! directory stamps.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use camino::{Utf8Path, Utf8PathBuf};
use oxc_allocator::Allocator;
use rustc_hash::{FxHashMap, FxHashSet};

use super::AnalyzeContext;
use super::node::StarNode;
use super::parse::{SingleFileParse, parse_single_file};
use super::resolve::hash_dir_entries;
use crate::file_io::{ContentHash, FileStamp, read_snapshot, read_stamp};

/// One file's content stamp and parse, independent of where the star walk met it.
pub(super) struct FileFacts {
    pub(super) stamp: FileStamp,
    pub(super) hash: ContentHash,
    pub(super) parse: SingleFileParse,
}

/// A file's facts, or the message of the error that kept it from being read.
pub(super) type FactsOutcome = Result<Arc<FileFacts>, String>;

type DirStamp = Option<(FileStamp, ContentHash)>;

/// Per-pass memo. The pass reads and parses each file at most once, however many walks reach it and on however many
/// threads, and computes a file's star-walk result once whenever that result does not depend on the path that reached
/// it.
pub(super) struct RunMemo {
    /// Identifies this pass, so a result can tell whether an earlier pass computed it.
    pub(super) pass: u64,
    facts: Mutex<FxHashMap<Utf8PathBuf, Arc<OnceLock<FactsOutcome>>>>,
    nodes: RwLock<FxHashMap<Utf8PathBuf, Arc<StarNode>>>,
    dir_stamps: Mutex<FxHashMap<Utf8PathBuf, DirStamp>>,
    reported: Mutex<FxHashSet<Utf8PathBuf>>,
}

impl Default for RunMemo {
    fn default() -> Self {
        static NEXT_PASS: AtomicU64 = AtomicU64::new(0);
        Self {
            pass: NEXT_PASS.fetch_add(1, Ordering::Relaxed),
            facts: Mutex::default(),
            nodes: RwLock::default(),
            dir_stamps: Mutex::default(),
            reported: Mutex::default(),
        }
    }
}

impl RunMemo {
    /// Reads and parses `path` the first time any thread asks for it; later callers, and callers that arrive while
    /// the parse runs, get the same result.
    pub(super) fn facts(&self, path: &Utf8Path, allocator: &mut Allocator, ctx: &AnalyzeContext<'_>) -> FactsOutcome {
        let cell = {
            let mut guard = self.facts.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(guard.entry(path.to_owned()).or_default())
        };
        cell.get_or_init(|| {
            let snap = read_snapshot(path).map_err(|err| err.to_string())?;
            ctx.cache.record_parse();
            let parse = parse_single_file(allocator, path, &snap.content, ctx.strip_internal);
            Ok(Arc::new(FileFacts { stamp: snap.stamp, hash: snap.hash, parse }))
        })
        .clone()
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

    /// Whether `node` is the very result this pass recorded for its path, so it needs no revalidation.
    pub(super) fn holds(&self, node: &Arc<StarNode>) -> bool {
        self.node(&node.path).is_some_and(|held| Arc::ptr_eq(&held, node))
    }

    /// Whether this is the first time this pass reports `path`'s shared result.
    pub(super) fn first_report(&self, path: &Utf8Path) -> bool {
        let mut guard = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
        guard.insert(path.to_owned())
    }

    /// Stamps and hashes `dir` once per pass; `None` when it cannot be read.
    pub(super) fn dir_stamp(&self, dir: &Utf8Path) -> DirStamp {
        if let Some(known) = self.dir_stamps.lock().unwrap_or_else(PoisonError::into_inner).get(dir) {
            return *known;
        }
        let stamp = match (read_stamp(dir), hash_dir_entries(dir)) {
            (Ok(stamp), Ok(hash)) => Some((stamp, hash)),
            _ => None,
        };
        self.dir_stamps.lock().unwrap_or_else(PoisonError::into_inner).insert(dir.to_owned(), stamp);
        stamp
    }
}
