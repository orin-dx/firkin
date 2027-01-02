//! Plans and results: file decisions, entries, per-project plans, generate and verify results, and run stats.

use super::diagnostic::Diagnostic;
use super::options::{CyclePolicy, DepthMode, Provenanced, ResolvedExtension, TypeFormat};
use super::{ExportItem, OmitReason, RelativePath};
use std::collections::BTreeMap;
use std::fmt;

use camino::Utf8PathBuf;

/// Reason a candidate file was excluded during scanning.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExcludeReason {
    /// Matches default test/story/spec/declaration floor.
    DefaultFloor,
    /// Inside a built-in denied directory (`node_modules`, `dist`, etc.).
    DenyDir,
    /// Excluded by tsconfig `include`/`exclude`/`files`/`outDir`.
    Tsconfig,
    /// Excluded by user `exclude` glob pattern.
    UserExclude,
    /// Excluded by the built-in `exclude` default: under an `internal/` directory or `_`-prefixed.
    ConventionInternal,
    /// Excluded by entry-level `exclude_dirs`.
    EntryExcludeDir,
    /// Excluded because it belongs to a peer entry's subtree or output file.
    PeerBoundary,
    /// Is the entry's own barrel output file.
    SelfOutput,
    /// Inside a nested project directory (has its own `package.json` and `tsconfig.json`).
    NestedProject,
    /// Stopped by entry depth configuration (`shallow` or `directory-modules`).
    DepthBoundary,
    /// Non-TypeScript file extension.
    UnsupportedExtension,
}

impl fmt::Display for ExcludeReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DefaultFloor => f.write_str("default floor (test/story/spec/.d.ts)"),
            Self::DenyDir => f.write_str("denied directory"),
            Self::Tsconfig => f.write_str("tsconfig include/exclude"),
            Self::UserExclude => f.write_str("firkin.toml exclude"),
            Self::ConventionInternal => f.write_str("internal/ or _-prefixed path"),
            Self::EntryExcludeDir => f.write_str("entry exclude_dirs"),
            Self::PeerBoundary => f.write_str("peer entry boundary"),
            Self::SelfOutput => f.write_str("entry output file"),
            Self::NestedProject => f.write_str("nested project"),
            Self::DepthBoundary => f.write_str("entry depth boundary"),
            Self::UnsupportedExtension => f.write_str("unsupported extension"),
        }
    }
}

/// Per-file inclusion or exclusion record for `explain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDecision {
    /// Path relative to the project root.
    pub path: Utf8PathBuf,
    /// Entry that owns this file if included.
    pub entry: Option<String>,
    /// Exclusion reason if excluded.
    pub excluded_by: Option<ExcludeReason>,
    /// Extra detail (such as the matching pattern or peer entry name).
    pub detail: Option<String>,
}

/// Resolved configuration for a single barrel entry, including computed peer boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEntry {
    /// Entry name (`index`, `server`, `icons/brands`).
    pub name: String,
    /// Absolute output path of the barrel file.
    pub output_path: Utf8PathBuf,
    /// Absolute directory scanned for this entry (parent of `output_path`).
    pub source_dir: Utf8PathBuf,
    /// Depth scanning mode.
    pub depth: DepthMode,
    /// User-configured directory-name exclusions (component match at any depth).
    pub exclude_dirs: Vec<String>,
    /// Path-rooted subtree exclusions computed from nested peer entries (relative to `source_dir`).
    pub peer_excluded_subtrees: Vec<RelativePath>,
    /// Exact output file paths of sibling peer entries sharing `source_dir`.
    pub peer_output_paths: Vec<Utf8PathBuf>,
    /// Whether this entry is skipped (owned by another tool; still projects peer boundaries).
    pub skipped: bool,
}

/// Result of analyzing one TypeScript source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileExports {
    /// Relative path inside the entry source directory.
    pub rel_path: RelativePath,
    /// Absolute file path on disk.
    pub abs_path: Utf8PathBuf,
    /// Canonical path an [`ExportOrigin`](crate::types::ExportOrigin) names this file by.
    pub module: Utf8PathBuf,
    /// Exported symbols sorted deterministically.
    pub exports: Vec<ExportItem>,
    /// Exports this file declares but left out because they are tagged `@internal`.
    pub internal_omitted: usize,
    /// `export *` declarations of this file that name the entry's own barrel, which are never followed, and exports
    /// that reach back to the own barrel through a peer barrel with no member binding the name another way.
    pub own_barrel_skipped: usize,
    /// Exports whose only route is an `export *` cycle cut with no member binding the name another way, so the name
    /// is bound nowhere.
    pub star_cycle_skipped: usize,
}

/// How sure the analyzer is that a module runs code with an effect when it loads, which a bundler told
/// `"sideEffects": false` may drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LoadEffect {
    /// A binding initializer, default export, `extends` clause or static field calls code the syntax cannot see into,
    /// or the file could not be read or parsed.
    Possible,
    /// A statement runs code by design: a bare `import "./x"`, an expression statement, control flow, a decorator, a
    /// static block or a `using` declaration.
    Certain,
}

/// Planned barrel generation output for a single entry (pure computation, no disk writes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryPlan {
    /// Logical entry name.
    pub name: String,
    /// Absolute barrel output file path.
    pub output_path: Utf8PathBuf,
    /// Generated barrel content.
    pub content: String,
    /// Number of exported symbols in the generated barrel.
    pub export_count: usize,
    /// Sorted unique export names the barrel emits, which `verify` compares against the file on disk.
    pub export_names: Vec<String>,
    /// Counts of exports left out of the barrel keyed by reason.
    pub omitted_exports: BTreeMap<OmitReason, usize>,
    /// Absolute paths this plan read, sorted: every source file analyzed or reached through an export edge, each peer
    /// barrel taken from its plan together with that plan's inputs, the directories scanned, the project's
    /// `firkin.toml`, `package.json`, tsconfig and `extends` chain, and each path a relative re-export named without
    /// finding a file, with its directory. Editing, adding or removing any other file in a directory not listed here
    /// leaves the plan unchanged, except a newly nearer tsconfig or a file a bare or `paths` specifier now resolves to.
    pub inputs: Vec<Utf8PathBuf>,
    /// Absolute paths among `inputs` whose module may run code at load time, with how sure that is. Member files the
    /// barrel never loads at run time, because it re-exports nothing or only erased types from them, are left out.
    pub side_effect_modules: BTreeMap<Utf8PathBuf, LoadEffect>,
    /// Relative paths of files included in this entry.
    pub matched_files: Vec<Utf8PathBuf>,
    /// Counts of excluded files keyed by exclusion reason.
    pub excluded_counts: BTreeMap<ExcludeReason, usize>,
    /// Per-file decisions for `explain`.
    pub file_decisions: Vec<FileDecision>,
    /// Diagnostics produced for this entry.
    pub diagnostics: Vec<Diagnostic>,
}

/// Effective resolved settings for a project with provenance for every setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSettings {
    /// Project root directory (absolute).
    pub project_root: Utf8PathBuf,
    /// Resolved `tsconfig.json` path, if any, and the layer that chose it (`Default` for the nearest one).
    pub tsconfig_path: Provenanced<Option<Utf8PathBuf>>,
    /// Transitive `extends` paths resolved from tsconfig.
    pub tsconfig_extends: Vec<Utf8PathBuf>,
    /// Output type syntax.
    pub type_format: Provenanced<TypeFormat>,
    /// Whether `@internal` exports are stripped.
    pub strip_internal: Provenanced<bool>,
    /// Resolved specifier extension behavior.
    pub specifier_extension: Provenanced<ResolvedExtension>,
    /// Cycle reporting policy.
    pub cycles: Provenanced<CyclePolicy>,
    /// Whether generated files include the header comment.
    pub header: Provenanced<bool>,
    /// Exclude glob patterns (project-relative); the built-in default is [`DEFAULT_EXCLUDE`](super::DEFAULT_EXCLUDE).
    pub exclude: Provenanced<Vec<String>>,
    /// Export names left out of every barrel in the project.
    pub omit: Provenanced<Vec<String>>,
    /// Resolved entries (including skipped entries for peer boundaries).
    pub entries: Provenanced<Vec<ResolvedEntry>>,
    /// Whether the project generates barrels; `false` skips it with a `project.disabled` diagnostic.
    pub enabled: Provenanced<bool>,
}

/// Complete dry plan for one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPlan {
    /// Project root directory.
    pub project_root: Utf8PathBuf,
    /// Resolved settings and provenance.
    pub settings: ProjectSettings,
    /// Per-entry plans (non-skipped entries, sorted by name).
    pub entries: Vec<EntryPlan>,
    /// Project-level diagnostics.
    pub diagnostics: Vec<Diagnostic>,
}

/// Outcome of writing one barrel entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryGenerateResult {
    /// Logical entry name.
    pub name: String,
    /// Barrel output path.
    pub file: Utf8PathBuf,
    /// Generated barrel content.
    pub content: String,
    /// Whether the file on disk changed.
    pub changed: bool,
    /// Number of exported symbols.
    pub export_count: usize,
    /// Counts of exports left out of the barrel keyed by reason.
    pub omitted_exports: BTreeMap<OmitReason, usize>,
    /// Excluded file counts by reason.
    pub excluded_counts: BTreeMap<ExcludeReason, usize>,
    /// Diagnostics emitted for this entry.
    pub diagnostics: Vec<Diagnostic>,
}

/// Outcome of verifying one barrel entry against disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryVerifyResult {
    /// Logical entry name.
    pub name: String,
    /// Barrel output path.
    pub file: Utf8PathBuf,
    /// Whether the file on disk matches expected output.
    pub in_sync: bool,
    /// Human-readable unified diff summary when stale.
    pub diff: String,
    /// Export names expected by firkin but missing on disk.
    pub missing_exports: Vec<String>,
    /// Export names present on disk but not expected by firkin.
    pub extra_exports: Vec<String>,
    /// Diagnostics emitted during scan/analyze/generate/verify.
    pub diagnostics: Vec<Diagnostic>,
}

/// Telemetry counters recorded per session run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunStats {
    /// Total candidate files examined.
    pub files_scanned: usize,
    /// Total files freshly parsed with OXC.
    pub files_parsed: usize,
    /// Files whose cached facts the run used without parsing them again.
    pub cache_hits: usize,
    /// Distinct tsconfig resolvers created.
    pub resolvers_created: usize,
}

impl RunStats {
    /// Computes the per-run delta between an earlier `baseline` snapshot and `self`.
    #[must_use]
    pub const fn delta_since(&self, baseline: &Self) -> Self {
        Self {
            files_scanned: self.files_scanned.saturating_sub(baseline.files_scanned),
            files_parsed: self.files_parsed.saturating_sub(baseline.files_parsed),
            cache_hits: self.cache_hits.saturating_sub(baseline.cache_hits),
            resolvers_created: self.resolvers_created.saturating_sub(baseline.resolvers_created),
        }
    }
}
