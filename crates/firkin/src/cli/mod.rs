//! Command-line interface for `firkin` (`generate`, `verify`, `explain`, `watch`, `init`, `schema`).

mod init;

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use camino::{Utf8Path, Utf8PathBuf};
use clap::{Args, Parser, Subcommand};

use crate::config::{ProjectOverrides, json_schema_string};
use crate::error::FirkinError;
use crate::file_io::{canonicalize_best_effort, rel_display, resolve_path};
use crate::output::{
    DEFAULT_ROW_CAP, RenderFormat, RenderOptions, render_error, render_explain, render_explain_workspace,
    render_generate, render_verify,
};
use crate::session::{ExecutionTarget, Session, TargetRequest, resolve_execution_target};
use crate::types::{CyclePolicy, Diagnostic, DiagnosticLevel, OverrideSource, SpecifierExtension, TypeFormat};
use crate::watch::{WatchOptions, WatchRequest, watch_projects};

/// tsconfig-aware, monorepo-aware TypeScript barrel file generator.
#[derive(Debug, Parser)]
#[command(name = "firkin", version, about, args_conflicts_with_subcommands = true)]
pub struct Cli {
    /// Subcommand to execute (defaults to `generate`).
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Options used when running `firkin` without a subcommand (equivalent to `firkin generate`).
    #[command(flatten)]
    pub generate: GenerateArgs,
}

impl Cli {
    fn error_format(&self) -> RenderFormat {
        match &self.command {
            None => self.generate.output.format,
            Some(Command::Generate { args, .. } | Command::Watch { args, .. }) => args.output.format,
            Some(Command::Verify { output, .. } | Command::Explain { output, .. }) => output.format,
            Some(Command::Init { .. } | Command::Schema) => RenderFormat::Text,
        }
    }
}

/// Top-level CLI subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Regenerate barrel files and write those that changed.
    Generate {
        /// Verify only without writing (alias for `firkin verify`).
        #[arg(long)]
        check: bool,
        /// Generation and output options.
        #[command(flatten)]
        args: GenerateArgs,
    },
    /// Verify barrels against disk and exit 1 if any barrel is stale.
    Verify {
        /// Project and configuration override options.
        #[command(flatten)]
        pipeline: PipelineArgs,
        /// Output rendering options.
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Explain resolved settings, tsconfig provenance, or why one file is included or excluded.
    Explain {
        /// Optional path to a specific file to explain.
        path: Option<Utf8PathBuf>,
        /// Project and configuration override options.
        #[command(flatten)]
        pipeline: PipelineArgs,
        /// Output rendering options.
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Watch source directories and regenerate barrels on change.
    Watch {
        /// Debounce duration in milliseconds after the last relevant file change.
        #[arg(long, default_value_t = 75)]
        debounce_ms: u64,
        /// Generation and output options.
        #[command(flatten)]
        args: GenerateArgs,
    },
    /// Create a minimal `firkin.toml` after inspecting the project.
    Init {
        /// Accept detected defaults without interactive prompts.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Project directory (defaults to current working directory).
        #[arg(long)]
        cwd: Option<Utf8PathBuf>,
        /// Overwrite an existing `firkin.toml`.
        #[arg(long)]
        force: bool,
    },
    /// Print the JSON Schema (Draft 2020-12) for `firkin.toml`.
    Schema,
}

/// Flags shared by `generate`, `verify`, `explain`, and `watch`.
#[derive(Debug, Default, Args)]
#[allow(clippy::struct_excessive_bools)]
pub struct PipelineArgs {
    /// Project directory (defaults to current working directory).
    #[arg(long)]
    pub cwd: Option<Utf8PathBuf>,

    /// Run across every project in the workspace.
    #[arg(long, alias = "all")]
    pub workspace: bool,

    /// Explicit workspace root override.
    #[arg(long)]
    pub root: Option<Utf8PathBuf>,

    /// Explicit path to `firkin.toml`.
    #[arg(long)]
    pub config: Option<Utf8PathBuf>,

    /// Explicit path to `tsconfig.json`.
    #[arg(long)]
    pub tsconfig: Option<String>,

    /// Add or override an entry (`name=path`), repeatable.
    #[arg(long = "entry")]
    pub entries: Vec<String>,

    /// Skip generating an entry by name while keeping its directory excluded from other barrels.
    #[arg(long = "skip")]
    pub skip: Vec<String>,

    /// Output syntax for type re-exports.
    #[arg(long, value_enum)]
    pub type_format: Option<TypeFormat>,

    /// Strip `@internal` exports.
    #[arg(long, conflicts_with = "no_strip_internal")]
    pub strip_internal: bool,

    /// Keep `@internal` exports even when tsconfig sets `stripInternal`.
    #[arg(long, conflicts_with = "strip_internal")]
    pub no_strip_internal: bool,

    /// Extension added to relative module specifiers in generated barrels.
    #[arg(long, value_enum)]
    pub specifier_extension: Option<SpecifierExtension>,

    /// Severity for barrel-induced import cycles.
    #[arg(long, value_enum)]
    pub cycles: Option<CyclePolicy>,

    /// Include the generated header comment.
    #[arg(long, conflicts_with = "no_header")]
    pub header: bool,

    /// Omit the generated header comment.
    #[arg(long, conflicts_with = "header")]
    pub no_header: bool,
}

/// Output formatting flags shared by `generate`, `verify`, `explain`, and `watch`.
#[derive(Debug, Args)]
pub struct OutputArgs {
    /// Output format.
    #[arg(long, value_enum, default_value_t = RenderFormat::Text)]
    pub format: RenderFormat,

    /// Include auto-detected setting details and performance stats.
    #[arg(long)]
    pub verbose: bool,

    /// Print errors only.
    #[arg(long)]
    pub quiet: bool,

    /// Maximum rows shown in list outputs before truncating.
    #[arg(long, default_value_t = DEFAULT_ROW_CAP)]
    pub limit: usize,
}

impl Default for OutputArgs {
    fn default() -> Self {
        Self { format: RenderFormat::Text, verbose: false, quiet: false, limit: DEFAULT_ROW_CAP }
    }
}

impl OutputArgs {
    const fn to_render_options(&self) -> RenderOptions {
        RenderOptions { format: self.format, verbose: self.verbose, quiet: self.quiet, limit: self.limit }
    }
}

/// Combined flags for `generate` (including default invocation) and `watch`.
#[derive(Debug, Default, Args)]
pub struct GenerateArgs {
    /// Project and configuration override options.
    #[command(flatten)]
    pub pipeline: PipelineArgs,

    /// Overwrite existing target files even if they contain non-barrel code.
    #[arg(long)]
    pub force: bool,

    /// Output rendering options.
    #[command(flatten)]
    pub output: OutputArgs,
}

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
            let code = exit_code_for_error(&err);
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

const fn exit_code_for_error(err: &FirkinError) -> u8 {
    if err.is_config_or_usage_error() { 2 } else { 1 }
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
        skip: pipeline.skip.clone(),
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
                let plan = session.plan_project(&project_root, ws_defaults, None, overrides)?;
                let rendered = render_explain(&plan, Some(&query_abs), render_opts)?;
                write_block(stdout, &rendered)?;
                return Ok(ExitCode::SUCCESS);
            }

            let planned = session.plan_workspace_isolated(projects, ws_defaults, overrides)?;
            let mut plan_diags = target.discovery_diagnostics().to_vec();
            plan_diags.extend(planned.diagnostics);
            if let Some(skipped_diag) = target.skipped_projects_diagnostic() {
                plan_diags.push(skipped_diag);
            }
            let rendered = render_explain_workspace(workspace_root, &planned.plans, &plan_diags, render_opts)?;
            write_block(stdout, &rendered)?;
            Ok(workspace_exit_code(false, has_error_diagnostic(&plan_diags), planned.has_config_error))
        }
        ExecutionTarget::Single { project_root, explicit_config, .. } => {
            let plan = session.plan_project(project_root, ws_defaults, explicit_config.as_deref(), overrides)?;
            let rendered = render_explain(&plan, query_path, render_opts)?;
            write_block(stdout, &rendered)?;
            Ok(ExitCode::SUCCESS)
        }
    }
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
    Diagnostic::new(DiagnosticLevel::Error, "workspace.project-error", err.to_string(), Some(project_root.to_owned()))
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

struct SignalGuard {
    ids: Vec<signal_hook::SigId>,
}

impl SignalGuard {
    fn register_stop(stop: &Arc<AtomicBool>) -> Self {
        let mut ids = Vec::with_capacity(2);
        for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
            if let Ok(id) = signal_hook::flag::register(sig, Arc::clone(stop)) {
                ids.push(id);
            }
        }
        Self { ids }
    }
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

fn run_watch<W: std::io::Write>(
    target: ExecutionTarget,
    overrides: &ProjectOverrides,
    opts: WatchOptions,
    render_opts: RenderOptions,
    stdout: &mut W,
) -> crate::error::Result<ExitCode> {
    let stop = Arc::new(AtomicBool::new(false));
    let _guard = SignalGuard::register_stop(&stop);
    run_watch_with_stop(target, overrides, opts, render_opts, &stop, stdout)
}

fn run_watch_with_stop<W: std::io::Write>(
    target: ExecutionTarget,
    overrides: &ProjectOverrides,
    opts: WatchOptions,
    render_opts: RenderOptions,
    stop: &AtomicBool,
    stdout: &mut W,
) -> crate::error::Result<ExitCode> {
    let session = Session::new();
    let base_dir = canonicalize_best_effort(target.base_dir());
    let skipped_diag = target.skipped_projects_diagnostic();
    let request = WatchRequest { target, overrides, options: opts };

    let mut initial_cycle = true;
    watch_projects(&session, &request, stop, |results, diags, stats| {
        let mut combined = diags.to_vec();
        if initial_cycle && let Some(skipped) = &skipped_diag {
            combined.push(skipped.clone());
        }
        initial_cycle = false;
        let Ok(rendered) = render_generate(&base_dir, results, &combined, stats, render_opts) else {
            return;
        };
        if let Err(err) = write_block(stdout, &rendered) {
            if is_broken_pipe(&err) {
                stop.store(true, Ordering::Relaxed);
            }
            return;
        }
        if let Err(err) = stdout.flush()
            && err.kind() == std::io::ErrorKind::BrokenPipe
        {
            stop.store(true, Ordering::Relaxed);
        }
    })?;
    Ok(ExitCode::SUCCESS)
}

fn is_broken_pipe(err: &FirkinError) -> bool {
    matches!(err, FirkinError::Io(io_err) if io_err.source.kind() == std::io::ErrorKind::BrokenPipe)
}

fn has_error_diagnostic(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.level == DiagnosticLevel::Error)
}

#[cfg(test)]
mod tests;
