//! Session-scoped tsconfig cache, keyed by normalized path and invalidated by stamps of the config and its `extends` chain.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use super::Session;
use crate::config::find_nearest_package_json_path;
use crate::error::Result;
use crate::file_io::{self, ContentHash, FileStamp, canonicalize_best_effort, read_snapshot, read_stamp};
use crate::tsconfig::{LoadedTsconfig, load_tsconfig};
use camino::{Utf8Path, Utf8PathBuf};
use oxc_resolver::Resolver;

pub(super) type CachedTsconfig = Arc<(LoadedTsconfig, Arc<Resolver>)>;

#[derive(Debug)]
pub(super) struct CachedTsconfigEntry {
    value: CachedTsconfig,
    deps: Vec<(Utf8PathBuf, FileStamp, ContentHash)>,
}

impl CachedTsconfigEntry {
    fn is_fresh(&self) -> bool {
        for (path, cached_stamp, cached_hash) in &self.deps {
            let Ok(current_stamp) = read_stamp(path) else {
                return false;
            };
            if current_stamp == *cached_stamp {
                continue;
            }
            let Ok(snap) = read_snapshot(path) else {
                return false;
            };
            if snap.hash != *cached_hash {
                return false;
            }
        }
        true
    }
}

/// Canonicalizes only the parent directory of `path` so a symlinked `tsconfig.json` keeps its
/// project-directory anchor while resolving parent symlinks such as `/var` -> `/private/var`.
fn normalize_tsconfig_cache_key(path: &Utf8Path) -> Utf8PathBuf {
    let abs = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()
            .ok()
            .and_then(|dir| file_io::into_utf8_path(dir).ok())
            .map_or_else(|| path.to_owned(), |cwd| cwd.join(path))
    };
    let Some(file_name) = abs.file_name() else {
        return canonicalize_best_effort(&abs);
    };
    match abs.parent().filter(|p| !p.as_str().is_empty()) {
        Some(parent) => canonicalize_best_effort(parent).join(file_name),
        None => canonicalize_best_effort(&abs),
    }
}

fn collect_tsconfig_deps(
    key: &Utf8Path,
    loaded: &LoadedTsconfig,
    project_root: &Utf8Path,
) -> Vec<(Utf8PathBuf, FileStamp, ContentHash)> {
    let mut paths = Vec::with_capacity(2 + loaded.extended_paths.len() + loaded.referenced_paths.len());
    paths.push(key.to_path_buf());
    for ext in &loaded.extended_paths {
        if !paths.contains(ext) {
            paths.push(ext.clone());
        }
    }
    for referenced in &loaded.referenced_paths {
        if !paths.contains(referenced) {
            paths.push(referenced.clone());
        }
    }
    if let Some(pkg_json) = find_nearest_package_json_path(project_root)
        && !paths.contains(&pkg_json)
    {
        paths.push(pkg_json);
    }
    let mut deps = Vec::with_capacity(paths.len());
    for path in paths {
        if let Ok(snap) = read_snapshot(&path) {
            deps.push((path, snap.stamp, snap.hash));
        }
    }
    deps
}

impl Session {
    /// Invalidates cached tsconfig entries depending on `changed_path` (a `tsconfig*.json` or
    /// `package.json`) together with the parse cache entries bound to those tsconfigs, leaving
    /// unaffected workspace projects warm.
    pub fn invalidate_tsconfig(&self, changed_path: &Utf8Path) {
        let target = canonicalize_best_effort(changed_path);
        let mut invalidated_keys = Vec::new();
        if let Ok(mut guard) = self.tsconfigs.write() {
            guard.retain(|key, entry| {
                let affected = *key == target
                    || canonicalize_best_effort(key) == target
                    || entry.value.0.path == target
                    || entry.deps.iter().any(|(dep, _, _)| *dep == target || canonicalize_best_effort(dep) == target);
                if affected {
                    invalidated_keys.push(key.clone());
                    if entry.value.0.path != *key {
                        invalidated_keys.push(entry.value.0.path.clone());
                    }
                }
                !affected
            });
        }
        for key in invalidated_keys {
            self.cache.invalidate_for_tsconfig(&key);
        }
    }

    pub(super) fn load_tsconfig_cached(&self, path: &Utf8Path, project_root: &Utf8Path) -> Result<CachedTsconfig> {
        let key = normalize_tsconfig_cache_key(path);
        if let Ok(guard) = self.tsconfigs.read()
            && let Some(hit) = guard.get(&key)
            && hit.is_fresh()
        {
            // Clear `oxc_resolver`'s internal FsCache per plan so newly added shadowing files
            // (e.g., `helpers.ts` next to `helpers/index.ts`) are observed immediately.
            hit.value.1.clear_cache();
            return Ok(Arc::clone(&hit.value));
        }

        // Deduplicate concurrent loads for the same tsconfig key without blocking distinct projects.
        let key_lock = {
            let mut locks = self.tsconfig_locks.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(locks.entry(key.clone()).or_insert_with(|| Arc::new(Mutex::new(()))))
        };
        let _key_guard = key_lock.lock().unwrap_or_else(PoisonError::into_inner);

        let mut stale_loaded_path: Option<Utf8PathBuf> = None;
        if let Ok(guard) = self.tsconfigs.read()
            && let Some(hit) = guard.get(&key)
        {
            if hit.is_fresh() {
                hit.value.1.clear_cache();
                return Ok(Arc::clone(&hit.value));
            }
            stale_loaded_path = Some(hit.value.0.path.clone());
        }

        // A changed tsconfig invalidates only ParseCache entries bound to that tsconfig so other
        // workspace projects retain their cached parses.
        if let Some(prev_path) = stale_loaded_path {
            self.cache.invalidate_for_tsconfig(&key);
            if prev_path != key {
                self.cache.invalidate_for_tsconfig(&prev_path);
            }
        }

        let loaded = Arc::new(load_tsconfig(&key)?);
        let deps = collect_tsconfig_deps(&key, &loaded.0, project_root);
        self.resolvers_created.fetch_add(1, Ordering::Relaxed);
        // A base that failed to load has no snapshot to go stale when it is created or fixed, so such a config is
        // loaded again on every plan until its whole chain loads.
        if loaded.0.unloaded_extends.is_empty()
            && let Ok(mut guard) = self.tsconfigs.write()
        {
            guard.insert(key, CachedTsconfigEntry { value: Arc::clone(&loaded), deps });
        }
        Ok(loaded)
    }
}
