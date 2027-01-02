//! JavaScript-facing NAPI surface: option and result objects, and the exported functions, each run under panic containment.

use std::collections::{BTreeMap, HashMap};

use napi::bindgen_prelude::AsyncTask;
use napi::{Env, Task};
use napi_derive::napi;

use crate::{SESSION, contain_panic, explain_with_session, generate_with_session, verify_with_session};

#[cfg(feature = "panic-trigger")]
pub(crate) mod panic_trigger;

/// Per-entry scanning overrides accepted in [`NapiOptions::entry`].
#[napi(object)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NapiEntryOverride {
    /// Directory scanning depth mode (`recursive`, `shallow`, or `directory-modules`).
    pub depth: Option<String>,
    /// Directory names excluded by component match at any depth.
    pub exclude_dirs: Option<Vec<String>>,
}

/// Workspace entry discovery options accepted in [`NapiOptions::workspace`].
#[napi(object)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NapiWorkspaceOptions {
    /// Entry discovery source (`config` or `package-json`).
    pub entries: Option<String>,
}

/// Flat options object accepted by [`generate`], [`verify`], and [`explain`].
#[napi(object)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NapiOptions {
    /// Project directory (defaults to the current working directory).
    pub cwd: Option<String>,
    /// Explicit path to a `firkin.toml` configuration file.
    pub config: Option<String>,
    /// Explicit path to a `tsconfig.json` file.
    pub tsconfig: Option<String>,
    /// Output syntax for type re-exports (`declaration` or `modifier`).
    pub type_format: Option<String>,
    /// Whether `@internal` exports are left out of barrels (default `true`).
    pub strip_internal: Option<bool>,
    /// Specifier extension mode (`auto`, `none`, `js`, or `ts`).
    pub specifier_extension: Option<String>,
    /// Severity policy for barrel-induced cycles (`warn`, `error`, or `off`).
    pub cycles: Option<String>,
    /// Whether generated barrels include the leading header comment.
    pub header: Option<bool>,
    /// Overwrite existing target files even if they contain non-barrel code.
    pub force: Option<bool>,
    /// Whether this project is enabled (`false` skips generation and verification).
    pub enabled: Option<bool>,
    /// Include auto-detected setting diagnostics (`derived.*`) in returned diagnostics.
    pub verbose: Option<bool>,
    /// Project-relative glob patterns excluded from scanning; replaces the `internal/` and `_` default.
    pub exclude: Option<Vec<String>>,
    /// Export names left out of every barrel.
    pub omit: Option<Vec<String>>,
    /// Entry names skipped during generation while preserving peer boundaries; replaces `skip` in `firkin.toml`.
    pub skip: Option<Vec<String>>,
    /// Mapping of logical entry names to project-relative barrel output paths.
    pub entries: Option<HashMap<String, String>>,
    /// Low-precedence fallback entries (for example from a bundler plugin) used only when neither
    /// `entries`, `firkin.toml` `[entries]`, nor `package.json` exports declare entries.
    pub default_entries: Option<HashMap<String, String>>,
    /// Per-entry scanning overrides keyed by entry name.
    pub entry: Option<HashMap<String, NapiEntryOverride>>,
    /// Workspace entry discovery options.
    pub workspace: Option<NapiWorkspaceOptions>,
}

/// Structured diagnostic returned to JavaScript callers.
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NapiDiagnostic {
    /// Severity level (`error`, `warn`, or `info`).
    pub level: String,
    /// Stable dotted lowercase diagnostic code.
    pub code: String,
    /// Single-sentence diagnostic message.
    pub message: String,
    /// Project-relative file path associated with the diagnostic, if any.
    pub file: Option<String>,
    /// Deterministic structured context fields, omitted when empty.
    pub fields: Option<BTreeMap<String, String>>,
}

/// Per-run telemetry counters returned with [`NapiGenerateResult`] and [`NapiVerifyResult`].
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NapiRunStats {
    /// Candidate files examined during this call.
    pub files_scanned: u32,
    /// Files freshly parsed with OXC during this call.
    pub files_parsed: u32,
    /// Files whose cached facts this call used without parsing them again.
    pub cache_hits: u32,
    /// Distinct `tsconfig.json` resolvers created during this call.
    pub resolvers_created: u32,
}

/// One name a barrel re-exports and the member file it re-exports it from.
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NapiBarrelExport {
    /// Exported name; importing it from `file` gives the same binding as importing it from the barrel.
    pub name: String,
    /// `"value"` for a runtime export, `"type"` for a type-only one.
    pub kind: String,
    /// Canonical absolute path of the member file the barrel re-exports `name` from.
    pub file: String,
}

/// Per-entry outcome returned inside [`NapiGenerateResult`].
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NapiGenerateEntryResult {
    /// Logical entry name.
    pub name: String,
    /// Project-relative barrel output path.
    pub file: String,
    /// Whether the barrel file on disk changed.
    pub changed: bool,
    /// Number of exported symbols emitted in the barrel.
    pub export_count: u32,
    /// Each name the barrel emits with the member file it re-exports it from, sorted by name bytes.
    pub exports: Vec<NapiBarrelExport>,
    /// Diagnostics emitted for this entry.
    pub diagnostics: Vec<NapiDiagnostic>,
}

/// Aggregated result returned by [`generate`].
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NapiGenerateResult {
    /// Absolute directory the entry `file` paths are relative to: the project root, or the workspace root when the
    /// call ran every member of a workspace.
    pub root: String,
    /// Absolute paths the plans read, sorted and unique: sources, scanned directories, config files (including ones
    /// probed but absent) and peer barrels. A change to any other existing file leaves the result unchanged.
    pub inputs: Vec<String>,
    /// Canonical roots of workspace members that failed to plan, sorted; a change under one may let it plan. Empty
    /// for a single project.
    pub unplanned_roots: Vec<String>,
    /// Directories holding workspace members, sorted; a package created or removed in one changes the member list.
    /// Empty for a single project.
    pub member_parent_dirs: Vec<String>,
    /// The workspace root's marker files, existing or not; a change to one may change the member list. Empty for a
    /// single project.
    pub workspace_markers: Vec<String>,
    /// Per-entry generation outcomes.
    pub entries: Vec<NapiGenerateEntryResult>,
    /// Number of barrels written to disk.
    pub written: u32,
    /// Number of barrels already up to date.
    pub unchanged: u32,
    /// Counts of excluded files keyed by exclusion reason.
    pub skipped_files: BTreeMap<String, u32>,
    /// Counts of exports left out of barrels keyed by reason.
    pub omitted_exports: BTreeMap<String, u32>,
    /// All deterministically sorted project and entry diagnostics.
    pub diagnostics: Vec<NapiDiagnostic>,
    /// Per-run telemetry counters.
    pub stats: NapiRunStats,
}

/// Per-entry outcome returned inside [`NapiVerifyResult`].
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NapiVerifyEntryResult {
    /// Logical entry name.
    pub name: String,
    /// Project-relative barrel output path.
    pub file: String,
    /// Whether the barrel on disk matches expected output.
    pub in_sync: bool,
    /// Human-readable unified diff when stale, or empty when in sync.
    pub diff: String,
    /// Export names expected by firkin but missing on disk.
    pub missing_exports: Vec<String>,
    /// Export names present on disk but not expected by firkin.
    pub extra_exports: Vec<String>,
    /// Diagnostics emitted for this entry.
    pub diagnostics: Vec<NapiDiagnostic>,
}

/// Aggregated result returned by [`verify`].
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NapiVerifyResult {
    /// Whether every entry is in sync with disk.
    pub in_sync: bool,
    /// Per-entry verification outcomes.
    pub entries: Vec<NapiVerifyEntryResult>,
    /// Number of stale entries.
    pub stale: u32,
    /// All deterministically sorted project and entry diagnostics.
    pub diagnostics: Vec<NapiDiagnostic>,
    /// Per-run telemetry counters.
    pub stats: NapiRunStats,
}

/// Effective setting with its provenance source, returned in [`NapiExplainResult`].
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NapiExplainSetting {
    /// Setting name.
    pub setting: String,
    /// Resolved effective value.
    pub value: String,
    /// Provenance source describing where the value originated.
    pub source: String,
}

/// Resolved barrel entry summary returned in [`NapiExplainResult`].
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NapiExplainEntry {
    /// Logical entry name.
    pub name: String,
    /// Project-relative barrel output path.
    pub output: String,
    /// Effective scanning depth mode.
    pub depth: String,
    /// Whether the entry is skipped during generation.
    pub skipped: bool,
}

/// Single-file inclusion or exclusion explanation returned in [`NapiExplainResult`].
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NapiFileExplain {
    /// Queried path relative to the project root.
    pub path: String,
    /// Whether the file is included in a barrel.
    pub included: bool,
    /// Owning entry name when included.
    pub entry: Option<String>,
    /// Project-relative barrel path when included.
    pub barrel: Option<String>,
    /// Exclusion reason when excluded.
    pub excluded_by: Option<String>,
    /// Additional exclusion detail such as the matching glob or peer entry name.
    pub detail: Option<String>,
    /// Diagnostics associated with this file, omitted when empty.
    pub diagnostics: Option<Vec<NapiDiagnostic>>,
}

/// Structured explanation returned by [`explain`].
#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NapiExplainResult {
    /// Canonical project root directory.
    pub project_root: String,
    /// Project-relative `tsconfig.json` path, if resolved.
    pub tsconfig: Option<String>,
    /// Transitive `extends` paths resolved from `tsconfig.json`.
    pub tsconfig_extends: Vec<String>,
    /// Effective settings paired with their provenance sources.
    pub settings: Vec<NapiExplainSetting>,
    /// Resolved barrel entries including skipped entries.
    pub entries: Vec<NapiExplainEntry>,
    /// Total matched TypeScript files across active entries.
    pub matched_files: u32,
    /// Excluded file counts keyed by exclusion reason.
    pub excluded_files: BTreeMap<String, u32>,
    /// Counts of exports left out of barrels keyed by reason.
    pub omitted_exports: BTreeMap<String, u32>,
    /// Per-file inclusion or exclusion detail when `filePath` was supplied.
    pub file_query: Option<NapiFileExplain>,
}

/// Generates barrel files for the target project and writes changed barrels atomically.
///
/// # Examples
/// ```
/// # use std::fs;
/// # use firkin_napi::{NapiOptions, generate};
/// # let dir = tempfile::tempdir()?;
/// # fs::create_dir_all(dir.path().join("src"))?;
/// # fs::write(dir.path().join("src/widget.ts"), "export const Widget = 1;\n")?;
/// let result = generate(Some(NapiOptions {
///     cwd: Some(dir.path().to_string_lossy().into_owned()),
///     ..NapiOptions::default()
/// }))?;
/// assert_eq!(result.written, 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[allow(clippy::needless_pass_by_value)]
#[napi(catch_unwind)]
pub fn generate(options: Option<NapiOptions>) -> napi::Result<NapiGenerateResult> {
    contain_panic(|| generate_with_session(&SESSION, options.as_ref()))
}

/// What a [`GenerateTask`] runs on the pool thread.
pub(crate) type GenerateRunner = fn(Option<&NapiOptions>) -> napi::Result<NapiGenerateResult>;

fn generate_shared(options: Option<&NapiOptions>) -> napi::Result<NapiGenerateResult> {
    generate_with_session(&SESSION, options)
}

/// [`generate`] as a libuv pool task, so a dev server's event loop keeps running while barrels are planned.
pub struct GenerateTask {
    options: Option<NapiOptions>,
    run: GenerateRunner,
}

impl GenerateTask {
    pub(crate) fn new(options: Option<NapiOptions>, run: GenerateRunner) -> Self {
        Self { options, run }
    }
}

#[napi]
impl Task for GenerateTask {
    type Output = NapiGenerateResult;
    type JsValue = NapiGenerateResult;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        let run = self.run;
        let options = self.options.as_ref();
        contain_panic(|| run(options))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(output)
    }
}

/// Generates barrel files like [`generate`], on the libuv thread pool, and returns a `Promise` of the same result.
/// A panic while generating rejects the promise instead of aborting the process.
#[allow(clippy::needless_pass_by_value)]
#[napi(catch_unwind, ts_return_type = "Promise<NapiGenerateResult>")]
pub fn generate_async(options: Option<NapiOptions>) -> AsyncTask<GenerateTask> {
    AsyncTask::new(GenerateTask::new(options, generate_shared))
}

/// Verifies barrel files on disk against expected generated output without writing.
///
/// # Examples
/// ```
/// # use std::fs;
/// # use firkin_napi::{NapiOptions, generate, verify};
/// # let dir = tempfile::tempdir()?;
/// # fs::create_dir_all(dir.path().join("src"))?;
/// # fs::write(dir.path().join("src/widget.ts"), "export const Widget = 1;\n")?;
/// let opts = NapiOptions {
///     cwd: Some(dir.path().to_string_lossy().into_owned()),
///     ..NapiOptions::default()
/// };
/// generate(Some(opts.clone()))?;
/// let check = verify(Some(opts))?;
/// assert!(check.in_sync);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[allow(clippy::needless_pass_by_value)]
#[napi(catch_unwind)]
pub fn verify(options: Option<NapiOptions>) -> napi::Result<NapiVerifyResult> {
    contain_panic(|| verify_with_session(&SESSION, options.as_ref()))
}

/// Explains resolved configuration provenance, entry territories, and optional single-file decisions.
///
/// # Examples
/// ```
/// # use std::fs;
/// # use firkin_napi::{NapiOptions, explain};
/// # let dir = tempfile::tempdir()?;
/// # fs::create_dir_all(dir.path().join("src"))?;
/// # fs::write(dir.path().join("src/widget.ts"), "export const Widget = 1;\n")?;
/// let report = explain(
///     Some(NapiOptions {
///         cwd: Some(dir.path().to_string_lossy().into_owned()),
///         ..NapiOptions::default()
///     }),
///     Some("src/widget.ts".to_owned()),
/// )?;
/// assert_eq!(report.matched_files, 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[allow(clippy::needless_pass_by_value)]
#[napi(catch_unwind)]
pub fn explain(options: Option<NapiOptions>, file_path: Option<String>) -> napi::Result<NapiExplainResult> {
    contain_panic(|| explain_with_session(&SESSION, options.as_ref(), file_path.as_deref()))
}

/// Clears the shared process-lifetime parse cache and cached `tsconfig.json` resolvers.
///
/// # Examples
/// ```
/// firkin_napi::clear_cache()?;
/// # Ok::<(), napi::Error>(())
/// ```
#[napi(catch_unwind)]
pub fn clear_cache() -> napi::Result<()> {
    contain_panic(|| {
        SESSION.clear_cache();
        Ok(())
    })
}
