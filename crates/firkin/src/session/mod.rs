//! Unified execution session sharing the parse cache and tsconfig resolvers across projects.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use camino::{Utf8Path, Utf8PathBuf};
use oxc_resolver::Resolver;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::analyzer::{AnalyzeContext, ParseCache, analyze_files, inspect_barrel_source};
use crate::config::{
    CliOverrides, DefaultsToml, FirkinToml, load_explicit_firkin_toml, load_firkin_toml, read_package_json,
    resolve_project_settings, uses_package_json_entries,
};
use crate::error::{FirkinError, Result};
use crate::file_io::{
    self, ContentHash, FileStamp, canonicalize_best_effort, canonicalize_utf8, read_snapshot, read_stamp,
};
use crate::generator::{GenerateOptions, generate_barrel};
use crate::scanner::{ScanRequest, scan_entry};
use crate::tsconfig::{LoadedTsconfig, find_nearest_tsconfig, load_tsconfig};
use crate::types::{
    CyclePolicy, Diagnostic, DiagnosticLevel, EntryGenerateResult, EntryPlan, EntryVerifyResult, ExcludeReason,
    ProjectPlan, RunStats,
};
use crate::verify::verify_entry;
use crate::workspace::check_output_collisions;

pub use crate::scanner::explain_file_decision;

type CachedTsconfig = Arc<(LoadedTsconfig, Arc<Resolver>)>;

#[derive(Debug)]
struct CachedTsconfigEntry {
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
    let pkg_json = project_root.join("package.json");
    if pkg_json.is_file() && !paths.contains(&pkg_json) {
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

    fn load_tsconfig_cached(&self, path: &Utf8Path, project_root: &Utf8Path) -> Result<CachedTsconfig> {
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
        if let Ok(mut guard) = self.tsconfigs.write() {
            guard.insert(key, CachedTsconfigEntry { value: Arc::clone(&loaded), deps });
        }
        Ok(loaded)
    }

    /// Computes a pure, side-effect-free [`ProjectPlan`] for a single project directory.
    pub fn plan_project(
        &self,
        project_root: &Utf8Path,
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        explicit_config: Option<&Utf8Path>,
        cli: &CliOverrides,
    ) -> Result<ProjectPlan> {
        let project_root = canonicalize_utf8(project_root).unwrap_or_else(|_| project_root.to_path_buf());
        let (config_path, project_toml): (Utf8PathBuf, Option<FirkinToml>) = if let Some(path) = explicit_config {
            (path.to_path_buf(), Some(load_explicit_firkin_toml(path)?))
        } else {
            let default_path = project_root.join("firkin.toml");
            let loaded = load_firkin_toml(&default_path)?;
            (default_path, loaded)
        };

        let configured_tsconfig = cli
            .tsconfig
            .as_deref()
            .or_else(|| project_toml.as_ref().and_then(|c| c.tsconfig.as_deref()))
            .or_else(|| workspace_defaults.and_then(|(_, d)| d.tsconfig.as_deref()));

        let tsconfig_path = match configured_tsconfig {
            Some(rel) => {
                let p = Utf8Path::new(rel);
                Some(if p.is_absolute() { p.to_path_buf() } else { project_root.join(p) })
            }
            None => find_nearest_tsconfig(&project_root),
        };

        let loaded_tsconfig = match tsconfig_path.as_deref() {
            Some(p) => Some(self.load_tsconfig_cached(p, &project_root)?),
            None => None,
        };

        let out_dir = loaded_tsconfig.as_ref().and_then(|t| t.0.out_dir.as_deref());
        let root_dir = loaded_tsconfig.as_ref().and_then(|t| t.0.root_dir.as_deref());
        let pkg_json = read_package_json(&project_root, out_dir, root_dir)?;

        let settings = resolve_project_settings(
            &project_root,
            project_toml.as_ref().map(|c| (config_path.as_path(), c)),
            workspace_defaults,
            loaded_tsconfig.as_ref().map(|t| &t.0),
            pkg_json.as_ref(),
            cli,
        )?;

        let mut project_diagnostics = Vec::new();
        if let Some(ts) = &loaded_tsconfig {
            project_diagnostics.extend(ts.0.diagnostics.iter().cloned());
        }
        let opted_into_pkg_entries =
            uses_package_json_entries(project_toml.as_ref(), workspace_defaults.map(|(_, d)| d))
                && cli.entries.is_empty();

        if let Some(pkg) = &pkg_json {
            if opted_into_pkg_entries {
                for key in &pkg.unmapped_exports {
                    project_diagnostics.push(
                        Diagnostic::new(
                            DiagnosticLevel::Warn,
                            "entries.unmapped",
                            format!("package.json export `{key}` could not be mapped unambiguously to a source file"),
                            Some(pkg.path.clone()),
                        )
                        .with_field("export", key.clone()),
                    );
                }
            }
            if !pkg.side_effects_false {
                project_diagnostics.push(Diagnostic::new(
                    DiagnosticLevel::Info,
                    "derived.lazy-barrel",
                    "package.json does not set `\"sideEffects\": false`; add it to unlock Rolldown and Rspack lazy barrel skipping",
                    Some(pkg.path.clone()),
                ));
            }
        }
        project_diagnostics.push(
            Diagnostic::new(
                DiagnosticLevel::Info,
                "derived.specifier-extension",
                format!(
                    "specifier_extension={} ({})",
                    settings.specifier_extension.value, settings.specifier_extension.source
                ),
                None,
            )
            .with_field("value", settings.specifier_extension.value.to_string()),
        );
        Diagnostic::sort_deterministic(&mut project_diagnostics);
        project_diagnostics.dedup();

        let barrel_targets: Vec<Utf8PathBuf> =
            settings.entries.value.iter().map(|e| canonicalize_best_effort(&e.output_path)).collect();

        let resolver_ref = loaded_tsconfig.as_ref().map(|t| t.1.as_ref());
        let tsconfig_ref = loaded_tsconfig.as_ref().map(|t| &t.0);

        let mut entry_plans = Vec::new();
        for entry in &settings.entries.value {
            if entry.skipped {
                continue;
            }
            let tsconfig_filter = tsconfig_ref.map(|ts| move |p: &Utf8Path| ts.includes_file(p));
            let scan_req = ScanRequest {
                project_root: &project_root,
                entry,
                user_exclude_globs: &settings.exclude.value,
                tsconfig_filter: tsconfig_filter.as_ref().map(|f| f as &(dyn Fn(&Utf8Path) -> bool + Sync)),
            };
            let scan = scan_entry(&scan_req)?;
            self.files_scanned.fetch_add(scan.files.len(), Ordering::Relaxed);

            let own_barrel = canonicalize_best_effort(&entry.output_path);
            let analyze_ctx = AnalyzeContext {
                cache: &self.cache,
                resolver: resolver_ref,
                tsconfig_key: loaded_tsconfig.as_ref().map(|t| t.0.path.as_path()),
                strip_internal: settings.strip_internal.value,
                cycle_policy: settings.cycles.value,
                own_barrel: Some(own_barrel.as_path()),
                barrel_targets: &barrel_targets,
                project_root: &project_root,
            };
            let analyzed = analyze_files(&scan.files, &analyze_ctx);

            let gen_opts = GenerateOptions {
                type_format: settings.type_format.value,
                extension: settings.specifier_extension.value,
                header: settings.header.value,
            };
            let generated = generate_barrel(&analyzed.files, &gen_opts);

            let mut diagnostics = scan.diagnostics;
            diagnostics.extend(analyzed.diagnostics);
            diagnostics.extend(generated.diagnostics);
            for diag in &mut diagnostics {
                if let Some(file) = &mut diag.file
                    && file.is_relative()
                {
                    *file = project_root.join(file.as_path());
                }
            }
            Diagnostic::sort_deterministic(&mut diagnostics);
            diagnostics.dedup();

            let matched_files = scan
                .files
                .iter()
                .map(|(_, abs)| abs.strip_prefix(&project_root).map_or_else(|_| abs.clone(), Utf8Path::to_path_buf))
                .collect();

            entry_plans.push(EntryPlan {
                name: entry.name.clone(),
                output_path: entry.output_path.clone(),
                content: generated.content,
                export_count: generated.export_count,
                matched_files,
                excluded_counts: scan.excluded_counts,
                file_decisions: scan.file_decisions,
                diagnostics,
            });
        }

        escalate_cyclic_peer_barrel_imports(&project_root, settings.cycles.value, &mut entry_plans);
        entry_plans.sort_by(|a, b| a.name.cmp(&b.name));

        Ok(ProjectPlan { project_root, settings, entries: entry_plans, diagnostics: project_diagnostics })
    }

    /// Plans multiple workspace projects in parallel and validates there are no output collisions.
    pub fn plan_workspace(
        &self,
        projects: &[Utf8PathBuf],
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        cli: &CliOverrides,
    ) -> Result<Vec<ProjectPlan>> {
        let mut results: Vec<Result<ProjectPlan>> =
            projects.par_iter().map(|root| self.plan_project(root, workspace_defaults, None, cli)).collect();

        let mut plans = Vec::with_capacity(results.len());
        for res in results.drain(..) {
            plans.push(res?);
        }
        plans.sort_by(|a, b| a.project_root.cmp(&b.project_root));
        check_output_collisions(&plans)?;
        Ok(plans)
    }

    /// Plans multiple workspace projects in parallel, isolating per-project failures as error
    /// diagnostics so one broken package does not block the rest of the workspace.
    pub fn plan_workspace_isolated(
        &self,
        projects: &[Utf8PathBuf],
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        cli: &CliOverrides,
    ) -> Result<(Vec<ProjectPlan>, Vec<Diagnostic>)> {
        let results: Vec<(&Utf8PathBuf, Result<ProjectPlan>)> =
            projects.par_iter().map(|root| (root, self.plan_project(root, workspace_defaults, None, cli))).collect();

        let mut plans = Vec::with_capacity(results.len());
        let mut diagnostics = Vec::new();
        for (root, res) in results {
            match res {
                Ok(plan) => plans.push(plan),
                Err(err) => {
                    diagnostics.push(Diagnostic::new(
                        DiagnosticLevel::Error,
                        "workspace.project-error",
                        err.to_string(),
                        Some(root.clone()),
                    ));
                }
            }
        }
        plans.sort_by(|a, b| a.project_root.cmp(&b.project_root));
        check_output_collisions(&plans)?;
        Diagnostic::sort_deterministic(&mut diagnostics);
        diagnostics.dedup();
        Ok((plans, diagnostics))
    }

    /// Applies a [`ProjectPlan`] to disk using atomic write-on-change and the non-barrel overwrite guard.
    ///
    /// Pre-checks every changing entry for non-barrel hand-written content before writing any file so
    /// a `NonBarrelTarget` error never leaves earlier entries partially written.
    pub fn generate_project(&self, plan: &ProjectPlan, force: bool) -> Result<Vec<EntryGenerateResult>> {
        let mut pending: Vec<(&EntryPlan, bool)> = Vec::with_capacity(plan.entries.len());

        for entry in &plan.entries {
            let existing_text = match std::fs::read_to_string(&entry.output_path) {
                Ok(text) => Some(text),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    return Err(file_io::FileIoError::new(file_io::FileIoOp::Read, &entry.output_path, err).into());
                }
            };

            let needs_write = match existing_text {
                Some(ref text) if file_io::normalize_lf(text) == file_io::normalize_lf(&entry.content) => false,
                Some(ref text) => {
                    if !force {
                        let existing = inspect_barrel_source(text, &entry.output_path);
                        if !existing.is_pure_barrel {
                            return Err(FirkinError::NonBarrelTarget { path: entry.output_path.clone() });
                        }
                    }
                    true
                }
                None => true,
            };

            pending.push((entry, needs_write));
        }

        let mut out = Vec::with_capacity(pending.len());
        for (entry, needs_write) in pending {
            if needs_write {
                file_io::atomic_write(&entry.output_path, entry.content.as_bytes())?;
            }
            out.push(EntryGenerateResult {
                name: entry.name.clone(),
                file: entry.output_path.clone(),
                content: entry.content.clone(),
                changed: needs_write,
                export_count: entry.export_count,
                excluded_counts: entry.excluded_counts.clone(),
                diagnostics: entry.diagnostics.clone(),
            });
        }
        Ok(out)
    }

    /// Verifies every entry in a [`ProjectPlan`] against the current file on disk using OXC.
    pub fn verify_project(&self, plan: &ProjectPlan) -> Result<Vec<EntryVerifyResult>> {
        let mut out = Vec::with_capacity(plan.entries.len());
        for entry in &plan.entries {
            let existing_text = match std::fs::read_to_string(&entry.output_path) {
                Ok(text) => Some(text),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    return Err(file_io::FileIoError::new(file_io::FileIoOp::Read, &entry.output_path, err).into());
                }
            };

            // Fast path: when LF-normalized bytes match, skip parsing both barrels with OXC.
            if let Some(ref text) = existing_text
                && file_io::normalize_lf(text) == file_io::normalize_lf(&entry.content)
            {
                let mut diagnostics = entry.diagnostics.clone();
                Diagnostic::sort_deterministic(&mut diagnostics);
                diagnostics.dedup();
                out.push(EntryVerifyResult {
                    name: entry.name.clone(),
                    file: entry.output_path.clone(),
                    in_sync: true,
                    diff: String::new(),
                    missing_exports: Vec::new(),
                    extra_exports: Vec::new(),
                    diagnostics,
                });
                continue;
            }

            let expected_barrel = inspect_barrel_source(&entry.content, &entry.output_path);
            let expected_names: Vec<String> = expected_barrel.exports.iter().map(|e| e.name.clone()).collect();
            let existing_exports =
                existing_text.as_deref().map(|text| inspect_barrel_source(text, &entry.output_path).exports);

            let result = verify_entry(
                &entry.name,
                &entry.output_path,
                &entry.content,
                &expected_names,
                existing_text.as_deref(),
                existing_exports.as_deref(),
                entry.diagnostics.clone(),
            );
            out.push(result);
        }
        Ok(out)
    }
}

/// Escalates runtime `cycle.peer-barrel-import` diagnostics from `Info` to `cycle_policy` severity
/// when two or more entries form a runtime dependency cycle across their barrels.
fn escalate_cyclic_peer_barrel_imports(project_root: &Utf8Path, policy: CyclePolicy, entries: &mut [EntryPlan]) {
    let runtime_level = match policy {
        CyclePolicy::Warn => DiagnosticLevel::Warn,
        CyclePolicy::Error => DiagnosticLevel::Error,
        CyclePolicy::Off => return,
    };

    let barrel_to_idx: FxHashMap<Utf8PathBuf, usize> =
        entries.iter().enumerate().map(|(idx, entry)| (canonicalize_best_effort(&entry.output_path), idx)).collect();

    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); entries.len()];
    for (from_idx, entry) in entries.iter().enumerate() {
        for diag in &entry.diagnostics {
            if diag.code == "cycle.peer-barrel-import"
                && diag.fields.get("type_only").map(String::as_str) != Some("true")
                && let Some(barrel_rel) = diag.fields.get("barrel")
            {
                let target_abs = canonicalize_best_effort(&project_root.join(barrel_rel));
                if let Some(&to_idx) = barrel_to_idx.get(&target_abs)
                    && !edges[from_idx].contains(&to_idx)
                {
                    edges[from_idx].push(to_idx);
                }
            }
        }
    }

    let mut cyclic_edges: FxHashSet<(usize, usize)> = FxHashSet::default();
    for (from_idx, targets) in edges.iter().enumerate() {
        for &to_idx in targets {
            if can_reach(&edges, to_idx, from_idx) {
                cyclic_edges.insert((from_idx, to_idx));
            }
        }
    }

    if cyclic_edges.is_empty() {
        return;
    }

    for (from_idx, entry) in entries.iter_mut().enumerate() {
        for diag in &mut entry.diagnostics {
            if diag.code == "cycle.peer-barrel-import"
                && diag.fields.get("type_only").map(String::as_str) != Some("true")
                && let Some(barrel_rel) = diag.fields.get("barrel")
            {
                let target_abs = canonicalize_best_effort(&project_root.join(barrel_rel));
                if let Some(&to_idx) = barrel_to_idx.get(&target_abs)
                    && cyclic_edges.contains(&(from_idx, to_idx))
                {
                    diag.level = runtime_level;
                }
            }
        }
    }
}

fn can_reach(edges: &[Vec<usize>], start: usize, goal: usize) -> bool {
    let mut stack = vec![start];
    let mut visited: FxHashSet<usize> = FxHashSet::default();
    while let Some(node) = stack.pop() {
        if node == goal {
            return true;
        }
        if !visited.insert(node) {
            continue;
        }
        for &next in &edges[node] {
            stack.push(next);
        }
    }
    false
}

/// Aggregates excluded file counts across all entries in a [`ProjectPlan`].
pub fn aggregate_excluded_counts(plan: &ProjectPlan) -> BTreeMap<ExcludeReason, usize> {
    let mut totals = BTreeMap::new();
    for entry in &plan.entries {
        for (reason, count) in &entry.excluded_counts {
            *totals.entry(reason.clone()).or_insert(0) += *count;
        }
    }
    totals
}

#[cfg(test)]
mod tests;
