//! Unified execution session sharing the parse cache, tsconfig resolvers, and target resolution across projects.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use camino::{Utf8Path, Utf8PathBuf};
use oxc_resolver::Resolver;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::analyzer::{AnalyzeContext, ParseCache, analyze_files, inspect_barrel_source};
use crate::config::{
    DefaultsToml, FirkinToml, ProjectOverrides, find_nearest_package_json_path, load_explicit_firkin_toml,
    load_firkin_toml, load_workspace_defaults, read_package_json, resolve_project_settings, uses_package_json_entries,
};
use crate::error::{FirkinError, Result};
use crate::file_io::{
    self, ContentHash, FileStamp, canonicalize_best_effort, canonicalize_utf8, read_snapshot, read_stamp, resolve_path,
};
use crate::generator::{GenerateOptions, generate_barrel};
use crate::scanner::{ScanRequest, exclude_reason, scan_entry};
use crate::tsconfig::{LoadedTsconfig, find_nearest_tsconfig, load_tsconfig};
use crate::types::{
    Diagnostic, DiagnosticLevel, EntryGenerateResult, EntryPlan, EntryVerifyResult, ExcludeReason, OmitReason,
    ProjectPlan, RunStats, ValueSource,
};
use crate::verify::verify_entry;
use crate::workspace::{check_output_collisions, discover_projects, find_workspace_root, should_auto_workspace};

pub use crate::scanner::explain_file_decision;

/// Loaded workspace defaults paired with the `firkin.toml` path they originated from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedWorkspaceDefaults {
    /// Path to `<workspace_root>/firkin.toml`.
    pub path: Utf8PathBuf,
    /// Effective defaults (with `[workspace].entries` merged when `[defaults].entries` is unset).
    pub defaults: DefaultsToml,
}

/// Parameters for resolving whether a command operates on a single project or a workspace.
#[derive(Debug, Clone)]
pub struct TargetRequest<'a> {
    /// Resolved project or workspace working directory.
    pub cwd: &'a Utf8Path,
    /// Whether `--workspace` / `--all` was explicitly requested.
    pub workspace: bool,
    /// Explicit workspace root override (`--root`).
    pub explicit_root: Option<&'a Utf8Path>,
    /// Explicit `firkin.toml` path override (`--config`).
    pub explicit_config: Option<&'a Utf8Path>,
    /// Whether explicit entry overrides were provided (suppresses auto-workspace).
    pub has_explicit_entries: bool,
}

/// Resolved execution target shared across CLI commands, watch mode, and programmatic consumers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionTarget {
    /// Execute against one project directory.
    Single {
        /// Canonical project root directory.
        project_root: Utf8PathBuf,
        /// Nearest enclosing workspace root, if any.
        workspace_root: Option<Utf8PathBuf>,
        /// Workspace defaults loaded once from `workspace_root/firkin.toml`.
        workspace_defaults: Option<LoadedWorkspaceDefaults>,
        /// Explicit `firkin.toml` override path, if requested.
        explicit_config: Option<Utf8PathBuf>,
    },
    /// Execute across every discovered project inside a workspace.
    Workspace {
        /// Canonical workspace root directory.
        workspace_root: Utf8PathBuf,
        /// Workspace defaults loaded once from `workspace_root/firkin.toml`.
        workspace_defaults: Option<LoadedWorkspaceDefaults>,
        /// Deterministically sorted discovered project roots.
        projects: Vec<Utf8PathBuf>,
        /// Count of member projects skipped because `enabled = false`.
        skipped_disabled: usize,
        /// Count of member projects skipped by library heuristics.
        skipped_non_library: usize,
        /// Diagnostics emitted during workspace discovery (walk errors, non-UTF-8 directories, invalid globs).
        discovery_diagnostics: Vec<Diagnostic>,
        /// Marker file path when workspace mode was auto-detected at `cwd`.
        auto_detected_marker: Option<Utf8PathBuf>,
    },
}

impl ExecutionTarget {
    /// Returns the base directory used to format relative display paths.
    #[must_use]
    pub fn base_dir(&self) -> &Utf8Path {
        match self {
            Self::Single { project_root, .. } => project_root,
            Self::Workspace { workspace_root, .. } => workspace_root,
        }
    }

    /// Returns the enclosing or active workspace root directory, if any.
    #[must_use]
    pub fn workspace_root(&self) -> Option<&Utf8Path> {
        match self {
            Self::Single { workspace_root, .. } => workspace_root.as_deref(),
            Self::Workspace { workspace_root, .. } => Some(workspace_root),
        }
    }

    /// Returns borrowed workspace defaults if loaded.
    #[must_use]
    pub fn workspace_defaults_ref(&self) -> Option<(&Utf8Path, &DefaultsToml)> {
        let loaded = match self {
            Self::Single { workspace_defaults, .. } | Self::Workspace { workspace_defaults, .. } => {
                workspace_defaults.as_ref()?
            }
        };
        Some((loaded.path.as_path(), &loaded.defaults))
    }

    /// Returns an informational diagnostic summarizing skipped workspace projects, when non-zero.
    #[must_use]
    pub fn skipped_projects_diagnostic(&self) -> Option<Diagnostic> {
        let Self::Workspace { skipped_disabled, skipped_non_library, .. } = self else {
            return None;
        };
        if *skipped_disabled == 0 && *skipped_non_library == 0 {
            return None;
        }
        let mut parts = Vec::new();
        if *skipped_disabled > 0 {
            parts.push(format!("{skipped_disabled} disabled"));
        }
        if *skipped_non_library > 0 {
            parts.push(format!("{skipped_non_library} non-library"));
        }
        let mut diag = Diagnostic::new(
            DiagnosticLevel::Info,
            "workspace.skipped-projects",
            format!("skipped {} project(s)", parts.join(", ")),
            None,
        );
        if *skipped_disabled > 0 {
            diag = diag.with_field("disabled", skipped_disabled.to_string());
        }
        if *skipped_non_library > 0 {
            diag = diag.with_field("nonLibrary", skipped_non_library.to_string());
        }
        Some(diag)
    }

    /// Returns any diagnostics emitted while discovering workspace projects.
    #[must_use]
    pub fn discovery_diagnostics(&self) -> &[Diagnostic] {
        match self {
            Self::Single { .. } => &[],
            Self::Workspace { discovery_diagnostics, .. } => discovery_diagnostics,
        }
    }
}

/// Resolves an [`ExecutionTarget`] from working directory and workspace flags, loading workspace
/// defaults at most once.
pub fn resolve_execution_target(req: &TargetRequest<'_>) -> Result<ExecutionTarget> {
    if req.workspace
        && let Some(cfg) = req.explicit_config
    {
        return Err(FirkinError::Usage {
            message: format!(
                "cannot combine `--config {cfg}` with `--workspace`; omit `--config` in `--workspace` mode (use workspace root firkin.toml or --root)"
            ),
        });
    }

    let auto_ws = if !req.workspace && !req.has_explicit_entries && req.explicit_config.is_none() {
        should_auto_workspace(req.cwd)
    } else {
        None
    };

    if req.workspace || auto_ws.is_some() {
        let (ws_root, auto_detected_marker) = match (req.explicit_root, auto_ws) {
            (Some(r), _) => (resolve_path(r)?, None),
            (None, Some(ws)) => (ws.root, Some(ws.marker_path)),
            (None, None) => (find_workspace_root(req.cwd).map_or_else(|| req.cwd.to_path_buf(), |ws| ws.root), None),
        };
        let ws_root = canonicalize_utf8(&ws_root).unwrap_or(ws_root);
        let workspace_defaults =
            load_workspace_defaults(&ws_root)?.map(|(path, defaults)| LoadedWorkspaceDefaults { path, defaults });
        let discovered = discover_projects(&ws_root, workspace_defaults.is_some())?;
        return Ok(ExecutionTarget::Workspace {
            workspace_root: ws_root,
            workspace_defaults,
            projects: discovered.projects,
            skipped_disabled: discovered.skipped_disabled,
            skipped_non_library: discovered.skipped_non_library,
            discovery_diagnostics: discovered.diagnostics,
            auto_detected_marker,
        });
    }

    let workspace_root = match req.explicit_root {
        Some(root) => Some(resolve_path(root)?),
        None => find_workspace_root(req.cwd).map(|ws| ws.root),
    };
    let workspace_defaults = workspace_root
        .as_deref()
        .map(load_workspace_defaults)
        .transpose()?
        .flatten()
        .map(|(path, defaults)| LoadedWorkspaceDefaults { path, defaults });
    let explicit_config = req.explicit_config.map(|p| if p.is_absolute() { p.to_path_buf() } else { req.cwd.join(p) });

    Ok(ExecutionTarget::Single {
        project_root: canonicalize_best_effort(req.cwd),
        workspace_root,
        workspace_defaults,
        explicit_config,
    })
}

/// Outcome of isolated parallel workspace planning.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspacePlanResult {
    /// Successfully planned projects sorted by project root.
    pub plans: Vec<ProjectPlan>,
    /// Error diagnostics for projects that failed to plan, sorted deterministically.
    pub diagnostics: Vec<Diagnostic>,
    /// Whether any failed project hit a configuration or usage error (exit code 2).
    pub has_config_error: bool,
}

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
        overrides: &ProjectOverrides,
    ) -> Result<ProjectPlan> {
        let project_root = canonicalize_utf8(project_root).unwrap_or_else(|_| project_root.to_path_buf());
        let (config_path, project_toml): (Utf8PathBuf, Option<FirkinToml>) = if let Some(path) = explicit_config {
            (path.to_path_buf(), Some(load_explicit_firkin_toml(path)?))
        } else {
            let default_path = project_root.join("firkin.toml");
            let loaded = load_firkin_toml(&default_path)?;
            (default_path, loaded)
        };

        let configured_tsconfig = overrides
            .tsconfig
            .as_deref()
            .or_else(|| project_toml.as_ref().and_then(|c| c.common.tsconfig.as_deref()))
            .or_else(|| workspace_defaults.and_then(|(_, d)| d.common.tsconfig.as_deref()));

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
            overrides,
        )?;

        let mut project_diagnostics = collect_project_diagnostics(
            loaded_tsconfig.as_ref().map(|t| &t.0),
            project_toml.as_ref().map(|c| (config_path.as_path(), c)),
            workspace_defaults,
            pkg_json.as_ref(),
            &settings,
            overrides,
        );

        let effective_enabled =
            overrides.enabled.or_else(|| project_toml.as_ref().and_then(|c| c.enabled)).unwrap_or(true);
        if !effective_enabled {
            let file = if overrides.enabled == Some(false) {
                None
            } else {
                project_toml.as_ref().map(|_| config_path.clone())
            };
            project_diagnostics.push(Diagnostic::new(
                DiagnosticLevel::Info,
                "project.disabled",
                "project is disabled (`enabled = false`); skipping barrel generation",
                file,
            ));
            Diagnostic::sort_deterministic(&mut project_diagnostics);
            project_diagnostics.dedup();
            return Ok(ProjectPlan { project_root, settings, entries: Vec::new(), diagnostics: project_diagnostics });
        }

        Diagnostic::sort_deterministic(&mut project_diagnostics);
        project_diagnostics.dedup();

        let barrel_targets: Vec<Utf8PathBuf> =
            settings.entries.value.iter().map(|e| canonicalize_best_effort(&e.output_path)).collect();

        let resolver_ref = loaded_tsconfig.as_ref().map(|t| t.1.as_ref());
        let tsconfig_ref = loaded_tsconfig.as_ref().map(|t| &t.0);

        let mut entry_plans = Vec::new();
        let mut matched_omit: BTreeSet<String> = BTreeSet::new();
        for entry in &settings.entries.value {
            if entry.skipped {
                continue;
            }
            let tsconfig_filter = tsconfig_ref.map(|ts| move |p: &Utf8Path| ts.includes_file(p));
            let scan_req = ScanRequest {
                project_root: &project_root,
                entry,
                user_exclude_globs: &settings.exclude.value,
                exclude_reason: exclude_reason(&settings.exclude.source),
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
                omit: &settings.omit.value,
            };
            let generated = generate_barrel(&analyzed.files, &gen_opts);
            matched_omit.extend(generated.matched_omit);

            let mut diagnostics = scan.diagnostics;
            diagnostics.extend(empty_tsconfig_match_diagnostic(
                tsconfig_ref,
                &scan.files,
                &scan.excluded_counts,
                &entry.source_dir,
            ));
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
                omitted_exports: generated.omitted,
                matched_files,
                excluded_counts: scan.excluded_counts,
                file_decisions: scan.file_decisions,
                diagnostics,
            });
        }

        entry_plans.sort_by(|a, b| a.name.cmp(&b.name));

        let unmatched = unmatched_omit_diagnostics(&settings, &matched_omit);
        if !unmatched.is_empty() {
            project_diagnostics.extend(unmatched);
            Diagnostic::sort_deterministic(&mut project_diagnostics);
            project_diagnostics.dedup();
        }

        Ok(ProjectPlan { project_root, settings, entries: entry_plans, diagnostics: project_diagnostics })
    }

    /// Plans multiple workspace projects in parallel and validates there are no output collisions.
    pub fn plan_workspace(
        &self,
        projects: &[Utf8PathBuf],
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        overrides: &ProjectOverrides,
    ) -> Result<Vec<ProjectPlan>> {
        let mut plans = projects
            .par_iter()
            .map(|root| self.plan_project(root, workspace_defaults, None, overrides))
            .collect::<Result<Vec<_>>>()?;
        plans.sort_by(|a, b| a.project_root.cmp(&b.project_root));
        check_output_collisions(&plans)?;
        Ok(plans)
    }

    /// Plans multiple workspace projects in parallel, isolating per-project failures as error
    /// diagnostics while preserving structured error classification (`has_config_error`).
    pub fn plan_workspace_isolated(
        &self,
        projects: &[Utf8PathBuf],
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        overrides: &ProjectOverrides,
    ) -> Result<WorkspacePlanResult> {
        let results: Vec<(&Utf8PathBuf, Result<ProjectPlan>)> = projects
            .par_iter()
            .map(|root| (root, self.plan_project(root, workspace_defaults, None, overrides)))
            .collect();

        let mut plans = Vec::with_capacity(results.len());
        let mut diagnostics = Vec::new();
        let mut has_config_error = false;
        for (root, res) in results {
            match res {
                Ok(plan) => plans.push(plan),
                Err(err) => {
                    let is_config = err.is_config_or_usage_error();
                    has_config_error |= is_config;
                    diagnostics.push(
                        Diagnostic::new(
                            DiagnosticLevel::Error,
                            "workspace.project-error",
                            err.to_string(),
                            Some(root.clone()),
                        )
                        .with_field("errorCode", err.code())
                        .with_field("errorClass", if is_config { "config" } else { "runtime" }),
                    );
                }
            }
        }
        plans.sort_by(|a, b| a.project_root.cmp(&b.project_root));
        check_output_collisions(&plans)?;
        Diagnostic::sort_deterministic(&mut diagnostics);
        diagnostics.dedup();
        Ok(WorkspacePlanResult { plans, diagnostics, has_config_error })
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
                omitted_exports: entry.omitted_exports.clone(),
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

/// Warns once per `omit` name that no barrel entry of the project exports, so a misspelled name is never silent.
/// Warns when tsconfig selection rejected every candidate file in an entry, so an empty barrel is not silent.
fn empty_tsconfig_match_diagnostic(
    tsconfig: Option<&crate::tsconfig::LoadedTsconfig>,
    files: &[(crate::types::RelativePath, Utf8PathBuf)],
    excluded_counts: &BTreeMap<ExcludeReason, usize>,
    source_dir: &Utf8Path,
) -> Option<Diagnostic> {
    let ts = tsconfig?;
    if !files.is_empty() || excluded_counts.get(&ExcludeReason::Tsconfig).copied().unwrap_or(0) == 0 {
        return None;
    }
    Some(Diagnostic::new(
        DiagnosticLevel::Warn,
        "scan.empty-tsconfig-match",
        format!("tsconfig.json excluded all candidate files in `{source_dir}`; check {}", ts.selection_fields()),
        Some(source_dir.to_owned()),
    ))
}

/// Warns for each `omit` name no barrel of this project exports. Workspace `[defaults]` names are shared by every
/// member, so one member not exporting a name says nothing about its spelling, and they are not checked per project.
fn unmatched_omit_diagnostics(settings: &crate::types::ProjectSettings, matched: &BTreeSet<String>) -> Vec<Diagnostic> {
    let file = match &settings.omit.source {
        ValueSource::WorkspaceDefaults(_) => return Vec::new(),
        ValueSource::ProjectConfig(path) => Some(path.clone()),
        ValueSource::CliFlag
        | ValueSource::ProgrammaticOverride
        | ValueSource::Tsconfig(_)
        | ValueSource::PackageJson(_)
        | ValueSource::Default => None,
    };
    settings
        .omit
        .value
        .iter()
        .filter(|name| !matched.contains(*name))
        .map(|name| {
            Diagnostic::new(
                DiagnosticLevel::Warn,
                "config.unmatched-omit",
                format!("`omit` names `{name}`, which no barrel entry exports; remove it or fix the spelling"),
                file.clone(),
            )
            .with_field("name", name.as_str())
        })
        .collect()
}

fn collect_project_diagnostics(
    loaded_tsconfig: Option<&LoadedTsconfig>,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    pkg_json: Option<&crate::config::PackageJsonInfo>,
    settings: &crate::types::ProjectSettings,
    overrides: &ProjectOverrides,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if let Some(ts) = loaded_tsconfig {
        diagnostics.extend(ts.diagnostics.iter().cloned());
    }

    if let Some((config_path, cfg)) = project_toml {
        let is_workspace_root_config = workspace_defaults
            .is_some_and(|(ws_path, _)| canonicalize_best_effort(ws_path) == canonicalize_best_effort(config_path));
        if cfg.defaults.is_some() && !is_workspace_root_config {
            diagnostics.push(Diagnostic::new(
                DiagnosticLevel::Warn,
                "config.ignored-defaults",
                "[defaults] is only read from a workspace root firkin.toml and is ignored here; set options at the top level instead",
                Some(config_path.to_owned()),
            ));
        }
    }

    let opted_into_pkg_entries = uses_package_json_entries(
        project_toml.map(|(_, cfg)| cfg),
        workspace_defaults.map(|(_, d)| d),
        overrides.entries_mode,
        pkg_json,
    ) && overrides.entries.is_empty();

    if let Some(pkg) = pkg_json {
        if opted_into_pkg_entries {
            for key in &pkg.unmapped_exports {
                diagnostics.push(
                    Diagnostic::new(
                        DiagnosticLevel::Warn,
                        "entries.unmapped",
                        format!("package.json export `{key}` could not be mapped unambiguously to a source file"),
                        Some(pkg.path.clone()),
                    )
                    .with_field("export", key.clone()),
                );
            }
            for key in &pkg.wildcard_exports {
                diagnostics.push(
                    Diagnostic::new(
                        DiagnosticLevel::Info,
                        "entries.unmapped",
                        format!("package.json export `{key}` is a wildcard subpath that exposes files directly; no barrel is generated for it"),
                        Some(pkg.path.clone()),
                    )
                    .with_field("export", key.clone()),
                );
            }
            if matches!(settings.entries.source, ValueSource::PackageJson(_)) {
                for name in &pkg.module_entries {
                    let Some(source) = pkg.exports_entries.get(name) else {
                        continue;
                    };
                    let source = source.strip_prefix(&settings.project_root).unwrap_or(source);
                    diagnostics.push(
                        Diagnostic::new(
                            DiagnosticLevel::Info,
                            "entries.module-target",
                            format!(
                                "package.json export `{name}` maps to `{source}`, which declares its own exports; it is published as written, not generated as a barrel"
                            ),
                            Some(pkg.path.clone()),
                        )
                        .with_field("entry", name.clone())
                        .with_field("source", source.as_str()),
                    );
                }
            }
        }
        if !pkg.side_effects_false {
            diagnostics.push(Diagnostic::new(
                DiagnosticLevel::Info,
                "derived.lazy-barrel",
                "package.json does not set `\"sideEffects\": false`; add it to unlock Rolldown and Rspack lazy barrel skipping",
                Some(pkg.path.clone()),
            ));
        }
    }
    diagnostics.push(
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
    diagnostics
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

/// Aggregates counts of exports left out of barrels across all entries in a [`ProjectPlan`].
pub fn aggregate_omitted_exports(plan: &ProjectPlan) -> BTreeMap<OmitReason, usize> {
    let mut totals = BTreeMap::new();
    for entry in &plan.entries {
        for (reason, count) in &entry.omitted_exports {
            *totals.entry(*reason).or_insert(0) += *count;
        }
    }
    totals
}

#[cfg(test)]
mod tests;
