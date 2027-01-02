//! One plan-and-generate pass over the watched target, and refreshing the target between passes.

use camino::Utf8PathBuf;

use super::events::PendingCycle;

use crate::config::{ProjectOverrides, load_workspace_defaults};
use crate::error::Result;
use crate::session::{ExecutionTarget, LoadedWorkspaceDefaults, Session};
use crate::types::{Diagnostic, DiagnosticCode, DiagnosticLevel, EntryGenerateResult, ProjectPlan};
use crate::workspace::discover_projects;

pub(super) struct CycleOutput {
    pub(super) plans: Vec<ProjectPlan>,
    /// Config files the projects that failed to plan read or tried to read.
    pub(super) failed_inputs: Vec<Utf8PathBuf>,
    pub(super) results: Vec<EntryGenerateResult>,
    pub(super) diagnostics: Vec<Diagnostic>,
}

pub(super) fn execute_cycle(
    session: &Session,
    target: &ExecutionTarget,
    overrides: &ProjectOverrides,
    force: bool,
) -> Result<CycleOutput> {
    let ws_defaults = target.workspace_defaults_ref();

    match target {
        ExecutionTarget::Single { project_root, explicit_config, .. } => {
            let plan = session.plan_project(project_root, ws_defaults, explicit_config.as_deref(), overrides)?;
            let results = session.generate_project(&plan, force)?;
            let mut diagnostics = plan.diagnostics.clone();
            Diagnostic::sort_deterministic(&mut diagnostics);
            diagnostics.dedup();
            Ok(CycleOutput { plans: vec![plan], failed_inputs: Vec::new(), results, diagnostics })
        }
        ExecutionTarget::Workspace { projects, discovery_diagnostics, .. } => {
            let mut diagnostics = discovery_diagnostics.clone();
            if projects.is_empty() {
                Diagnostic::sort_deterministic(&mut diagnostics);
                diagnostics.dedup();
                return Ok(CycleOutput {
                    plans: Vec::new(),
                    failed_inputs: Vec::new(),
                    results: Vec::new(),
                    diagnostics,
                });
            }

            let planned = session.plan_workspace_isolated(projects, ws_defaults, overrides)?;
            diagnostics.extend(planned.diagnostics);

            let mut results = Vec::new();
            for plan in &planned.plans {
                diagnostics.extend(plan.diagnostics.iter().cloned());
                match session.generate_project(plan, force) {
                    Ok(generated) => results.extend(generated),
                    Err(err) => {
                        diagnostics.push(
                            Diagnostic::new(
                                DiagnosticLevel::Error,
                                DiagnosticCode::WorkspaceProjectError,
                                err.to_string(),
                                Some(plan.project_root.clone()),
                            )
                            .with_field("errorCode", err.code())
                            .with_field(
                                "errorClass",
                                if err.is_config_or_usage_error() { "config" } else { "runtime" },
                            ),
                        );
                    }
                }
            }
            Diagnostic::sort_deterministic(&mut diagnostics);
            diagnostics.dedup();
            Ok(CycleOutput { plans: planned.plans, failed_inputs: planned.failed_inputs, results, diagnostics })
        }
    }
}

pub(super) fn refresh_target(target: &mut ExecutionTarget) -> Result<()> {
    match target {
        ExecutionTarget::Single { workspace_root, workspace_defaults, .. } => {
            *workspace_defaults = workspace_root
                .as_deref()
                .map(load_workspace_defaults)
                .transpose()?
                .flatten()
                .map(|(path, defaults)| LoadedWorkspaceDefaults { path, defaults });
        }
        ExecutionTarget::Workspace {
            workspace_root,
            workspace_defaults,
            projects,
            skipped_disabled,
            skipped_non_library,
            discovery_diagnostics,
            ..
        } => {
            *workspace_defaults = load_workspace_defaults(workspace_root)?
                .map(|(path, defaults)| LoadedWorkspaceDefaults { path, defaults });
            let discovered = discover_projects(workspace_root, workspace_defaults.is_some())?;
            *projects = discovered.projects;
            *skipped_disabled = discovered.skipped_disabled;
            *skipped_non_library = discovered.skipped_non_library;
            *discovery_diagnostics = discovered.diagnostics;
        }
    }
    Ok(())
}

pub(super) fn apply_pending_invalidation(session: &Session, pending: &mut PendingCycle) {
    if pending.clear_all_cache {
        session.clear_cache();
        pending.clear_all_cache = false;
        pending.invalidated_tsconfigs.clear();
        return;
    }
    for path in pending.invalidated_tsconfigs.drain(..) {
        session.invalidate_tsconfig(&path);
    }
}

pub(super) fn has_non_derived_diagnostics(results: &[EntryGenerateResult], project_diagnostics: &[Diagnostic]) -> bool {
    project_diagnostics.iter().any(|diag| !diag.is_derived_info())
        || results.iter().any(|entry| entry.diagnostics.iter().any(|diag| !diag.is_derived_info()))
}

pub(super) fn has_error_diagnostic(results: &[EntryGenerateResult], project_diagnostics: &[Diagnostic]) -> bool {
    project_diagnostics.iter().any(|diag| diag.level == DiagnosticLevel::Error)
        || results.iter().any(|entry| entry.diagnostics.iter().any(|diag| diag.level == DiagnosticLevel::Error))
}
