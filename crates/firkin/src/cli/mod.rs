//! Command-line interface for `firkin` (`generate`, `verify`, `explain`, `init`, `schema`).

mod init;

use std::collections::BTreeMap;
use std::process::ExitCode;

use camino::{Utf8Path, Utf8PathBuf};
use clap::{Args, Parser, Subcommand};

use crate::config::{CliOverrides, DefaultsToml, json_schema_string, load_firkin_toml};
use crate::error::FirkinError;
use crate::file_io::into_utf8_path;
use crate::output::{DEFAULT_ROW_CAP, RenderFormat, RenderOptions, render_explain, render_generate, render_verify};
use crate::session::Session;
use crate::types::{CyclePolicy, DiagnosticLevel, SpecifierExtension, TypeFormat};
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
        skip: common.skip.clone(),
    })
}

fn resolve_cwd(common: &CommonArgs) -> crate::error::Result<Utf8PathBuf> {
    if let Some(dir) = &common.cwd {
        Ok(dir.clone())
    } else {
        let cur = std::env::current_dir()
            .map_err(|e| crate::file_io::FileIoError::new(crate::file_io::FileIoOp::Read, ".", e))?;
        into_utf8_path(cur)
    }
}

fn load_workspace_defaults(workspace_root: &Utf8Path) -> crate::error::Result<Option<(Utf8PathBuf, DefaultsToml)>> {
    let path = workspace_root.join("firkin.toml");
    let Some(toml) = load_firkin_toml(&path)? else {
        return Ok(None);
    };
    let ws_entries = toml.workspace.and_then(|ws| ws.entries);
    match (toml.defaults, ws_entries) {
        (Some(mut defaults), Some(entries)) => {
            if defaults.entries.is_none() {
                defaults.entries = Some(entries);
            }
            Ok(Some((path, defaults)))
        }
        (Some(defaults), None) => Ok(Some((path, defaults))),
        (None, Some(entries)) => Ok(Some((path, DefaultsToml { entries: Some(entries), ..DefaultsToml::default() }))),
        (None, None) => Ok(None),
    }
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
            init::run_init(&cwd, yes, stdout, stderr)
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
            let session = Session::new();
            let ws_defaults =
                find_workspace_root(&cwd).map(|ws| load_workspace_defaults(&ws.root)).transpose()?.flatten();
            let plan = session.plan_project(
                &cwd,
                ws_defaults.as_ref().map(|(p, d)| (p.as_path(), d)),
                cli.common.config.as_deref(),
                &overrides,
            )?;
            let rendered = render_explain(&plan, path.as_deref(), render_opts);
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

    let auto_ws = if !common.workspace && overrides.entries.is_empty() && common.config.is_none() {
        should_auto_workspace(cwd)
    } else {
        None
    };

    let use_workspace = common.workspace || auto_ws.is_some();

    if use_workspace {
        let ws_root = match (&common.root, auto_ws) {
            (Some(r), _) => r.clone(),
            (None, Some(ws)) => {
                if render_opts.format == RenderFormat::Text && !render_opts.quiet {
                    write_line(stdout, &format!("workspace mode (detected {})", ws.marker_path))?;
                }
                ws.root
            }
            (None, None) => find_workspace_root(cwd).map_or_else(|| cwd.to_path_buf(), |ws| ws.root),
        };
        let ws_root = crate::file_io::canonicalize_utf8(&ws_root).unwrap_or(ws_root);
        let ws_defaults = load_workspace_defaults(&ws_root)?;
        let discovered = discover_projects(&ws_root, ws_defaults.is_some())?;
        let plans = session.plan_workspace(
            &discovered.projects,
            ws_defaults.as_ref().map(|(p, d)| (p.as_path(), d)),
            overrides,
        )?;
        let stats = session.stats();

        let mut all_project_diags = Vec::new();
        for plan in &plans {
            all_project_diags.extend(plan.diagnostics.iter().cloned());
        }

        if verify_only {
            let mut all_verify = Vec::new();
            for plan in &plans {
                all_verify.extend(session.verify_project(plan)?);
            }
            let stale = all_verify.iter().any(|r| !r.in_sync);
            let has_err = has_error_diagnostic(&all_project_diags)
                || all_verify.iter().any(|r| has_error_diagnostic(&r.diagnostics));
            let rendered = render_verify(&ws_root, &all_verify, &all_project_diags, &stats, render_opts);
            write_block(stdout, &rendered)?;
            return Ok(if stale || has_err { ExitCode::from(1) } else { ExitCode::SUCCESS });
        }

        let mut all_gen = Vec::new();
        for plan in &plans {
            all_gen.extend(session.generate_project(plan, common.force)?);
        }
        let has_err =
            has_error_diagnostic(&all_project_diags) || all_gen.iter().any(|r| has_error_diagnostic(&r.diagnostics));
        let rendered = render_generate(&ws_root, &all_gen, &all_project_diags, &stats, render_opts);
        write_block(stdout, &rendered)?;
        return Ok(if has_err { ExitCode::from(1) } else { ExitCode::SUCCESS });
    }

    let ws_defaults = find_workspace_root(cwd).map(|ws| load_workspace_defaults(&ws.root)).transpose()?.flatten();
    let plan = session.plan_project(
        cwd,
        ws_defaults.as_ref().map(|(p, d)| (p.as_path(), d)),
        common.config.as_deref(),
        overrides,
    )?;
    let stats = session.stats();

    if verify_only {
        let results = session.verify_project(&plan)?;
        let stale = results.iter().any(|r| !r.in_sync);
        let has_err =
            has_error_diagnostic(&plan.diagnostics) || results.iter().any(|r| has_error_diagnostic(&r.diagnostics));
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
    let auto_ws = if !common.workspace && overrides.entries.is_empty() && common.config.is_none() {
        should_auto_workspace(cwd)
    } else {
        None
    };
    let use_workspace = common.workspace || auto_ws.is_some();

    let (base_dir, projects, ws_defaults) = if use_workspace {
        let ws_root = match (&common.root, auto_ws) {
            (Some(r), _) => r.clone(),
            (None, Some(ws)) => ws.root,
            (None, None) => find_workspace_root(cwd).map_or_else(|| cwd.to_path_buf(), |ws| ws.root),
        };
        let defaults = load_workspace_defaults(&ws_root)?;
        let discovered = discover_projects(&ws_root, defaults.is_some())?;
        (ws_root, discovered.projects, defaults)
    } else {
        let defaults = find_workspace_root(cwd).map(|ws| load_workspace_defaults(&ws.root)).transpose()?.flatten();
        (cwd.to_path_buf(), vec![cwd.to_path_buf()], defaults)
    };

    let base_dir = crate::file_io::canonicalize_utf8(&base_dir).unwrap_or(base_dir);
    watch_projects(
        &session,
        &projects,
        ws_defaults.as_ref().map(|(p, d)| (p.as_path(), d)),
        common.config.as_deref(),
        overrides,
        opts,
        stop,
        |results, diags| {
            let rendered = render_generate(&base_dir, results, diags, &session.stats(), render_opts);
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
