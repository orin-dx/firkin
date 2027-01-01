//! Command-line arguments: the `clap` definitions for every command and their shared flag groups.

use camino::Utf8PathBuf;
use clap::{Args, Parser, Subcommand};

use crate::output::{DEFAULT_ROW_CAP, RenderFormat, RenderOptions};
use crate::types::{CyclePolicy, SpecifierExtension, TypeFormat};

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
    pub(super) fn error_format(&self) -> RenderFormat {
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

    /// Skip generating an entry by name while keeping its directory excluded from other barrels (repeatable;
    /// replaces `skip` in firkin.toml).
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
    pub(super) const fn to_render_options(&self) -> RenderOptions {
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
