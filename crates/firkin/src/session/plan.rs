//! Project and workspace planning: settings, entries and scanned file decisions per project.

use std::collections::BTreeSet;

use camino::{Utf8Path, Utf8PathBuf};
use rayon::prelude::*;

use super::Session;
use super::entry::ProjectScope;
use super::threads::on_planning_threads;
use crate::config::{
    DefaultsToml, FirkinToml, ProjectOverrides, ScopedOverrides, SkipScope, check_workspace_skip, configured_tsconfig,
    join_configured_tsconfig, load_explicit_firkin_toml_reading, load_firkin_toml_reading, read_package_json,
    resolve_project_settings_scoped, uses_package_json_entries,
};
use crate::error::Result;
use crate::file_io::{canonicalize_best_effort, canonicalize_utf8};
use crate::tsconfig::{LoadedTsconfig, extends_chain_files, find_nearest_tsconfig};
use crate::types::{Diagnostic, DiagnosticCode, DiagnosticLevel, ProjectPlan, ResolvedEntry, ValueSource};
use crate::workspace::check_output_collisions;

/// Outcome of isolated parallel workspace planning.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspacePlanResult {
    /// Successfully planned projects sorted by project root.
    pub plans: Vec<ProjectPlan>,
    /// Config files the projects that failed to plan read or tried to read, canonicalized, sorted and unique: each
    /// project's `firkin.toml` and the files its `extends` reaches, and its tsconfig and that config's `extends`
    /// chain, the missing or broken file included. A change to one may let a failed project plan.
    pub failed_inputs: Vec<Utf8PathBuf>,
    /// Error diagnostics for projects that failed to plan, sorted deterministically.
    pub diagnostics: Vec<Diagnostic>,
    /// Whether any failed project hit a configuration or usage error (exit code 2).
    pub has_config_error: bool,
}

/// Warns for each `omit` name no barrel of this project exports. Names from workspace `[defaults]` or a file reached
/// through `extends` may be shared by many projects, so one project not exporting a name says nothing about its
/// spelling, and they are not checked per project.
fn unmatched_omit_diagnostics(settings: &crate::types::ProjectSettings, matched: &BTreeSet<String>) -> Vec<Diagnostic> {
    let file = match &settings.omit.source {
        ValueSource::WorkspaceDefaults(_) | ValueSource::ExtendedConfig(_) => return Vec::new(),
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
            self.plan_project_scoped(
                project_root,
                workspace_defaults,
                explicit_config,
                ScopedOverrides { overrides, skip_scope: SkipScope::Project },
                &mut Vec::new(),
            )
        })??;
        self.cache.prune_unread(number, std::slice::from_ref(&plan.project_root));
        Ok(plan)
    }

    /// [`Self::plan_project`] on the calling thread, with the scope in which override `skip` names are checked. Pushes
    /// to `read` the config files it tries to read, so a failed plan still names the files that can fix it.
    fn plan_project_scoped(
        &self,
        project_root: &Utf8Path,
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        explicit_config: Option<&Utf8Path>,
        scoped: ScopedOverrides<'_>,
        read: &mut Vec<Utf8PathBuf>,
    ) -> Result<ProjectPlan> {
        let overrides = scoped.overrides;
        let project_root = canonicalize_utf8(project_root).unwrap_or_else(|_| project_root.to_path_buf());
        let (config_path, project_toml): (Utf8PathBuf, Option<FirkinToml>) = if let Some(path) = explicit_config {
            (path.to_path_buf(), Some(load_explicit_firkin_toml_reading(path, read)?))
        } else {
            let default_path = project_root.join("firkin.toml");
            read.push(default_path.clone());
            let loaded = load_firkin_toml_reading(&default_path, read)?;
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
            Some(p) => Some(self.load_tsconfig_cached(p, &project_root).inspect_err(|_| {
                read.extend(extends_chain_files(p));
            })?),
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
            scoped,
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
                | ValueSource::ExtendedConfig(_)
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

        let mut config_inputs = vec![config_path.clone(), project_root.join("package.json")];
        config_inputs.extend(settings.tsconfig_path.value.iter().cloned());
        config_inputs.extend(settings.tsconfig_extends.iter().cloned());
        config_inputs.extend(loaded_tsconfig.iter().flat_map(|ts| ts.0.unloaded_extends.iter().cloned()));
        config_inputs.extend(project_toml.iter().flat_map(|cfg| cfg.extended.iter().map(|ext| ext.path.clone())));
        config_inputs.extend(workspace_defaults.map(|(path, _)| path.to_owned()));
        let scope = ProjectScope {
            project_root: &project_root,
            settings: &settings,
            loaded_tsconfig: loaded_tsconfig.as_ref(),
            barrel_targets: &barrel_targets,
            config_inputs: &config_inputs,
        };
        let live: Vec<&ResolvedEntry> = settings.entries.value.iter().filter(|e| !e.skipped).collect();
        let (planned, unsettled) = self.plan_entries(&live, &scope)?;

        let mut entry_plans = Vec::with_capacity(planned.len());
        let mut matched_omit: BTreeSet<String> = BTreeSet::new();
        for entry in planned {
            entry_plans.push(entry.plan);
            matched_omit.extend(entry.matched_omit);
        }
        entry_plans.sort_by(|a, b| a.name.cmp(&b.name));
        project_diagnostics.extend(unsettled);

        project_diagnostics.extend(unmatched_omit_diagnostics(&settings, &matched_omit));
        Diagnostic::sort_deterministic(&mut project_diagnostics);
        project_diagnostics.dedup();

        let plan = ProjectPlan { project_root, settings, entries: entry_plans, diagnostics: project_diagnostics };
        check_output_collisions(std::slice::from_ref(&plan))?;
        Ok(plan)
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
                .map(|root| {
                    self.plan_project_scoped(
                        root,
                        workspace_defaults,
                        None,
                        ScopedOverrides { overrides, skip_scope: SkipScope::Workspace },
                        &mut Vec::new(),
                    )
                })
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
            self.plan_project_scoped(
                member,
                workspace_defaults,
                None,
                ScopedOverrides { overrides, skip_scope: SkipScope::Workspace },
                &mut Vec::new(),
            )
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
        type Planned<'a> = (&'a Utf8PathBuf, Result<ProjectPlan>, Vec<Utf8PathBuf>);
        let results: Vec<Planned<'_>> = on_planning_threads(|| {
            projects
                .par_iter()
                .map(|root| {
                    let mut read = Vec::new();
                    let res = self.plan_project_scoped(
                        root,
                        workspace_defaults,
                        None,
                        ScopedOverrides { overrides, skip_scope: SkipScope::Workspace },
                        &mut read,
                    );
                    (root, res, read)
                })
                .collect()
        })?;

        let mut plans = Vec::with_capacity(results.len());
        let mut diagnostics = Vec::new();
        let mut failed_inputs = Vec::new();
        let mut has_config_error = false;
        for (root, res, read) in results {
            match res {
                Ok(plan) => plans.push(plan),
                Err(err) => {
                    failed_inputs.extend(read.iter().map(|path| canonicalize_best_effort(path)));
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
        failed_inputs.sort();
        failed_inputs.dedup();
        Ok(WorkspacePlanResult { plans, failed_inputs, diagnostics, has_config_error })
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
