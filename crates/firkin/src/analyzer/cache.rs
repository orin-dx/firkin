//! Content-verified cache of policy-free module facts, keyed by file and tsconfig.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use camino::{Utf8Path, Utf8PathBuf};
use rustc_hash::FxHashMap;

use super::memo::FileFacts;
use crate::file_io::{FileSnapshot, read_stamp};

pub(super) type ParseCacheKey = (Utf8PathBuf, Option<Utf8PathBuf>);

/// One cached file and the last plan that read it.
#[derive(Debug)]
struct Slot {
    facts: Arc<FileFacts>,
    read_in: AtomicU64,
}

/// Thread-safe cache of module facts keyed by normalized file path and tsconfig path.
///
/// An entry holds what one file exports, re-exports and imports, with its stamp and content hash. It holds no entry
/// policy: the entry's own barrel and `@internal` stripping are applied to the facts on every analysis pass, so one
/// entry's settings can never leak into another entry's result. Entries a plan did not read are dropped after it by
/// [`Self::prune_unread`], so renamed and deleted files do not accumulate.
#[derive(Debug)]
pub struct ParseCache {
    entries: RwLock<FxHashMap<ParseCacheKey, Slot>>,
    /// Plan counter: each plan marks the entries it reads with its own number.
    plan: AtomicU64,
    files_parsed: AtomicUsize,
    cache_hits: AtomicUsize,
    facts_unchanged: AtomicUsize,
}

impl Default for ParseCache {
    fn default() -> Self {
        Self::new()
    }
}

/// What the cache knows about a file before it is read again.
pub(super) enum Lookup {
    /// The file's stamp is unchanged: the facts hold.
    Fresh(Arc<FileFacts>),
    /// The file changed on disk, or could not be stamped; these are the facts it had.
    Stale(Arc<FileFacts>),
    Missing,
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
            plan: AtomicU64::new(0),
            files_parsed: AtomicUsize::new(0),
            cache_hits: AtomicUsize::new(0),
            facts_unchanged: AtomicUsize::new(0),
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
        guard.retain(|(_, key_ts), _| key_ts.as_deref() != Some(tsconfig_key));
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

    /// Starts a plan and returns its number, which [`Self::prune_unread`] takes when the plan is done.
    ///
    /// # Examples
    /// ```
    /// # use firkin::analyzer::ParseCache;
    /// let cache = ParseCache::new();
    /// let plan = cache.begin_plan();
    /// assert_eq!(cache.begin_plan(), plan + 1);
    /// ```
    pub fn begin_plan(&self) -> u64 {
        self.plan.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Drops every entry for a file under one of `roots` that neither the plan numbered `plan` nor a later one has
    /// read. Files elsewhere belong to other projects' plans and are kept.
    ///
    /// A plan running concurrently on the same cache keeps what it read, since its number is later.
    ///
    /// # Examples
    /// ```
    /// # use camino::Utf8PathBuf;
    /// # use firkin::analyzer::ParseCache;
    /// let cache = ParseCache::new();
    /// let plan = cache.begin_plan();
    /// cache.prune_unread(plan, &[Utf8PathBuf::from("/project")]);
    /// ```
    pub fn prune_unread(&self, plan: u64, roots: &[Utf8PathBuf]) {
        let mut guard = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        guard.retain(|(path, _), slot| {
            slot.read_in.load(Ordering::Relaxed) >= plan || !roots.iter().any(|root| path.starts_with(root))
        });
    }

    /// Number of cached files.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.read().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// Number of re-parsed files whose facts equalled the cached ones, so the cached facts were kept.
    #[cfg(test)]
    pub(crate) fn facts_unchanged(&self) -> usize {
        self.facts_unchanged.load(Ordering::Relaxed)
    }

    /// Looks `key` up and checks the file's stamp, marking the entry as read by the current plan.
    pub(super) fn lookup(&self, key: &ParseCacheKey) -> Lookup {
        // Clone the Arc and drop the read lock before touching the filesystem.
        let candidate = {
            let guard = self.entries.read().unwrap_or_else(PoisonError::into_inner);
            let Some(slot) = guard.get(key) else {
                return Lookup::Missing;
            };
            slot.read_in.store(self.plan.load(Ordering::Relaxed), Ordering::Relaxed);
            Arc::clone(&slot.facts)
        };
        match read_stamp(&candidate.path) {
            Ok(stamp) if stamp == candidate.stamp => Lookup::Fresh(candidate),
            Ok(_) | Err(_) => Lookup::Stale(candidate),
        }
    }

    /// Facts for a file read again after [`Lookup::Stale`]: the cached ones when the content or the facts are
    /// unchanged, so a touch or an edit that changes no export keeps them; otherwise `None`, and the caller parses.
    pub(super) fn revalidate(&self, previous: &FileFacts, snap: &FileSnapshot) -> Option<Arc<FileFacts>> {
        (snap.hash == previous.hash).then(|| Arc::new(previous.restamped(snap)))
    }

    /// Records a parse of a file that had cached facts, keeping the cached facts when the new ones equal them.
    pub(super) fn settle(&self, previous: Option<&FileFacts>, fresh: FileFacts) -> Arc<FileFacts> {
        match previous {
            Some(previous) if previous.parse == fresh.parse => {
                self.facts_unchanged.fetch_add(1, Ordering::Relaxed);
                Arc::new(FileFacts { parse: Arc::clone(&previous.parse), ..fresh })
            }
            Some(_) | None => Arc::new(fresh),
        }
    }

    pub(super) fn insert(&self, key: ParseCacheKey, facts: Arc<FileFacts>) {
        // Unbounded by design: there is one entry per file the last plan read, and a cap would make every pass over a
        // project larger than the cap re-parse files it evicted.
        let read_in = AtomicU64::new(self.plan.load(Ordering::Relaxed));
        let mut guard = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        guard.insert(key, Slot { facts, read_in });
    }

    pub(super) fn record_hit(&self) {
        self.cache_hits.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_parse(&self) {
        self.files_parsed.fetch_add(1, Ordering::Relaxed);
    }
}
