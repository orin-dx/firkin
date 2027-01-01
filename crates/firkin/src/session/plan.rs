//! Project and workspace planning: settings, entries and scanned file decisions per project.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

use camino::{Utf8Path, Utf8PathBuf};
use rayon::prelude::*;

use super::Session;
use super::threads::on_planning_threads;
use super::tsconfig_cache::CachedTsconfig;
use crate::analyzer::{AnalyzeContext, analyze_files};
use crate::config::{
    DefaultsToml, FirkinToml, ProjectOverrides, ScopedOverrides, SkipScope, check_workspace_skip, configured_tsconfig,
    join_configured_tsconfig, load_explicit_firkin_toml, load_firkin_toml, read_package_json,
    resolve_project_settings_scoped, uses_package_json_entries,
};
use crate::error::Result;
use crate::file_io::{canonicalize_best_effort, canonicalize_utf8};
use crate::generator::{GenerateOptions, generate_barrel};
use crate::scanner::{ScanRequest, exclude_reason, scan_entry};
use crate::tsconfig::{LoadedTsconfig, find_nearest_tsconfig};
use crate::types::{
    Diagnostic, DiagnosticCode, DiagnosticLevel, EntryPlan, ExcludeReason, ProjectPlan, ProjectSettings, ResolvedEntry,
    ValueSource,
};
use crate::workspace::check_output_collisions;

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
        DiagnosticCode::ScanEmptyTsconfigMatch,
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
                DiagnosticCode::ConfigUnmatchedOmit,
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
                DiagnosticCode::ConfigIgnoredDefaults,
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
                        DiagnosticCode::EntriesUnmapped,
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
                        DiagnosticCode::EntriesUnmapped,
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
                            DiagnosticCode::EntriesModuleTarget,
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
                DiagnosticCode::DerivedLazyBarrel,
                "package.json does not set `\"sideEffects\": false`; add it to unlock Rolldown and Rspack lazy barrel skipping",
                Some(pkg.path.clone()),
            ));
        }
    }
    diagnostics.push(
        Diagnostic::new(
            DiagnosticLevel::Info,
            DiagnosticCode::DerivedSpecifierExtension,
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

impl Session {
    /// Computes a pure, side-effect-free [`ProjectPlan`] for a single project directory.
    ///
    /// Runs on the planning thread pool, whose threads have a stack deep enough for pathologically nested sources.
    /// After a successful plan, the parse cache keeps, of the files under the project root, only those this plan read.
    pub fn plan_project(
        &self,
        project_root: &Utf8Path,
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        explicit_config: Option<&Utf8Path>,
        overrides: &ProjectOverrides,
    ) -> Result<ProjectPlan> {
        let number = self.cache.begin_plan();
        let plan = on_planning_threads(|| {
            self.plan_project_scoped(project_root, workspace_defaults, explicit_config, overrides, SkipScope::Project)
        })??;
        self.cache.prune_unread(number, std::slice::from_ref(&plan.project_root));
        Ok(plan)
    }

    /// [`Self::plan_project`] on the calling thread, with the scope in which override `skip` names are checked.
    fn plan_project_scoped(
        &self,
        project_root: &Utf8Path,
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        explicit_config: Option<&Utf8Path>,
        overrides: &ProjectOverrides,
        skip_scope: SkipScope,
    ) -> Result<ProjectPlan> {
        let project_root = canonicalize_utf8(project_root).unwrap_or_else(|_| project_root.to_path_buf());
        let (config_path, project_toml): (Utf8PathBuf, Option<FirkinToml>) = if let Some(path) = explicit_config {
            (path.to_path_buf(), Some(load_explicit_firkin_toml(path)?))
        } else {
            let default_path = project_root.join("firkin.toml");
            let loaded = load_firkin_toml(&default_path)?;
            (default_path, loaded)
        };

        let configured = configured_tsconfig(
            overrides,
            project_toml.as_ref().map(|c| (config_path.as_path(), c)),
            workspace_defaults,
        );
        let tsconfig_path = match configured {
            Some(configured) => Some(join_configured_tsconfig(&project_root, configured.value)),
            None => find_nearest_tsconfig(&project_root),
        };

        let loaded_tsconfig = match tsconfig_path.as_deref() {
            Some(p) => Some(self.load_tsconfig_cached(p, &project_root)?),
            None => None,
        };

        let out_dir = loaded_tsconfig.as_ref().and_then(|t| t.0.out_dir.as_deref());
        let root_dir = loaded_tsconfig.as_ref().and_then(|t| t.0.root_dir.as_deref());
        let pkg_json = read_package_json(&project_root, out_dir, root_dir)?;

        let settings = resolve_project_settings_scoped(
            &project_root,
            project_toml.as_ref().map(|c| (config_path.as_path(), c)),
            workspace_defaults,
            loaded_tsconfig.as_ref().map(|t| &t.0),
            pkg_json.as_ref(),
            ScopedOverrides { overrides, skip_scope },
        )?;

        let mut project_diagnostics = collect_project_diagnostics(
            loaded_tsconfig.as_ref().map(|t| &t.0),
            project_toml.as_ref().map(|c| (config_path.as_path(), c)),
            workspace_defaults,
            pkg_json.as_ref(),
            &settings,
            overrides,
        );

        if !settings.enabled.value {
            let file = match &settings.enabled.source {
                ValueSource::ProjectConfig(path) => Some(path.clone()),
                ValueSource::CliFlag
                | ValueSource::ProgrammaticOverride
                | ValueSource::WorkspaceDefaults(_)
                | ValueSource::Tsconfig(_)
                | ValueSource::PackageJson(_)
                | ValueSource::Default => None,
            };
            project_diagnostics.push(Diagnostic::new(
                DiagnosticLevel::Info,
                DiagnosticCode::ProjectDisabled,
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

        let mut entry_plans = Vec::new();
        let mut matched_omit: BTreeSet<String> = BTreeSet::new();
        for entry in settings.entries.value.iter().filter(|e| !e.skipped) {
            let (plan, matched) =
                self.plan_entry(entry, &project_root, &settings, loaded_tsconfig.as_ref(), &barrel_targets)?;
            entry_plans.push(plan);
            matched_omit.extend(matched);
        }

        entry_plans.sort_by(|a, b| a.name.cmp(&b.name));

        let unmatched = unmatched_omit_diagnostics(&settings, &matched_omit);
        if !unmatched.is_empty() {
            project_diagnostics.extend(unmatched);
            Diagnostic::sort_deterministic(&mut project_diagnostics);
            project_diagnostics.dedup();
        }

        let plan = ProjectPlan { project_root, settings, entries: entry_plans, diagnostics: project_diagnostics };
        check_output_collisions(std::slice::from_ref(&plan))?;
        Ok(plan)
    }

    /// Scans, analyzes and generates one entry of a project, returning the `omit` names its barrel matched.
    fn plan_entry(
        &self,
        entry: &ResolvedEntry,
        project_root: &Utf8Path,
        settings: &ProjectSettings,
        loaded_tsconfig: Option<&CachedTsconfig>,
        barrel_targets: &[Utf8PathBuf],
    ) -> Result<(EntryPlan, BTreeSet<String>)> {
        let resolver_ref = loaded_tsconfig.map(|t| t.1.as_ref());
        let tsconfig_ref = loaded_tsconfig.map(|t| &t.0);
        let tsconfig_filter = tsconfig_ref.map(|ts| move |p: &Utf8Path| ts.includes_file(p));
        let scan_req = ScanRequest {
            project_root,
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
            barrel_targets,
            project_root,
        };
        let analyzed = analyze_files(&scan.files, &analyze_ctx);

        let gen_opts = GenerateOptions {
            type_format: settings.type_format.value,
            extension: settings.specifier_extension.value,
            header: settings.header.value,
            omit: &settings.omit.value,
        };
        let generated = generate_barrel(&analyzed.files, &gen_opts);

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
            .map(|(_, abs)| abs.strip_prefix(project_root).map_or_else(|_| abs.clone(), Utf8Path::to_path_buf))
            .collect();

        let plan = EntryPlan {
            name: entry.name.clone(),
            output_path: entry.output_path.clone(),
            content: generated.content,
            export_count: generated.export_count,
            omitted_exports: generated.omitted,
            matched_files,
            excluded_counts: scan.excluded_counts,
            file_decisions: scan.file_decisions,
            diagnostics,
        };
        Ok((plan, generated.matched_omit))
    }

    /// Plans multiple workspace projects in parallel and validates there are no output collisions. After a successful
    /// plan, the parse cache keeps, of the files under the planned project roots, only those some project read.
    pub fn plan_workspace(
        &self,
        projects: &[Utf8PathBuf],
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        overrides: &ProjectOverrides,
    ) -> Result<Vec<ProjectPlan>> {
        let number = self.cache.begin_plan();
        let mut plans = on_planning_threads(|| {
            projects
                .par_iter()
                .map(|root| self.plan_project_scoped(root, workspace_defaults, None, overrides, SkipScope::Workspace))
                .collect::<Result<Vec<_>>>()
        })??;
        plans.sort_by(|a, b| a.project_root.cmp(&b.project_root));
        check_skip_union(overrides, &plans)?;
        check_output_collisions(&plans)?;
        self.prune_unread_under(number, &plans);
        Ok(plans)
    }

    /// Drops the parse cache entries under the roots of `plans` that the plan numbered `number` did not read. A project
    /// that failed to plan may have stopped before reading what its next plan needs, so its root is left alone.
    fn prune_unread_under(&self, number: u64, plans: &[ProjectPlan]) {
        let roots: Vec<Utf8PathBuf> = plans.iter().map(|plan| plan.project_root.clone()).collect();
        self.cache.prune_unread(number, &roots);
    }

    /// Plans multiple workspace projects in parallel, isolating per-project failures as error
    /// diagnostics while preserving structured error classification (`has_config_error`). After the run, the parse
    /// cache keeps, of the files under the roots of projects that planned, only those some project read.
    pub fn plan_workspace_isolated(
        &self,
        projects: &[Utf8PathBuf],
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        overrides: &ProjectOverrides,
    ) -> Result<WorkspacePlanResult> {
        let number = self.cache.begin_plan();
        let planned = self.plan_members(projects, workspace_defaults, overrides)?;
        check_output_collisions(&planned.plans)?;
        self.prune_unread_under(number, &planned.plans);
        Ok(planned)
    }

    /// Plans `member` as one project of the workspace `projects`, so override `skip` names are checked against
    /// every project's entries, not only the member's.
    #[cfg(feature = "cli")]
    pub(crate) fn plan_workspace_member(
        &self,
        projects: &[Utf8PathBuf],
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        overrides: &ProjectOverrides,
        member: &Utf8Path,
    ) -> Result<MemberPlan> {
        let number = self.cache.begin_plan();
        if overrides.skip.is_some() {
            let planned = self.plan_members(projects, workspace_defaults, overrides)?;
            self.prune_unread_under(number, &planned.plans);
            if planned.plans.iter().any(|plan| plan.project_root == member) {
                if !planned.diagnostics.is_empty() {
                    // The skip names were not checked against the failed projects, so the member's plan alone
                    // would hide their errors.
                    return Ok(MemberPlan::ProjectsFailed(planned));
                }
                if let Some(plan) = planned.plans.into_iter().find(|plan| plan.project_root == member) {
                    return Ok(MemberPlan::Planned(Box::new(plan)));
                }
            }
        }
        // Without override `skip` names there is nothing to check across projects; a member that failed above is
        // planned again here so its own error is returned.
        let plan = on_planning_threads(|| {
            self.plan_project_scoped(member, workspace_defaults, None, overrides, SkipScope::Workspace)
        })??;
        self.cache.prune_unread(number, std::slice::from_ref(&plan.project_root));
        Ok(MemberPlan::Planned(Box::new(plan)))
    }

    /// Plans every project in parallel with workspace scope, isolating per-project failures as diagnostics.
    fn plan_members(
        &self,
        projects: &[Utf8PathBuf],
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        overrides: &ProjectOverrides,
    ) -> Result<WorkspacePlanResult> {
        let results: Vec<(&Utf8PathBuf, Result<ProjectPlan>)> = on_planning_threads(|| {
            projects
                .par_iter()
                .map(|root| {
                    (root, self.plan_project_scoped(root, workspace_defaults, None, overrides, SkipScope::Workspace))
                })
                .collect()
        })?;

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
                            DiagnosticCode::WorkspaceProjectError,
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
        if diagnostics.is_empty() {
            check_skip_union(overrides, &plans)?;
        } else if let Some(skip) = &overrides.skip {
            // A failed project's entry names are unknown, so the names cannot be checked; say so instead of
            // accepting them silently.
            diagnostics.push(
                Diagnostic::new(
                    DiagnosticLevel::Warn,
                    DiagnosticCode::WorkspaceSkipUnchecked,
                    format!(
                        "--skip names not checked against every project because a project failed to plan: {}",
                        skip.join(", ")
                    ),
                    None,
                )
                .with_field("names", skip.join(",")),
            );
        }
        Diagnostic::sort_deterministic(&mut diagnostics);
        diagnostics.dedup();
        Ok(WorkspacePlanResult { plans, diagnostics, has_config_error })
    }
}

/// Outcome of planning one workspace member.
#[cfg(feature = "cli")]
#[derive(Debug)]
pub(crate) enum MemberPlan {
    /// The member planned and every other project did too, or there were no override `skip` names to check.
    Planned(Box<ProjectPlan>),
    /// The member planned but another project failed; the result carries every project's plan and diagnostics.
    ProjectsFailed(WorkspacePlanResult),
}

/// Checks override `skip` names against the union of every planned project's entry names. Callers run it only when
/// every project planned. With no projects there is nothing to skip and no run to fail, so any name passes.
fn check_skip_union(overrides: &ProjectOverrides, plans: &[ProjectPlan]) -> Result<()> {
    if plans.is_empty() {
        return Ok(());
    }
    check_workspace_skip(
        overrides,
        plans.iter().flat_map(|plan| plan.settings.entries.value.iter().map(|entry| entry.name.as_str())),
    )
}
