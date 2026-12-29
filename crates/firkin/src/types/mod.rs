//! Core domain types shared across all firkin pipeline stages.
//!
//! Core result types intentionally do not implement `serde::Serialize`; wire shapes live in the output layer.

use std::collections::BTreeMap;
use std::fmt;

use camino::Utf8PathBuf;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Relative path within an entry source directory, always using `/` separators.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelativePath(String);

impl RelativePath {
    /// Creates a normalized relative path using `/` separators and no leading `./`.
    pub fn new(path: impl Into<String>) -> Self {
        let s = path.into().replace('\\', "/");
        let trimmed = s.strip_prefix("./").unwrap_or(&s);
        Self(trimmed.to_owned())
    }

    /// Returns the inner string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for RelativePath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RelativePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Built-in `exclude` patterns: files under an `internal/` directory and `_`-prefixed files or directories.
pub const DEFAULT_EXCLUDE: &[&str] = &["**/internal/**", "**/_*", "**/_*/**"];

/// Whether an exported symbol is a runtime value or a type-only declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExportKind {
    /// Runtime value (function, const, class, enum, namespace).
    Value,
    /// Type-only declaration (type alias, interface, `export type`).
    Type,
}

impl ExportKind {
    /// Merges two export kinds for declaration merging; a value never downgrades to a type.
    #[must_use]
    pub const fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Value, _) | (_, Self::Value) => Self::Value,
            (Self::Type, Self::Type) => Self::Type,
        }
    }
}

/// The binding an export ultimately refers to: the module that declares it and its local name there.
///
/// Two exports with equal origins are the same binding re-exported, never a naming clash.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExportOrigin {
    /// Canonical path of the declaring module.
    pub module: Utf8PathBuf,
    /// Name of the binding inside that module (`"default"` for a default export).
    pub name: String,
}

/// Single exported symbol discovered in a TypeScript module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportItem {
    /// Exported symbol identifier (or `"default"`).
    pub name: String,
    /// Value or type classification.
    pub kind: ExportKind,
    /// Declaring binding, when it could be resolved to a file.
    pub origin: Option<ExportOrigin>,
}

/// Why an export a member file declares is left out of the barrel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OmitReason {
    /// A member file's `export default`, which a barrel never lifts.
    DefaultExport,
    /// Tagged `@internal` while `strip_internal` is on.
    Internal,
    /// Named in the `omit` setting.
    Configured,
}

impl fmt::Display for OmitReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DefaultExport => f.write_str("export default"),
            Self::Internal => f.write_str("@internal"),
            Self::Configured => f.write_str("omit"),
        }
    }
}

/// Severity of a structured diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticLevel {
    /// Fatal for the entry or project; causes exit code 1.
    Error,
    /// Potential problem that does not stop generation.
    Warn,
    /// Informational or derived-setting provenance note.
    Info,
}

impl fmt::Display for DiagnosticLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Error => f.write_str("error"),
            Self::Warn => f.write_str("warn"),
            Self::Info => f.write_str("info"),
        }
    }
}

/// Structured, deterministically sortable diagnostic emitted by any pipeline stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Severity level.
    pub level: DiagnosticLevel,
    /// Stable dotted lowercase diagnostic code (e.g., `cycle.export-star`).
    pub code: String,
    /// Single-sentence message naming cause and fix.
    pub message: String,
    /// Associated file path, when applicable.
    pub file: Option<Utf8PathBuf>,
    /// Ordered structured context fields for machine consumers.
    pub fields: BTreeMap<String, String>,
}

impl Diagnostic {
    /// Creates a new diagnostic with no extra structured fields.
    pub fn new(
        level: DiagnosticLevel,
        code: impl Into<String>,
        message: impl Into<String>,
        file: Option<Utf8PathBuf>,
    ) -> Self {
        Self { level, code: code.into(), message: message.into(), file, fields: BTreeMap::new() }
    }

    /// Attaches a structured key-value field and returns `self`.
    #[must_use]
    pub fn with_field(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.fields.insert(key.into(), value.into());
        self
    }

    /// Returns `true` when this diagnostic explains a derived setting (`derived.*`).
    pub fn is_derived_info(&self) -> bool {
        self.level == DiagnosticLevel::Info && self.code.starts_with("derived.")
    }

    /// Sorts diagnostics deterministically by file path, then code, then message.
    pub fn sort_deterministic(diagnostics: &mut [Self]) {
        diagnostics.sort_by(|a, b| {
            a.file.cmp(&b.file).then_with(|| a.code.cmp(&b.code)).then_with(|| a.message.cmp(&b.message))
        });
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.file {
            Some(file) => write!(f, "[{}] {}: {}", self.level, file, self.message),
            None => write!(f, "[{}] {}", self.level, self.message),
        }
    }
}

/// Directory scanning depth strategy for an entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DepthMode {
    /// Scan every matching file recursively under the entry source root.
    #[default]
    Recursive,
    /// Scan only files directly inside the entry source root.
    Shallow,
    /// Stop descending at subdirectories containing an `index.tsx`, `index.ts`, `index.mts`, or `index.cts`.
    DirectoryModules,
}

impl DepthMode {
    /// Parses a depth mode string.
    pub fn parse(value: &str) -> Result<Self, crate::error::FirkinError> {
        match value {
            "recursive" => Ok(Self::Recursive),
            "shallow" => Ok(Self::Shallow),
            "directory-modules" => Ok(Self::DirectoryModules),
            _ => Err(crate::error::FirkinError::InvalidConfigValue {
                key: "depth".to_owned(),
                value: value.to_owned(),
                expected: "recursive, shallow, directory-modules",
            }),
        }
    }
}

impl fmt::Display for DepthMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Recursive => f.write_str("recursive"),
            Self::Shallow => f.write_str("shallow"),
            Self::DirectoryModules => f.write_str("directory-modules"),
        }
    }
}

/// Output syntax for type re-exports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum TypeFormat {
    /// Separate `export { ... }` and `export type { ... }` declarations.
    #[default]
    Declaration,
    /// Combined `export { Val, type Typ }` syntax with inline `type` modifiers.
    Modifier,
}

impl TypeFormat {
    /// Parses a type format string.
    pub fn parse(value: &str) -> Result<Self, crate::error::FirkinError> {
        match value {
            "declaration" => Ok(Self::Declaration),
            "modifier" => Ok(Self::Modifier),
            _ => Err(crate::error::FirkinError::InvalidConfigValue {
                key: "type_format".to_owned(),
                value: value.to_owned(),
                expected: "declaration, modifier",
            }),
        }
    }
}

impl fmt::Display for TypeFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Declaration => f.write_str("declaration"),
            Self::Modifier => f.write_str("modifier"),
        }
    }
}

/// Configured specifier extension mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum SpecifierExtension {
    /// Derive extension style from `tsconfig.json` `moduleResolution` and `package.json` `type`.
    #[default]
    Auto,
    /// Emit extensionless relative specifiers (`./button`).
    None,
    /// Emit `.js` output extensions (`./button.js`, `./dir/index.js`).
    Js,
    /// Emit `.ts` / `.tsx` source extensions (`./button.ts`).
    Ts,
}

impl SpecifierExtension {
    /// Parses a specifier extension string.
    pub fn parse(value: &str) -> Result<Self, crate::error::FirkinError> {
        match value {
            "auto" => Ok(Self::Auto),
            "none" => Ok(Self::None),
            "js" => Ok(Self::Js),
            "ts" => Ok(Self::Ts),
            _ => Err(crate::error::FirkinError::InvalidConfigValue {
                key: "specifier_extension".to_owned(),
                value: value.to_owned(),
                expected: "auto, none, js, ts",
            }),
        }
    }
}

impl fmt::Display for SpecifierExtension {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auto => f.write_str("auto"),
            Self::None => f.write_str("none"),
            Self::Js => f.write_str("js"),
            Self::Ts => f.write_str("ts"),
        }
    }
}

/// Concrete specifier extension style resolved after evaluating `Auto`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolvedExtension {
    /// Extensionless (`./button`, `./dir`).
    None,
    /// JavaScript emit extension (`./button.js`, `./dir/index.js`).
    Js,
    /// TypeScript source extension (`./button.ts`, `./button.tsx`).
    Ts,
}

impl fmt::Display for ResolvedExtension {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("none"),
            Self::Js => f.write_str("js"),
            Self::Ts => f.write_str("ts"),
        }
    }
}

/// Severity policy for barrel-induced cycle diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
#[serde(rename_all = "kebab-case")]
pub enum CyclePolicy {
    /// Emit warnings without failing the run.
    #[default]
    Warn,
    /// Emit errors and exit non-zero.
    Error,
    /// Suppress cycle diagnostics.
    Off,
}

impl CyclePolicy {
    /// Parses a cycle policy string.
    pub fn parse(value: &str) -> Result<Self, crate::error::FirkinError> {
        match value {
            "warn" => Ok(Self::Warn),
            "error" => Ok(Self::Error),
            "off" => Ok(Self::Off),
            _ => Err(crate::error::FirkinError::InvalidConfigValue {
                key: "cycles".to_owned(),
                value: value.to_owned(),
                expected: "warn, error, off",
            }),
        }
    }
}

impl fmt::Display for CyclePolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Warn => f.write_str("warn"),
            Self::Error => f.write_str("error"),
            Self::Off => f.write_str("off"),
        }
    }
}

/// Entry discovery mode (`config` or `package-json`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum EntriesMode {
    /// Use explicit `[entries]` in `firkin.toml` or fall back to `src/index.ts`.
    #[default]
    Config,
    /// Reverse-map entries from `package.json` `exports`, `module`, `main`, or `types`.
    PackageJson,
}

impl EntriesMode {
    /// Parses an entries discovery mode string (`config` or `package-json`).
    pub fn parse(value: &str) -> Result<Self, crate::error::FirkinError> {
        Self::parse_for_key("entries", value)
    }

    /// Parses an entries discovery mode string, reporting `key` in any error.
    pub fn parse_for_key(key: &str, value: &str) -> Result<Self, crate::error::FirkinError> {
        match value {
            "config" => Ok(Self::Config),
            "package-json" => Ok(Self::PackageJson),
            _ => Err(crate::error::FirkinError::InvalidConfigValue {
                key: key.to_owned(),
                value: value.to_owned(),
                expected: "config, package-json",
            }),
        }
    }
}

impl fmt::Display for EntriesMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config => f.write_str("config"),
            Self::PackageJson => f.write_str("package-json"),
        }
    }
}

/// Origin of in-memory configuration overrides for provenance reporting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum OverrideSource {
    /// Supplied via command-line flags.
    #[default]
    Cli,
    /// Supplied programmatically (for example through NAPI or a bundler plugin).
    Programmatic,
}

impl OverrideSource {
    /// Converts this override origin into a [`ValueSource`].
    #[must_use]
    pub const fn value_source(self) -> ValueSource {
        match self {
            Self::Cli => ValueSource::CliFlag,
            Self::Programmatic => ValueSource::ProgrammaticOverride,
        }
    }
}

/// Where a resolved configuration value came from, for `explain` provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueSource {
    /// Provided on the command line.
    CliFlag,
    /// Provided via programmatic options (NAPI or bundler plugin).
    ProgrammaticOverride,
    /// Set in the project's `firkin.toml`.
    ProjectConfig(Utf8PathBuf),
    /// Inherited from the workspace root `firkin.toml` `[defaults]`.
    WorkspaceDefaults(Utf8PathBuf),
    /// Derived from `tsconfig.json` (and optionally `package.json`).
    Tsconfig(String),
    /// Derived from `package.json` `exports`/`main`/`module`/`types`.
    PackageJson(Utf8PathBuf),
    /// Built-in default.
    Default,
}

impl fmt::Display for ValueSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CliFlag => f.write_str("CLI flag"),
            Self::ProgrammaticOverride => f.write_str("programmatic option"),
            Self::ProjectConfig(path) => write!(f, "{path}"),
            Self::WorkspaceDefaults(path) => write!(f, "workspace defaults ({path})"),
            Self::Tsconfig(detail) => write!(f, "tsconfig ({detail})"),
            Self::PackageJson(path) => write!(f, "package.json ({path})"),
            Self::Default => f.write_str("default"),
        }
    }
}

/// A resolved setting paired with its provenance source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenanced<T> {
    /// Effective value.
    pub value: T,
    /// Where the value originated.
    pub source: ValueSource,
}

impl<T> Provenanced<T> {
    /// Creates a new provenanced value.
    pub const fn new(value: T, source: ValueSource) -> Self {
        Self { value, source }
    }
}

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
    /// Exported symbols sorted deterministically.
    pub exports: Vec<ExportItem>,
    /// Exports this file declares but left out because they are tagged `@internal`.
    pub internal_omitted: usize,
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
    /// Counts of exports left out of the barrel keyed by reason.
    pub omitted_exports: BTreeMap<OmitReason, usize>,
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
    /// Resolved `tsconfig.json` path, if any.
    pub tsconfig_path: Option<Utf8PathBuf>,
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
    /// Exclude glob patterns (project-relative); the built-in default is [`DEFAULT_EXCLUDE`].
    pub exclude: Provenanced<Vec<String>>,
    /// Export names left out of every barrel in the project.
    pub omit: Provenanced<Vec<String>>,
    /// Resolved entries (including skipped entries for peer boundaries).
    pub entries: Provenanced<Vec<ResolvedEntry>>,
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
    /// Parse cache hits across the run.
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

#[cfg(test)]
mod tests;
