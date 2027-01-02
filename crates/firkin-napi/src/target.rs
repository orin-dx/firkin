//! Target resolution and planning: the CLI's single-project or workspace decision, then one plan per project.

use camino::{Utf8Path, Utf8PathBuf};
use firkin::error::FirkinError;
use firkin::types::{Diagnostic, ProjectPlan};
use firkin::{ExecutionTarget, Session, TargetRequest, canonicalize_best_effort, resolve_execution_target};

use crate::ParsedOptions;

/// Every project a call covers, planned, with the directory its report paths are relative to.
pub(crate) struct PlannedTarget {
    /// Project root for a single project, workspace root for a workspace.
    pub(crate) base_dir: Utf8PathBuf,
    /// One plan per project that planned, sorted by project root.
    pub(crate) plans: Vec<ProjectPlan>,
    /// Target-level diagnostics: discovery, skipped members, members that failed to plan, and each plan's own.
    pub(crate) diagnostics: Vec<Diagnostic>,
    /// Config files the members that failed to plan read or tried to read, canonical and sorted, so a fix to a
    /// broken or missing base outside the member is seen.
    pub(crate) failed_inputs: Vec<Utf8PathBuf>,
    /// Canonical roots of workspace members that produced no plan, sorted. They have no inputs, so a caller deciding
    /// relevance from inputs alone would never retry them.
    pub(crate) unplanned_roots: Vec<Utf8PathBuf>,
    /// Directories holding workspace members, sorted; a package created or removed in one changes the member list.
    pub(crate) member_parent_dirs: Vec<Utf8PathBuf>,
    /// The workspace root's marker files (`firkin.toml`, `pnpm-workspace.yaml`, `package.json`,
    /// `.moon/workspace.yml`), whether or not they exist.
    pub(crate) workspace_markers: Vec<Utf8PathBuf>,
}

fn to_strings(paths: &[Utf8PathBuf]) -> Vec<String> {
    paths.iter().map(|path| path.as_str().to_owned()).collect()
}

impl PlannedTarget {
    pub(crate) fn unplanned_roots(&self) -> Vec<String> {
        to_strings(&self.unplanned_roots)
    }

    pub(crate) fn member_parent_dirs(&self) -> Vec<String> {
        to_strings(&self.member_parent_dirs)
    }

    pub(crate) fn workspace_markers(&self) -> Vec<String> {
        to_strings(&self.workspace_markers)
    }

    /// Absolute paths any entry plan read, and the config files members that failed to plan read, sorted and unique.
    pub(crate) fn inputs(&self) -> Vec<String> {
        let mut inputs: Vec<String> = self
            .plans
            .iter()
            .flat_map(|plan| &plan.entries)
            .flat_map(|entry| &entry.inputs)
            .chain(&self.failed_inputs)
            .map(|path| path.as_str().to_owned())
            .collect();
        inputs.sort();
        inputs.dedup();
        inputs
    }
}

/// Resolves the call's target the way the CLI does without `--workspace` or `--root`: a workspace root with no
/// `src/` and no `[entries]` runs every member, anything else is one project. Bundler fallback entries count as
/// explicit entries here, since a Vite `build.lib.entry` names one project, not a workspace.
pub(crate) fn resolve_target(parsed: &ParsedOptions) -> Result<ExecutionTarget, FirkinError> {
    let cwd = canonicalize_best_effort(&parsed.cwd);
    resolve_execution_target(&TargetRequest {
        cwd: &cwd,
        workspace: false,
        explicit_root: None,
        explicit_config: parsed.explicit_config.as_deref(),
        has_explicit_entries: !parsed.overrides.entries.is_empty() || !parsed.overrides.fallback_entries.is_empty(),
    })
}

/// Plans every project of `target`. A member that fails to plan becomes an error diagnostic, as in the CLI.
pub(crate) fn plan_target(
    session: &Session,
    target: &ExecutionTarget,
    parsed: &ParsedOptions,
) -> Result<PlannedTarget, FirkinError> {
    let ws_defaults = target.workspace_defaults_ref();
    match target {
        ExecutionTarget::Single { project_root, explicit_config, .. } => {
            let plan =
                session.plan_project(project_root, ws_defaults, explicit_config.as_deref(), &parsed.overrides)?;
            Ok(PlannedTarget {
                base_dir: plan.project_root.clone(),
                diagnostics: plan.diagnostics.clone(),
                plans: vec![plan],
                failed_inputs: Vec::new(),
                unplanned_roots: Vec::new(),
                member_parent_dirs: Vec::new(),
                workspace_markers: Vec::new(),
            })
        }
        ExecutionTarget::Workspace { workspace_root, projects, .. } => {
            let mut diagnostics = target.discovery_diagnostics().to_vec();
            diagnostics.extend(target.skipped_projects_diagnostic());
            let (plans, failed_inputs) = if projects.is_empty() {
                (Vec::new(), Vec::new())
            } else {
                let planned = session.plan_workspace_isolated(projects, ws_defaults, &parsed.overrides)?;
                diagnostics.extend(planned.diagnostics);
                (planned.plans, planned.failed_inputs)
            };
            for plan in &plans {
                diagnostics.extend(plan.diagnostics.iter().cloned());
            }
            let planned_roots: Vec<Utf8PathBuf> =
                plans.iter().map(|plan| canonicalize_best_effort(&plan.project_root)).collect();
            let member_roots: Vec<Utf8PathBuf> = projects.iter().map(|root| canonicalize_best_effort(root)).collect();
            let mut unplanned_roots: Vec<Utf8PathBuf> =
                member_roots.iter().filter(|root| !planned_roots.contains(root)).cloned().collect();
            unplanned_roots.sort();
            let mut member_parent_dirs: Vec<Utf8PathBuf> =
                member_roots.iter().filter_map(|root| root.parent().map(Utf8Path::to_path_buf)).collect();
            member_parent_dirs.sort();
            member_parent_dirs.dedup();
            let ws_root = canonicalize_best_effort(workspace_root);
            let workspace_markers = ["firkin.toml", "pnpm-workspace.yaml", "package.json", ".moon/workspace.yml"]
                .iter()
                .map(|name| ws_root.join(name))
                .collect();
            Ok(PlannedTarget {
                base_dir: workspace_root.clone(),
                plans,
                diagnostics,
                failed_inputs,
                unplanned_roots,
                member_parent_dirs,
                workspace_markers,
            })
        }
    }
}
