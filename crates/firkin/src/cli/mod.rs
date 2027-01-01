//! Command-line interface for `firkin` (`generate`, `verify`, `explain`, `watch`, `init`, `schema`).

mod init;

use std::collections::BTreeMap;
use std::process::ExitCode;

use camino::{Utf8Path, Utf8PathBuf};
use clap::Parser;

use crate::config::{ProjectOverrides, json_schema_string};
use crate::error::FirkinError;
use crate::file_io::{canonicalize_best_effort, rel_display, resolve_path};
use crate::output::{
    RenderFormat, RenderOptions, render_error, render_explain, render_explain_workspace, render_generate, render_verify,
};
use crate::session::{
    ExecutionTarget, MemberPlan, Session, TargetRequest, WorkspacePlanResult, resolve_execution_target,
};
use crate::types::{Diagnostic, DiagnosticCode, DiagnosticLevel, OverrideSource};
use crate::watch::WatchOptions;

mod args;
mod watch;

pub use self::args::{Cli, Command, PipelineArgs};
#[cfg(any(test, feature = "internals"))]
pub use self::args::{GenerateArgs, OutputArgs};
use self::watch::run_watch;
/// Runs the CLI against `std::env::args_os()` and returns the POSIX exit code (0, 1, or 2).
pub fn run() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let code = if err.use_stderr() { 2 } else { 0 };
            drop(err.print());
            return ExitCode::from(code);
        }
    };

    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    execute(cli, &mut stdout, &mut stderr)
}

/// Runs the parsed CLI into arbitrary writers, returning exit code `0`, `1`, or `2`.
pub fn execute<W1: std::io::Write, W2: std::io::Write>(cli: Cli, stdout: &mut W1, stderr: &mut W2) -> ExitCode {
    let error_format = cli.error_format();
    match execute_inner(cli, stdout, stderr) {
        Ok(code) => code,
        Err(err) => {
            let code = err.exit_code();
            write_fatal_error(err, error_format, stderr);
            ExitCode::from(code)
        }
    }
}

fn write_fatal_error<W: std::io::Write>(err: FirkinError, format: RenderFormat, stderr: &mut W) {
    match format {
        RenderFormat::Text => {
            let report = miette::Report::new(err);
            drop(writeln!(stderr, "{report:?}"));
        }
        RenderFormat::Json | RenderFormat::Toon => {
            let rendered = render_error(&err, format).unwrap_or_else(|_| format!("{err}\n"));
            drop(write_block(stderr, &rendered));
        }
    }
}

fn build_overrides(pipeline: &PipelineArgs) -> crate::error::Result<ProjectOverrides> {
    let mut entries = BTreeMap::new();
    for raw in &pipeline.entries {
        let Some((name, path)) = raw.split_once('=') else {
            return Err(FirkinError::Usage {
                message: format!("invalid `--entry` value `{raw}`; expected `<name>=<path>`"),
            });
        };
        if name.trim().is_empty() || path.trim().is_empty() {
            return Err(FirkinError::Usage {
                message: format!("invalid `--entry` value `{raw}`; both entry name and path must be non-empty"),
            });
        }
        entries.insert(name.trim().to_owned(), path.trim().to_owned());
    }

    let strip_internal = if pipeline.strip_internal {
        Some(true)
    } else if pipeline.no_strip_internal {
        Some(false)
    } else {
        None
    };

    let header = if pipeline.header {
        Some(true)
    } else if pipeline.no_header {
        Some(false)
    } else {
        None
    };

    Ok(ProjectOverrides {
        source: OverrideSource::Cli,
        tsconfig: pipeline.tsconfig.clone(),
        type_format: pipeline.type_format,
        strip_internal,
        specifier_extension: pipeline.specifier_extension,
        cycles: pipeline.cycles,
        header,
        exclude: None,
        omit: None,
        entries_mode: None,
        enabled: None,
        entries,
        fallback_entries: BTreeMap::new(),
        entry: BTreeMap::new(),
        skip: (!pipeline.skip.is_empty()).then(|| pipeline.skip.clone()),
    })
}

fn resolve_cwd(cwd: Option<&Utf8Path>) -> crate::error::Result<Utf8PathBuf> {
    let dir = cwd.unwrap_or_else(|| Utf8Path::new("."));
    resolve_path(dir)
}

fn target_from_pipeline(
    cwd: &Utf8Path,
    pipeline: &PipelineArgs,
    overrides: &ProjectOverrides,
) -> crate::error::Result<ExecutionTarget> {
    resolve_execution_target(&TargetRequest {
        cwd,
        workspace: pipeline.workspace,
        explicit_root: pipeline.root.as_deref(),
        explicit_config: pipeline.config.as_deref(),
        has_explicit_entries: !overrides.entries.is_empty(),
    })
}

fn execute_inner<W1: std::io::Write, W2: std::io::Write>(
    cli: Cli,
    stdout: &mut W1,
    stderr: &mut W2,
) -> crate::error::Result<ExitCode> {
    let Cli { command, generate } = cli;
    match command {
        None => {
            let overrides = build_overrides(&generate.pipeline)?;
            let cwd = resolve_cwd(generate.pipeline.cwd.as_deref())?;
            let target = target_from_pipeline(&cwd, &generate.pipeline, &overrides)?;
            run_pipeline(
                &target,
                &overrides,
                PipelineMode::Generate { force: generate.force },
                generate.output.to_render_options(),
                stdout,
            )
        }
        Some(Command::Schema) => {
            let schema = json_schema_string()?;
            write_line(stdout, &schema)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Init { yes, cwd, force }) => {
            let cwd = resolve_cwd(cwd.as_deref())?;
            init::run_init(&cwd, yes, force, stdout, stderr)
        }
        Some(Command::Watch { debounce_ms, args }) => {
            let overrides = build_overrides(&args.pipeline)?;
            let cwd = resolve_cwd(args.pipeline.cwd.as_deref())?;
            let target = target_from_pipeline(&cwd, &args.pipeline, &overrides)?;
            let watch_opts =
                WatchOptions { debounce: std::time::Duration::from_millis(debounce_ms), force: args.force };
            run_watch(target, &overrides, watch_opts, args.output.to_render_options(), stdout)
        }
        Some(Command::Generate { check, args }) => {
            let overrides = build_overrides(&args.pipeline)?;
            let cwd = resolve_cwd(args.pipeline.cwd.as_deref())?;
            let target = target_from_pipeline(&cwd, &args.pipeline, &overrides)?;
            let mode = if check { PipelineMode::Verify } else { PipelineMode::Generate { force: args.force } };
            run_pipeline(&target, &overrides, mode, args.output.to_render_options(), stdout)
        }
        Some(Command::Verify { pipeline, output }) => {
            let overrides = build_overrides(&pipeline)?;
            let cwd = resolve_cwd(pipeline.cwd.as_deref())?;
            let target = target_from_pipeline(&cwd, &pipeline, &overrides)?;
            run_pipeline(&target, &overrides, PipelineMode::Verify, output.to_render_options(), stdout)
        }
        Some(Command::Explain { path, pipeline, output }) => {
            let overrides = build_overrides(&pipeline)?;
            let cwd = resolve_cwd(pipeline.cwd.as_deref())?;
            run_explain(&cwd, &pipeline, &overrides, path.as_deref(), output.to_render_options(), stdout)
        }
    }
}

fn run_explain<W: std::io::Write>(
    cwd: &Utf8Path,
    pipeline: &PipelineArgs,
    overrides: &ProjectOverrides,
    query_path: Option<&Utf8Path>,
    render_opts: RenderOptions,
    stdout: &mut W,
) -> crate::error::Result<ExitCode> {
    let session = Session::new();
    let target = target_from_pipeline(cwd, pipeline, overrides)?;
    let ws_defaults = target.workspace_defaults_ref();

    match &target {
        ExecutionTarget::Workspace { workspace_root, projects, .. } => {
            if let Some(query) = query_path {
                let query_abs =
                    if query.is_absolute() { resolve_path(query)? } else { resolve_path(&cwd.join(query))? };
                let owner = projects
                    .iter()
                    .map(|p| canonicalize_best_effort(p))
                    .filter(|root| query_abs.starts_with(root))
                    .max_by_key(|root| root.components().count());

                let Some(project_root) = owner else {
                    return Err(FirkinError::Usage {
                        message: format!(
                            "file `{query}` is outside all discovered workspace projects; pass a file inside a workspace package or omit the path"
                        ),
                    });
                };
                match session.plan_workspace_member(projects, ws_defaults, overrides, &project_root)? {
                    MemberPlan::Planned(plan) => {
                        let rendered = render_explain(&plan, Some(&query_abs), render_opts)?;
                        write_block(stdout, &rendered)?;
                        return Ok(ExitCode::SUCCESS);
                    }
                    MemberPlan::ProjectsFailed(planned) => {
                        return explain_workspace_projects(&target, workspace_root, planned, render_opts, stdout);
                    }
                }
            }

            let planned = session.plan_workspace_isolated(projects, ws_defaults, overrides)?;
            explain_workspace_projects(&target, workspace_root, planned, render_opts, stdout)
        }
        ExecutionTarget::Single { project_root, explicit_config, .. } => {
            let plan = session.plan_project(project_root, ws_defaults, explicit_config.as_deref(), overrides)?;
            let rendered = render_explain(&plan, query_path, render_opts)?;
            write_block(stdout, &rendered)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Renders `explain` for every planned workspace project with discovery and per-project diagnostics.
fn explain_workspace_projects<W: std::io::Write>(
    target: &ExecutionTarget,
    workspace_root: &Utf8Path,
    planned: WorkspacePlanResult,
    render_opts: RenderOptions,
    stdout: &mut W,
) -> crate::error::Result<ExitCode> {
    let mut plan_diags = target.discovery_diagnostics().to_vec();
    plan_diags.extend(planned.diagnostics);
    if let Some(skipped_diag) = target.skipped_projects_diagnostic() {
        plan_diags.push(skipped_diag);
    }
    let rendered = render_explain_workspace(workspace_root, &planned.plans, &plan_diags, render_opts)?;
    write_block(stdout, &rendered)?;
    Ok(workspace_exit_code(false, has_error_diagnostic(&plan_diags), planned.has_config_error))
}

#[derive(Debug, Clone, Copy)]
enum PipelineMode {
    Generate { force: bool },
    Verify,
}

fn run_pipeline<W: std::io::Write>(
    target: &ExecutionTarget,
    overrides: &ProjectOverrides,
    mode: PipelineMode,
    render_opts: RenderOptions,
    stdout: &mut W,
) -> crate::error::Result<ExitCode> {
    let session = Session::new();
    let ws_defaults = target.workspace_defaults_ref();

    match target {
        ExecutionTarget::Workspace { workspace_root, projects, auto_detected_marker, .. } => {
            if let Some(marker) = auto_detected_marker
                && render_opts.format == RenderFormat::Text
                && !render_opts.quiet
            {
                write_line(stdout, &format!("workspace mode (detected {})", rel_display(marker, workspace_root)))?;
            }
            let planned = session.plan_workspace_isolated(projects, ws_defaults, overrides)?;
            let mut all_project_diags = target.discovery_diagnostics().to_vec();
            all_project_diags.extend(planned.diagnostics);
            if let Some(skipped_diag) = target.skipped_projects_diagnostic() {
                all_project_diags.push(skipped_diag);
            }
            let stats = session.stats();

            for plan in &planned.plans {
                all_project_diags.extend(plan.diagnostics.iter().cloned());
            }

            match mode {
                PipelineMode::Verify => {
                    let mut all_verify = Vec::new();
                    for plan in &planned.plans {
                        match session.verify_project(plan) {
                            Ok(entries) => all_verify.extend(entries),
                            Err(err) => all_project_diags.push(workspace_error_diag(&plan.project_root, &err)),
                        }
                    }
                    Diagnostic::sort_deterministic(&mut all_project_diags);
                    let stale = all_verify.iter().any(|r| !r.in_sync);
                    let has_err = has_error_diagnostic(&all_project_diags)
                        || all_verify.iter().any(|r| has_error_diagnostic(&r.diagnostics));
                    let rendered = render_verify(workspace_root, &all_verify, &all_project_diags, &stats, render_opts)?;
                    write_block(stdout, &rendered)?;
                    Ok(workspace_exit_code(stale, has_err, planned.has_config_error))
                }
                PipelineMode::Generate { force } => {
                    let mut all_gen = Vec::new();
                    for plan in &planned.plans {
                        match session.generate_project(plan, force) {
                            Ok(entries) => all_gen.extend(entries),
                            Err(err) => all_project_diags.push(workspace_error_diag(&plan.project_root, &err)),
                        }
                    }
                    Diagnostic::sort_deterministic(&mut all_project_diags);
                    let has_err = has_error_diagnostic(&all_project_diags)
                        || all_gen.iter().any(|r| has_error_diagnostic(&r.diagnostics));
                    let rendered = render_generate(workspace_root, &all_gen, &all_project_diags, &stats, render_opts)?;
                    write_block(stdout, &rendered)?;
                    Ok(workspace_exit_code(false, has_err, planned.has_config_error))
                }
            }
        }
        ExecutionTarget::Single { project_root, explicit_config, .. } => {
            let plan = session.plan_project(project_root, ws_defaults, explicit_config.as_deref(), overrides)?;
            let stats = session.stats();

            match mode {
                PipelineMode::Verify => {
                    let results = session.verify_project(&plan)?;
                    let stale = results.iter().any(|r| !r.in_sync);
                    let has_err = has_error_diagnostic(&plan.diagnostics)
                        || results.iter().any(|r| has_error_diagnostic(&r.diagnostics));
                    let rendered = render_verify(&plan.project_root, &results, &plan.diagnostics, &stats, render_opts)?;
                    write_block(stdout, &rendered)?;
                    Ok(if stale || has_err { ExitCode::from(1) } else { ExitCode::SUCCESS })
                }
                PipelineMode::Generate { force } => {
                    let results = session.generate_project(&plan, force)?;
                    let has_err = has_error_diagnostic(&plan.diagnostics)
                        || results.iter().any(|r| has_error_diagnostic(&r.diagnostics));
                    let rendered =
                        render_generate(&plan.project_root, &results, &plan.diagnostics, &stats, render_opts)?;
                    write_block(stdout, &rendered)?;
                    Ok(if has_err { ExitCode::from(1) } else { ExitCode::SUCCESS })
                }
            }
        }
    }
}

fn workspace_error_diag(project_root: &Utf8Path, err: &FirkinError) -> Diagnostic {
    Diagnostic::new(
        DiagnosticLevel::Error,
        DiagnosticCode::WorkspaceProjectError,
        err.to_string(),
        Some(project_root.to_owned()),
    )
    .with_field("errorCode", err.code())
    .with_field("errorClass", if err.is_config_or_usage_error() { "config" } else { "runtime" })
}

fn workspace_exit_code(stale: bool, has_err: bool, has_config_error: bool) -> ExitCode {
    if has_config_error {
        ExitCode::from(2)
    } else if stale || has_err {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

pub(super) fn write_line<W: std::io::Write>(writer: &mut W, line: &str) -> crate::error::Result<()> {
    writeln!(writer, "{line}")
        .map_err(|e| crate::file_io::FileIoError::new(crate::file_io::FileIoOp::Write, "stdout", e).into())
}

pub(super) fn write_block<W: std::io::Write>(writer: &mut W, text: &str) -> crate::error::Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    write!(writer, "{text}")
        .map_err(|e| crate::file_io::FileIoError::new(crate::file_io::FileIoOp::Write, "stdout", e))?;
    if !text.ends_with('\n') {
        write_line(writer, "")?;
    }
    Ok(())
}

fn is_broken_pipe(err: &FirkinError) -> bool {
    matches!(err, FirkinError::Io(io_err) if io_err.source.kind() == std::io::ErrorKind::BrokenPipe)
}

fn has_error_diagnostic(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.level == DiagnosticLevel::Error)
}

#[cfg(test)]
mod tests;
