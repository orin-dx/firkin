//! Content-verified parse cache keyed by file, `@internal` mode and tsconfig.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use camino::{Utf8Path, Utf8PathBuf};
use rustc_hash::FxHashMap;

use super::parse::RecordedImport;
use super::resolve::hash_dir_entries;
use crate::file_io::{ContentHash, FileStamp, read_snapshot, read_stamp};
use crate::types::{Diagnostic, ExportItem};

/// Owned, cacheable analysis result for a single root file and its transitive `export *` chain.
#[derive(Debug)]
pub(super) struct CachedAnalysis {
    pub(super) exports: Vec<ExportItem>,
    pub(super) internal_omitted: usize,
    pub(super) imports: Vec<(Utf8PathBuf, RecordedImport)>,
    pub(super) deps: Vec<(Utf8PathBuf, FileStamp, ContentHash)>,
    pub(super) dir_deps: Vec<(Utf8PathBuf, FileStamp, ContentHash)>,
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) star_cycles: Vec<Vec<Utf8PathBuf>>,
}

type ParseCacheKey = (Utf8PathBuf, bool, Option<Utf8PathBuf>);

/// Thread-safe parse cache keyed by normalized file path, `@internal` stripping mode, and tsconfig path.
///
/// Entries record the root file, every transitively visited `export *` target together with their
/// [`FileStamp`] and [`ContentHash`], and parent directory stamps for resolved star targets so
/// newly created shadowing files invalidate cached resolutions.
#[derive(Debug)]
pub struct ParseCache {
    entries: RwLock<FxHashMap<ParseCacheKey, Arc<CachedAnalysis>>>,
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

    pub(super) fn lookup(&self, key: &ParseCacheKey) -> Option<Arc<CachedAnalysis>> {
        // Clone the Arc and drop the read lock before touching the filesystem.
        let candidate = {
            let guard = self.entries.read().unwrap_or_else(PoisonError::into_inner);
            guard.get(key).cloned()
        }?;

        for (dir_path, saved_dir_stamp, saved_dir_hash) in &candidate.dir_deps {
            let Ok(current_stamp) = read_stamp(dir_path) else {
                return None;
            };
            if current_stamp == *saved_dir_stamp {
                continue;
            }
            let Ok(current_hash) = hash_dir_entries(dir_path) else {
                return None;
            };
            if current_hash != *saved_dir_hash {
                return None;
            }
        }

        for (dep_path, saved_stamp, saved_hash) in &candidate.deps {
            let Ok(current_stamp) = read_stamp(dep_path) else {
                return None;
            };
            if current_stamp == *saved_stamp {
                continue;
            }
            let Ok(snap) = read_snapshot(dep_path) else {
                return None;
            };
            if snap.hash != *saved_hash {
                return None;
            }
        }

        self.cache_hits.fetch_add(1, Ordering::Relaxed);
        Some(candidate)
    }

    pub(super) fn insert(&self, key: ParseCacheKey, analysis: Arc<CachedAnalysis>) {
        // Unbounded by design: there is one entry per analyzed file, and a cap would make every pass over a project
        // larger than the cap re-parse files it evicted.
        let mut guard = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        guard.insert(key, analysis);
    }

    pub(super) fn record_parse(&self) {
        self.files_parsed.fetch_add(1, Ordering::Relaxed);
    }
}
