//! Unified execution session sharing the parse cache and tsconfig resolvers across projects.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use camino::{Utf8Path, Utf8PathBuf};
use oxc_resolver::Resolver;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::analyzer::{AnalyzeContext, ParseCache, analyze_files, inspect_barrel_source};
use crate::config::{
    CliOverrides, DefaultsToml, FirkinToml, load_explicit_firkin_toml, load_firkin_toml, read_package_json,
    resolve_project_settings, uses_package_json_entries,
};
use crate::error::{FirkinError, Result};
use crate::file_io::{
    self, ContentHash, FileStamp, canonicalize_best_effort, canonicalize_utf8, normalize_project_relative,
    read_snapshot, read_stamp,
};
use crate::generator::{GenerateOptions, generate_barrel};
use crate::scanner::{DEFAULT_DENY_DIRS, ScanRequest, scan_entry};
use crate::tsconfig::{LoadedTsconfig, find_nearest_tsconfig, load_tsconfig};
use crate::types::{
    DepthMode, Diagnostic, DiagnosticLevel, EntryGenerateResult, EntryPlan, EntryVerifyResult, ExcludeReason,
    FileDecision, ProjectPlan, RunStats,
};
use crate::verify::verify_entry;
use crate::workspace::check_output_collisions;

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

fn collect_tsconfig_deps(key: &Utf8Path, loaded: &LoadedTsconfig) -> Vec<(Utf8PathBuf, FileStamp, ContentHash)> {
    let mut paths = Vec::with_capacity(1 + loaded.extended_paths.len());
    paths.push(key.to_path_buf());
    for ext in &loaded.extended_paths {
        if !paths.contains(ext) {
            paths.push(ext.clone());
        }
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

    fn load_tsconfig_cached(&self, path: &Utf8Path) -> Result<CachedTsconfig> {
        let key = canonicalize_utf8(path).unwrap_or_else(|_| path.to_path_buf());
        let mut had_stale_entry = false;
        if let Ok(guard) = self.tsconfigs.read()
            && let Some(hit) = guard.get(&key)
        {
            if hit.is_fresh() {
                return Ok(Arc::clone(&hit.value));
            }
            had_stale_entry = true;
        }

        // A changed tsconfig (e.g. updated `paths` or `baseUrl`) can redirect star re-exports without
        // modifying the re-exporting source file; clear the parse cache so resolution stays coherent.
        if had_stale_entry {
            self.cache.clear();
        }

        let loaded = Arc::new(load_tsconfig(&key)?);
        let deps = collect_tsconfig_deps(&key, &loaded.0);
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
            Some(p) => Some(self.load_tsconfig_cached(p)?),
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

        let barrel_targets: Vec<Utf8PathBuf> = settings
            .entries
            .value
            .iter()
            .map(|e| canonicalize_utf8(&e.output_path).unwrap_or_else(|_| e.output_path.clone()))
            .collect();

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

            let analyze_ctx = AnalyzeContext {
                cache: &self.cache,
                resolver: resolver_ref,
                tsconfig_key: loaded_tsconfig.as_ref().map(|t| t.0.path.as_path()),
                strip_internal: settings.strip_internal.value,
                cycle_policy: settings.cycles.value,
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
        Ok((plans, diagnostics))
    }

    /// Applies a [`ProjectPlan`] to disk using atomic write-on-change and the non-barrel overwrite guard.
    pub fn generate_project(&self, plan: &ProjectPlan, force: bool) -> Result<Vec<EntryGenerateResult>> {
        let mut out = Vec::with_capacity(plan.entries.len());
        for entry in &plan.entries {
            let existing_text = match std::fs::read_to_string(&entry.output_path) {
                Ok(text) => Some(text),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    return Err(file_io::FileIoError::new(file_io::FileIoOp::Read, &entry.output_path, err).into());
                }
            };

            let changed = match existing_text {
                Some(ref text) if file_io::normalize_lf(text) == file_io::normalize_lf(&entry.content) => false,
                Some(ref text) => {
                    if !force {
                        let existing = inspect_barrel_source(text, &entry.output_path);
                        if !existing.is_pure_barrel {
                            return Err(FirkinError::NonBarrelTarget { path: entry.output_path.clone() });
                        }
                    }
                    file_io::atomic_write(&entry.output_path, entry.content.as_bytes())?;
                    true
                }
                None => {
                    file_io::atomic_write(&entry.output_path, entry.content.as_bytes())?;
                    true
                }
            };

            out.push(EntryGenerateResult {
                name: entry.name.clone(),
                file: entry.output_path.clone(),
                content: entry.content.clone(),
                changed,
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

/// Explains why a single file path is included in or excluded from `plan`, returning the
/// resolved [`FileDecision`] and (when included) the owning barrel's output path.
///
/// Covers both per-file decisions recorded during scanning and directory-pruned, skipped-entry,
/// depth-boundary, nested-project, and non-TypeScript files that the walker skipped early.
#[must_use]
pub fn explain_file_decision(plan: &ProjectPlan, query: &Utf8Path) -> (FileDecision, Option<Utf8PathBuf>) {
    let rel = normalize_project_relative(&plan.project_root, query);

    for entry in &plan.entries {
        if let Some(dec) = entry.file_decisions.iter().find(|d| d.path == rel) {
            let barrel = dec.entry.is_some().then(|| entry.output_path.clone());
            return (dec.clone(), barrel);
        }
    }

    let abs = canonicalize_best_effort(&if rel.is_absolute() { rel.clone() } else { plan.project_root.join(&rel) });

    // Pick the deepest configured entry whose source_dir contains `abs` so nested peer entries
    // (including skipped ones) are attributed accurately.
    let owner = plan
        .settings
        .entries
        .value
        .iter()
        .filter_map(|entry| {
            let src_dir = canonicalize_best_effort(&entry.source_dir);
            let rel_from_src = abs.strip_prefix(&src_dir).ok()?;
            if rel_from_src.as_str().is_empty() {
                return None;
            }
            Some((entry, src_dir, rel_from_src.to_path_buf()))
        })
        .max_by_key(|(_, src_dir, _)| src_dir.components().count());

    let Some((entry, src_dir, rel_from_src)) = owner else {
        return (FileDecision { path: rel, entry: None, excluded_by: None, detail: None }, None);
    };

    if entry.skipped {
        return (
            FileDecision {
                path: rel,
                entry: None,
                excluded_by: Some(ExcludeReason::PeerBoundary),
                detail: Some(format!("entry `{}` is skipped", entry.name)),
            },
            None,
        );
    }

    let canon_output = canonicalize_best_effort(&entry.output_path);
    if abs == canon_output {
        return (
            FileDecision {
                path: rel,
                entry: None,
                excluded_by: Some(ExcludeReason::SelfOutput),
                detail: Some(entry.name.clone()),
            },
            None,
        );
    }

    if let Some(parent_rel) = rel_from_src.parent() {
        let mut cur_dir = src_dir.clone();
        for comp in parent_rel.components() {
            let camino::Utf8Component::Normal(seg) = comp else {
                continue;
            };
            if DEFAULT_DENY_DIRS.contains(&seg) {
                return (
                    FileDecision {
                        path: rel,
                        entry: None,
                        excluded_by: Some(ExcludeReason::DenyDir),
                        detail: Some(seg.to_owned()),
                    },
                    None,
                );
            }
            if entry.exclude_dirs.iter().any(|d| d == seg) {
                return (
                    FileDecision {
                        path: rel,
                        entry: None,
                        excluded_by: Some(ExcludeReason::EntryExcludeDir),
                        detail: Some(seg.to_owned()),
                    },
                    None,
                );
            }
            cur_dir.push(seg);
            if cur_dir.join("package.json").is_file() && cur_dir.join("tsconfig.json").is_file() {
                return (
                    FileDecision {
                        path: rel,
                        entry: None,
                        excluded_by: Some(ExcludeReason::NestedProject),
                        detail: Some(seg.to_owned()),
                    },
                    None,
                );
            }
            if entry.depth == DepthMode::DirectoryModules
                && (cur_dir.join("index.ts").is_file() || cur_dir.join("index.tsx").is_file())
            {
                return (
                    FileDecision {
                        path: rel,
                        entry: None,
                        excluded_by: Some(ExcludeReason::DepthBoundary),
                        detail: Some(format!("stopped at directory module `{seg}`")),
                    },
                    None,
                );
            }
        }
        if entry.depth == DepthMode::Shallow && !parent_rel.as_str().is_empty() {
            return (
                FileDecision {
                    path: rel,
                    entry: None,
                    excluded_by: Some(ExcludeReason::DepthBoundary),
                    detail: Some("entry depth is shallow".to_owned()),
                },
                None,
            );
        }
    }

    let is_ts = matches!(abs.extension(), Some("ts" | "tsx"));
    if !is_ts {
        return (
            FileDecision {
                path: rel,
                entry: None,
                excluded_by: Some(ExcludeReason::UnsupportedExtension),
                detail: abs.extension().map(|ext| format!(".{ext}")),
            },
            None,
        );
    }

    (FileDecision { path: rel, entry: None, excluded_by: None, detail: None }, None)
}

#[cfg(test)]
mod tests;
