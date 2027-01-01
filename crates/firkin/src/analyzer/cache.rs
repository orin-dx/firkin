//! Content-verified parse cache keyed by file, `@internal` mode and tsconfig.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use camino::{Utf8Path, Utf8PathBuf};
use rustc_hash::{FxHashMap, FxHashSet};

use super::memo::RunMemo;
use super::node::StarNode;
use super::resolve::hash_dir_entries;
use crate::file_io::{read_snapshot, read_stamp};

pub(super) type ParseCacheKey = (Utf8PathBuf, bool, Option<Utf8PathBuf>);

/// Thread-safe parse cache keyed by normalized file path, `@internal` stripping mode, and tsconfig path.
///
/// Each entry is one file's star-walk result. It shares the results of the files its `export *` declarations reach,
/// and each records its file's stamp and content hash plus the stamps of the directories its star targets resolved
/// in, so an edited file or a newly created shadowing file invalidates every entry that reached it.
#[derive(Debug)]
pub struct ParseCache {
    entries: RwLock<FxHashMap<ParseCacheKey, Arc<StarNode>>>,
    files_parsed: AtomicUsize,
    cache_hits: AtomicUsize,
}

impl Default for ParseCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ParseCache {
    /// Creates an empty [`ParseCache`].
    ///
    /// # Examples
    /// ```
    /// # use firkin::analyzer::ParseCache;
    /// let cache = ParseCache::new();
    /// assert_eq!(cache.stats(), (0, 0));
    /// ```
    pub fn new() -> Self {
        Self {
            entries: RwLock::new(FxHashMap::default()),
            files_parsed: AtomicUsize::new(0),
            cache_hits: AtomicUsize::new(0),
        }
    }

    /// Removes all cached analysis entries.
    ///
    /// # Examples
    /// ```
    /// # use firkin::analyzer::ParseCache;
    /// let cache = ParseCache::new();
    /// cache.clear();
    /// ```
    pub fn clear(&self) {
        let mut guard = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        guard.clear();
    }

    /// Removes cached analysis entries associated with `tsconfig_key`.
    ///
    /// # Examples
    /// ```
    /// # use camino::Utf8Path;
    /// # use firkin::analyzer::ParseCache;
    /// let cache = ParseCache::new();
    /// cache.invalidate_for_tsconfig(Utf8Path::new("/project/tsconfig.json"));
    /// ```
    pub fn invalidate_for_tsconfig(&self, tsconfig_key: &Utf8Path) {
        let mut guard = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        guard.retain(|(_, _, key_ts), _| key_ts.as_deref() != Some(tsconfig_key));
    }

    /// Returns `(files_parsed, cache_hits)` recorded by this cache.
    ///
    /// # Examples
    /// ```
    /// # use firkin::analyzer::ParseCache;
    /// let cache = ParseCache::new();
    /// assert_eq!(cache.stats(), (0, 0));
    /// ```
    pub fn stats(&self) -> (usize, usize) {
        (self.files_parsed.load(Ordering::Relaxed), self.cache_hits.load(Ordering::Relaxed))
    }

    /// Returns the entry for `key` when every file and directory it depends on is unchanged and it was computed
    /// under the same entry barrel exclusion. Nodes it shares are recorded in `memo`, so the pass validates each once.
    /// Hits are counted per analyzed root by [`Self::record_hit`], not here.
    pub(super) fn lookup(
        &self,
        key: &ParseCacheKey,
        own_barrel: Option<&Utf8Path>,
        memo: &RunMemo,
    ) -> Option<Arc<StarNode>> {
        // Clone the Arc and drop the read lock before touching the filesystem.
        let candidate = {
            let guard = self.entries.read().unwrap_or_else(PoisonError::into_inner);
            guard.get(key).cloned()
        }?;
        let validated = validate(&candidate, own_barrel, memo)?;
        for node in validated {
            memo.insert_node(&node);
        }
        Some(candidate)
    }

    pub(super) fn insert(&self, key: ParseCacheKey, analysis: Arc<StarNode>) {
        // Unbounded by design: there is one entry per analyzed file, and a cap would make every pass over a project
        // larger than the cap re-parse files it evicted.
        let mut guard = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        guard.insert(key, analysis);
    }

    pub(super) fn record_hit(&self) {
        self.cache_hits.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_parse(&self) {
        self.files_parsed.fetch_add(1, Ordering::Relaxed);
    }
}

/// Checks every node `root` reaches that this pass has not already validated. Returns the shareable nodes checked.
fn validate(root: &Arc<StarNode>, own_barrel: Option<&Utf8Path>, memo: &RunMemo) -> Option<Vec<Arc<StarNode>>> {
    let mut checked = Vec::new();
    let mut seen: FxHashSet<*const StarNode> = FxHashSet::default();
    let mut stack: Vec<&Arc<StarNode>> = vec![root];
    while let Some(node) = stack.pop() {
        if !seen.insert(Arc::as_ptr(node)) || memo.holds(node) {
            continue;
        }
        // A walk under another entry barrel followed this barrel, or refused to follow one it must now follow.
        let is_root = Arc::ptr_eq(node, root);
        if (!is_root && own_barrel == Some(node.path.as_path()))
            || node.skipped_barrel.as_deref().is_some_and(|skipped| own_barrel != Some(skipped))
        {
            return None;
        }
        if !dir_deps_unchanged(node) || !file_unchanged(node) {
            return None;
        }
        if node.shareable {
            checked.push(Arc::clone(node));
        }
        stack.extend(node.children());
    }
    Some(checked)
}

fn dir_deps_unchanged(node: &StarNode) -> bool {
    node.dir_deps.iter().all(|(dir_path, saved_stamp, saved_hash)| {
        let Ok(current_stamp) = read_stamp(dir_path) else {
            return false;
        };
        current_stamp == *saved_stamp || hash_dir_entries(dir_path).is_ok_and(|hash| hash == *saved_hash)
    })
}

fn file_unchanged(node: &StarNode) -> bool {
    let Ok(current_stamp) = read_stamp(&node.path) else {
        return false;
    };
    current_stamp == node.stamp || read_snapshot(&node.path).is_ok_and(|snap| snap.hash == node.hash)
}
