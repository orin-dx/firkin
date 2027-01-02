//! Unified execution session sharing the parse cache, tsconfig resolvers, and target resolution across projects.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use camino::Utf8PathBuf;
use rustc_hash::FxHashMap;

use crate::analyzer::ParseCache;
use crate::types::RunStats;

pub use crate::scanner::explain_file_decision;

mod entry;
mod members;
mod peers;
mod plan;
mod run;
mod target;
mod threads;
mod tsconfig_cache;

#[cfg(feature = "cli")]
pub(crate) use self::plan::MemberPlan;
pub use self::plan::WorkspacePlanResult;
pub use self::run::{aggregate_excluded_counts, aggregate_omitted_exports};
pub use self::target::{ExecutionTarget, LoadedWorkspaceDefaults, TargetRequest, resolve_execution_target};
use self::tsconfig_cache::CachedTsconfigEntry;

/// Stateful process-lifetime session holding the shared parse cache and per-tsconfig resolvers.
///
/// Both single-project and multi-project workspace runs execute through the same session.
#[derive(Debug, Default)]
pub struct Session {
    cache: ParseCache,
    tsconfigs: RwLock<FxHashMap<Utf8PathBuf, CachedTsconfigEntry>>,
    tsconfig_locks: Mutex<FxHashMap<Utf8PathBuf, Arc<Mutex<()>>>>,
    files_scanned: AtomicUsize,
    resolvers_created: AtomicUsize,
}

impl Session {
    /// Creates an empty session with a fresh parse cache and resolver cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears both the parse cache and cached tsconfig resolvers.
    pub fn clear_cache(&self) {
        self.cache.clear();
        if let Ok(mut guard) = self.tsconfigs.write() {
            guard.clear();
        }
    }

    /// Returns cumulative telemetry counters observed by this session.
    pub fn stats(&self) -> RunStats {
        let (files_parsed, cache_hits) = self.cache.stats();
        RunStats {
            files_scanned: self.files_scanned.load(Ordering::Relaxed),
            files_parsed,
            cache_hits,
            resolvers_created: self.resolvers_created.load(Ordering::Relaxed),
        }
    }

    /// Returns per-run telemetry counters observed since `baseline`.
    #[must_use]
    pub fn stats_since(&self, baseline: &RunStats) -> RunStats {
        self.stats().delta_since(baseline)
    }
}

#[cfg(test)]
mod tests;
