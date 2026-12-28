//! Command-line interface for `firkin` (`generate`, `verify`, `explain`, `init`, `schema`).

mod init;

use std::collections::BTreeMap;
use std::process::ExitCode;

use camino::{Utf8Path, Utf8PathBuf};
use clap::{Args, Parser, Subcommand};

use crate::config::{CliOverrides, json_schema_string, load_workspace_defaults};
use crate::error::FirkinError;
use crate::file_io::resolve_path;
use crate::output::{
    DEFAULT_ROW_CAP, RenderFormat, RenderOptions, render_explain, render_explain_workspace, render_generate,
    render_verify,
};
use crate::session::Session;
use crate::types::{CyclePolicy, Diagnostic, DiagnosticLevel, SpecifierExtension, TypeFormat};
use crate::watch::{WatchOptions, watch_projects};
use crate::workspace::{discover_projects, find_workspace_root, should_auto_workspace};

/// tsconfig-aware, monorepo-aware TypeScript barrel file generator.
#[derive(Debug, Parser)]
#[command(name = "firkin", version, about)]
pub struct Cli {
    /// Subcommand to execute (defaults to `generate`).
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Common options accepted by every command.
    #[command(flatten)]
    pub common: CommonArgs,
}

/// Top-level CLI subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Regenerate barrel files and write those that changed.
    Generate {
        /// Verify only without writing (alias for `firkin verify`).
        #[arg(long)]
        check: bool,
    },
    /// Verify barrels against disk and exit 1 if any barrel is stale.
    Verify,
    /// Explain resolved settings, tsconfig provenance, or why one file is included or excluded.
    Explain {
        /// Optional path to a specific file to explain.
        path: Option<Utf8PathBuf>,
    },
    /// Watch entry territories and regenerate barrels on change.
    Watch {
        /// Debounce duration in milliseconds after the last relevant file change.
        #[arg(long, default_value_t = 75)]
        debounce_ms: u64,
    },
    /// Create a minimal `firkin.toml` after inspecting the project.
    Init {
        /// Accept detected defaults without interactive prompts.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Print the JSON Schema (Draft 2020-12) for `firkin.toml`.
    Schema,
}

/// Shared flags accepted by all commands.
#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools)]
pub struct CommonArgs {
    /// Project directory (defaults to current working directory).
    #[arg(long, global = true)]
    pub cwd: Option<Utf8PathBuf>,

    /// Run across every project in the workspace.
    #[arg(long, alias = "all", global = true)]
    pub workspace: bool,

    /// Explicit workspace root override.
    #[arg(long, global = true)]
    pub root: Option<Utf8PathBuf>,

    /// Explicit path to `firkin.toml`.
    #[arg(long, global = true)]
    pub config: Option<Utf8PathBuf>,

    /// Explicit path to `tsconfig.json`.
    #[arg(long, global = true)]
    pub tsconfig: Option<String>,

    /// Add or override an entry (`name=path`), repeatable.
    #[arg(long = "entry", global = true)]
    pub entries: Vec<String>,

    /// Skip an entry by name (keeps peer boundaries), repeatable.
    #[arg(long = "skip", global = true)]
    pub skip: Vec<String>,

    /// Type export format (`declaration` or `modifier`).
    #[arg(long, global = true)]
    pub type_format: Option<String>,

    /// Strip `@internal` exports.
    #[arg(long, conflicts_with = "no_strip_internal", global = true)]
    pub strip_internal: bool,

    /// Keep `@internal` exports even when tsconfig sets `stripInternal`.
    #[arg(long, conflicts_with = "strip_internal", global = true)]
    pub no_strip_internal: bool,

    /// Specifier extension mode (`auto`, `none`, `js`, `ts`).
    #[arg(long, global = true)]
    pub specifier_extension: Option<String>,

    /// Cycle severity (`warn`, `error`, `off`).
    #[arg(long, global = true)]
    pub cycles: Option<String>,

    /// Include the generated header comment.
    #[arg(long, conflicts_with = "no_header", global = true)]
    pub header: bool,

    /// Omit the generated header comment.
    #[arg(long, conflicts_with = "header", global = true)]
    pub no_header: bool,

    /// Overwrite existing target files even if they contain non-barrel code.
    #[arg(long, global = true)]
    pub force: bool,

    /// Output format (`text`, `json`, `toon`).
    #[arg(long, default_value = "text", global = true)]
    pub format: String,

    /// Include `derived.*` diagnostics and telemetry.
    #[arg(long, global = true)]
    pub verbose: bool,

    /// Print errors only.
    #[arg(long, global = true)]
    pub quiet: bool,

    /// Maximum rows shown in list outputs before truncating.
    #[arg(long, default_value_t = DEFAULT_ROW_CAP, global = true)]
    pub limit: usize,
}

/// Runs the CLI against `std::env::args_os()` and returns the POSIX exit code (0, 1, or 2).
pub fn run() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let code = if err.use_stderr() { 2 } else { 0 };
            if err.print().is_err() {
                return ExitCode::from(code);
            }
            return ExitCode::from(code);
        }
    };

    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    execute(cli, &mut stdout, &mut stderr)
}

/// Runs the parsed CLI into arbitrary writers, returning exit code `0`, `1`, or `2`.
pub fn execute<W1: std::io::Write, W2: std::io::Write>(cli: Cli, stdout: &mut W1, stderr: &mut W2) -> ExitCode {
    match execute_inner(cli, stdout, stderr) {
        Ok(code) => code,
        Err(err) => {
            let code = exit_code_for_error(&err);
            let report = miette::Report::new(err);
            if writeln!(stderr, "{report:?}").is_err() {
                return ExitCode::from(code);
            }
            ExitCode::from(code)
        }
    }
}

fn exit_code_for_error(err: &FirkinError) -> u8 {
    match err {
        FirkinError::InvalidConfig { .. }
        | FirkinError::UnknownConfigKey { .. }
        | FirkinError::InvalidConfigValue { .. }
        | FirkinError::EntryPathEscapesRoot { .. } => 2,
        FirkinError::Io(_)
        | FirkinError::TsconfigLoad { .. }
        | FirkinError::PackageJsonParse { .. }
        | FirkinError::Parse { .. }
        | FirkinError::NonBarrelTarget { .. }
        | FirkinError::OutputCollision { .. }
        | FirkinError::NonUtf8Path { .. } => 1,
    }
}

fn build_overrides(common: &CommonArgs) -> crate::error::Result<CliOverrides> {
    let mut entries = BTreeMap::new();
    for raw in &common.entries {
        let Some((name, path)) = raw.split_once('=') else {
            return Err(FirkinError::InvalidConfigValue {
                key: "entry".to_owned(),
                value: raw.clone(),
                expected: "<name>=<path>",
            });
        };
        if name.trim().is_empty() || path.trim().is_empty() {
            return Err(FirkinError::InvalidConfigValue {
                key: "entry".to_owned(),
                value: raw.clone(),
                expected: "<name>=<path>",
            });
        }
        entries.insert(name.trim().to_owned(), path.trim().to_owned());
    }

    let strip_internal = if common.strip_internal {
        Some(true)
    } else if common.no_strip_internal {
        Some(false)
    } else {
        None
    };

    let header = if common.header {
        Some(true)
    } else if common.no_header {
        Some(false)
    } else {
        None
    };

    Ok(CliOverrides {
        tsconfig: common.tsconfig.clone(),
        type_format: common.type_format.as_deref().map(TypeFormat::parse).transpose()?,
        strip_internal,
        specifier_extension: common.specifier_extension.as_deref().map(SpecifierExtension::parse).transpose()?,
        cycles: common.cycles.as_deref().map(CyclePolicy::parse).transpose()?,
        header,
        entries,
        fallback_entries: BTreeMap::new(),
        skip: common.skip.clone(),
    })
}

fn resolve_cwd(common: &CommonArgs) -> crate::error::Result<Utf8PathBuf> {
    let dir = common.cwd.as_deref().unwrap_or_else(|| Utf8Path::new("."));
    resolve_path(dir)
}

enum ExecutionTarget {
    Single {
        project_root: Utf8PathBuf,
        workspace_root: Option<Utf8PathBuf>,
        explicit_config: Option<Utf8PathBuf>,
    },
    Workspace {
        workspace_root: Utf8PathBuf,
        projects: Vec<Utf8PathBuf>,
        skipped_disabled: usize,
        skipped_non_library: usize,
        auto_detected_marker: Option<Utf8PathBuf>,
    },
}

fn skipped_projects_diagnostic(skipped_disabled: usize, skipped_non_library: usize) -> Option<Diagnostic> {
    if skipped_disabled == 0 && skipped_non_library == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if skipped_disabled > 0 {
        parts.push(format!("{skipped_disabled} disabled"));
    }
    if skipped_non_library > 0 {
        parts.push(format!("{skipped_non_library} non-library"));
    }
    let mut diag = Diagnostic::new(
        DiagnosticLevel::Info,
        "workspace.skipped-projects",
        format!("skipped {} project(s)", parts.join(", ")),
        None,
    );
    if skipped_disabled > 0 {
        diag = diag.with_field("disabled", skipped_disabled.to_string());
    }
    if skipped_non_library > 0 {
        diag = diag.with_field("nonLibrary", skipped_non_library.to_string());
    }
    Some(diag)
}

fn resolve_workspace_root(
    cwd: &Utf8Path,
    explicit_root: Option<&Utf8Path>,
) -> crate::error::Result<Option<Utf8PathBuf>> {
    if let Some(root) = explicit_root {
        return Ok(Some(resolve_path(root)?));
    }
    Ok(find_workspace_root(cwd).map(|ws| ws.root))
}

fn resolve_execution_target(
    cwd: &Utf8Path,
    common: &CommonArgs,
    overrides: &CliOverrides,
) -> crate::error::Result<ExecutionTarget> {
    if common.workspace
        && let Some(cfg) = &common.config
    {
        return Err(FirkinError::InvalidConfigValue {
            key: "config".to_owned(),
            value: cfg.to_string(),
            expected: "omit --config in --workspace mode (use workspace root firkin.toml or --root)",
        });
    }

    let auto_ws = if !common.workspace && overrides.entries.is_empty() && common.config.is_none() {
        should_auto_workspace(cwd)
    } else {
        None
    };

    if common.workspace || auto_ws.is_some() {
        let (ws_root, auto_detected_marker) = match (&common.root, auto_ws) {
            (Some(r), _) => (resolve_path(r)?, None),
            (None, Some(ws)) => (ws.root, Some(ws.marker_path)),
            (None, None) => (find_workspace_root(cwd).map_or_else(|| cwd.to_path_buf(), |ws| ws.root), None),
        };
        let ws_root = crate::file_io::canonicalize_utf8(&ws_root).unwrap_or(ws_root);
        let ws_defaults = load_workspace_defaults(&ws_root)?;
        let discovered = discover_projects(&ws_root, ws_defaults.is_some())?;
        return Ok(ExecutionTarget::Workspace {
            workspace_root: ws_root,
            projects: discovered.projects,
            skipped_disabled: discovered.skipped_disabled,
            skipped_non_library: discovered.skipped_non_library,
            auto_detected_marker,
        });
    }

    let workspace_root = resolve_workspace_root(cwd, common.root.as_deref())?;
    let explicit_config = common.config.as_deref().map(|p| if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) });
    Ok(ExecutionTarget::Single { project_root: cwd.to_path_buf(), workspace_root, explicit_config })
}

fn execute_inner<W1: std::io::Write, W2: std::io::Write>(
    cli: Cli,
    stdout: &mut W1,
    stderr: &mut W2,
) -> crate::error::Result<ExitCode> {
    let format = RenderFormat::parse(&cli.common.format)?;
    let render_opts =
        RenderOptions { format, verbose: cli.common.verbose, quiet: cli.common.quiet, limit: cli.common.limit };

    let command = cli.command.unwrap_or(Command::Generate { check: false });

    match command {
        Command::Schema => {
            let schema = json_schema_string()?;
            write_line(stdout, &schema)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Init { yes } => {
            let cwd = resolve_cwd(&cli.common)?;
            init::run_init(&cwd, yes, cli.common.force, stdout, stderr)
        }
        Command::Watch { debounce_ms } => {
            let overrides = build_overrides(&cli.common)?;
            let cwd = resolve_cwd(&cli.common)?;
            run_watch(&cwd, &cli.common, &overrides, debounce_ms, render_opts, stdout)
        }
        Command::Generate { check } => {
            let overrides = build_overrides(&cli.common)?;
            let cwd = resolve_cwd(&cli.common)?;
            run_pipeline(&cwd, &cli.common, &overrides, check, render_opts, stdout)
        }
        Command::Verify => {
            let overrides = build_overrides(&cli.common)?;
            let cwd = resolve_cwd(&cli.common)?;
            run_pipeline(&cwd, &cli.common, &overrides, true, render_opts, stdout)
        }
        Command::Explain { path } => {
            let overrides = build_overrides(&cli.common)?;
            let cwd = resolve_cwd(&cli.common)?;
            run_explain(&cwd, &cli.common, &overrides, path.as_deref(), render_opts, stdout)
        }
    }
}

fn run_explain<W: std::io::Write>(
    cwd: &Utf8Path,
    common: &CommonArgs,
    overrides: &CliOverrides,
    query_path: Option<&Utf8Path>,
    render_opts: RenderOptions,
    stdout: &mut W,
) -> crate::error::Result<ExitCode> {
    let session = Session::new();
    match resolve_execution_target(cwd, common, overrides)? {
        ExecutionTarget::Workspace { workspace_root, projects, skipped_disabled, skipped_non_library, .. } => {
            let ws_defaults = load_workspace_defaults(&workspace_root)?;
            if let Some(query) = query_path {
                let query_abs =
                    if query.is_absolute() { resolve_path(query)? } else { resolve_path(&cwd.join(query))? };
                let owner = projects
                    .iter()
                    .map(|p| crate::file_io::canonicalize_best_effort(p))
                    .filter(|root| query_abs.starts_with(root))
                    .max_by_key(|root| root.components().count());

                let Some(project_root) = owner else {
                    return Err(FirkinError::InvalidConfigValue {
                        key: "explain".to_owned(),
                        value: query.to_string(),
                        expected: "a file inside a discovered workspace project, or omit the file path with --workspace",
                    });
                };
                let plan = session.plan_project(
                    &project_root,
                    ws_defaults.as_ref().map(|(p, d)| (p.as_path(), d)),
                    None,
                    overrides,
                )?;
                let rendered = render_explain(&plan, Some(&query_abs), render_opts);
                write_block(stdout, &rendered)?;
                return Ok(ExitCode::SUCCESS);
            }

            let (plans, mut plan_diags) = session.plan_workspace_isolated(
                &projects,
                ws_defaults.as_ref().map(|(p, d)| (p.as_path(), d)),
                overrides,
            )?;
            if let Some(skipped_diag) = skipped_projects_diagnostic(skipped_disabled, skipped_non_library) {
                plan_diags.push(skipped_diag);
            }
            let rendered = render_explain_workspace(&workspace_root, &plans, &plan_diags, render_opts);
            write_block(stdout, &rendered)?;
            Ok(if has_error_diagnostic(&plan_diags) { ExitCode::from(1) } else { ExitCode::SUCCESS })
        }
        ExecutionTarget::Single { project_root, workspace_root, explicit_config } => {
            let ws_defaults = workspace_root.as_deref().map(load_workspace_defaults).transpose()?.flatten();
            let plan = session.plan_project(
                &project_root,
                ws_defaults.as_ref().map(|(p, d)| (p.as_path(), d)),
                explicit_config.as_deref(),
                overrides,
            )?;
            let rendered = render_explain(&plan, query_path, render_opts);
            write_block(stdout, &rendered)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn run_pipeline<W: std::io::Write>(
    cwd: &Utf8Path,
    common: &CommonArgs,
    overrides: &CliOverrides,
    verify_only: bool,
    render_opts: RenderOptions,
    stdout: &mut W,
) -> crate::error::Result<ExitCode> {
    let session = Session::new();

    match resolve_execution_target(cwd, common, overrides)? {
        ExecutionTarget::Workspace {
            workspace_root,
            projects,
            skipped_disabled,
            skipped_non_library,
            auto_detected_marker,
        } => {
            if let Some(marker) = auto_detected_marker
                && render_opts.format == RenderFormat::Text
                && !render_opts.quiet
            {
                write_line(stdout, &format!("workspace mode (detected {marker})"))?;
            }
            let ws_defaults = load_workspace_defaults(&workspace_root)?;
            let (plans, mut all_project_diags) = session.plan_workspace_isolated(
                &projects,
                ws_defaults.as_ref().map(|(p, d)| (p.as_path(), d)),
                overrides,
            )?;
            if let Some(skipped_diag) = skipped_projects_diagnostic(skipped_disabled, skipped_non_library) {
                all_project_diags.push(skipped_diag);
            }
            let stats = session.stats();

            for plan in &plans {
                all_project_diags.extend(plan.diagnostics.iter().cloned());
            }

            if verify_only {
                let mut all_verify = Vec::new();
                for plan in &plans {
                    match session.verify_project(plan) {
                        Ok(entries) => all_verify.extend(entries),
                        Err(err) => all_project_diags.push(Diagnostic::new(
                            DiagnosticLevel::Error,
                            "workspace.project-error",
                            err.to_string(),
                            Some(plan.project_root.clone()),
                        )),
                    }
                }
                Diagnostic::sort_deterministic(&mut all_project_diags);
                let stale = all_verify.iter().any(|r| !r.in_sync);
                let has_err = has_error_diagnostic(&all_project_diags)
                    || all_verify.iter().any(|r| has_error_diagnostic(&r.diagnostics));
                let rendered = render_verify(&workspace_root, &all_verify, &all_project_diags, &stats, render_opts);
                write_block(stdout, &rendered)?;
                return Ok(if stale || has_err { ExitCode::from(1) } else { ExitCode::SUCCESS });
            }

            let mut all_gen = Vec::new();
            for plan in &plans {
                match session.generate_project(plan, common.force) {
                    Ok(entries) => all_gen.extend(entries),
                    Err(err) => all_project_diags.push(Diagnostic::new(
                        DiagnosticLevel::Error,
                        "workspace.project-error",
                        err.to_string(),
                        Some(plan.project_root.clone()),
                    )),
                }
            }
            Diagnostic::sort_deterministic(&mut all_project_diags);
            let has_err = has_error_diagnostic(&all_project_diags)
                || all_gen.iter().any(|r| has_error_diagnostic(&r.diagnostics));
            let rendered = render_generate(&workspace_root, &all_gen, &all_project_diags, &stats, render_opts);
            write_block(stdout, &rendered)?;
            Ok(if has_err { ExitCode::from(1) } else { ExitCode::SUCCESS })
        }
        ExecutionTarget::Single { project_root, workspace_root, explicit_config } => {
            let ws_defaults = workspace_root.as_deref().map(load_workspace_defaults).transpose()?.flatten();
            let plan = session.plan_project(
                &project_root,
                ws_defaults.as_ref().map(|(p, d)| (p.as_path(), d)),
                explicit_config.as_deref(),
                overrides,
            )?;
            let stats = session.stats();

            if verify_only {
                let results = session.verify_project(&plan)?;
                let stale = results.iter().any(|r| !r.in_sync);
                let has_err = has_error_diagnostic(&plan.diagnostics)
                    || results.iter().any(|r| has_error_diagnostic(&r.diagnostics));
                let rendered = render_verify(&plan.project_root, &results, &plan.diagnostics, &stats, render_opts);
                write_block(stdout, &rendered)?;
                return Ok(if stale || has_err { ExitCode::from(1) } else { ExitCode::SUCCESS });
            }

            let results = session.generate_project(&plan, common.force)?;
            let has_err =
                has_error_diagnostic(&plan.diagnostics) || results.iter().any(|r| has_error_diagnostic(&r.diagnostics));
            let rendered = render_generate(&plan.project_root, &results, &plan.diagnostics, &stats, render_opts);
            write_block(stdout, &rendered)?;
            Ok(if has_err { ExitCode::from(1) } else { ExitCode::SUCCESS })
        }
    }
}

pub(super) fn write_line<W: std::io::Write>(writer: &mut W, line: &str) -> crate::error::Result<()> {
    writeln!(writer, "{line}")
        .map_err(|e| crate::file_io::FileIoError::new(crate::file_io::FileIoOp::Write, "stdout", e).into())
}

fn write_block<W: std::io::Write>(writer: &mut W, text: &str) -> crate::error::Result<()> {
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

fn run_watch<W: std::io::Write>(
    cwd: &Utf8Path,
    common: &CommonArgs,
    overrides: &CliOverrides,
    debounce_ms: u64,
    render_opts: RenderOptions,
    stdout: &mut W,
) -> crate::error::Result<ExitCode> {
    let stop = std::sync::atomic::AtomicBool::new(false);
    let opts = WatchOptions { debounce: std::time::Duration::from_millis(debounce_ms), force: common.force };
    run_watch_with_stop(cwd, common, overrides, opts, render_opts, &stop, stdout)
}

#[allow(clippy::too_many_arguments)]
fn run_watch_with_stop<W: std::io::Write>(
    cwd: &Utf8Path,
    common: &CommonArgs,
    overrides: &CliOverrides,
    opts: WatchOptions,
    render_opts: RenderOptions,
    stop: &std::sync::atomic::AtomicBool,
    stdout: &mut W,
) -> crate::error::Result<ExitCode> {
    let session = Session::new();
    let (base_dir, projects, ws_root, explicit_config, skipped_diag) =
        match resolve_execution_target(cwd, common, overrides)? {
            ExecutionTarget::Workspace { workspace_root, projects, skipped_disabled, skipped_non_library, .. } => (
                workspace_root.clone(),
                projects,
                Some(workspace_root),
                None,
                skipped_projects_diagnostic(skipped_disabled, skipped_non_library),
            ),
            ExecutionTarget::Single { project_root, workspace_root, explicit_config } => {
                (project_root.clone(), vec![project_root], workspace_root, explicit_config, None)
            }
        };

    let base_dir = crate::file_io::canonicalize_best_effort(&base_dir);
    let mut initial_cycle = true;
    watch_projects(
        &session,
        &projects,
        ws_root.as_deref(),
        explicit_config.as_deref(),
        overrides,
        opts,
        stop,
        |results, diags| {
            let mut combined = diags.to_vec();
            if initial_cycle && let Some(skipped) = &skipped_diag {
                combined.push(skipped.clone());
            }
            initial_cycle = false;
            let rendered = render_generate(&base_dir, results, &combined, &session.stats(), render_opts);
            drop(write_block(stdout, &rendered));
            drop(stdout.flush());
        },
    )?;
    Ok(ExitCode::SUCCESS)
}

fn has_error_diagnostic(diags: &[crate::types::Diagnostic]) -> bool {
    diags.iter().any(|d| d.level == DiagnosticLevel::Error)
}

#[cfg(test)]
mod tests;
