//! Panic-contained NAPI-RS v3 bindings for `firkin`.
//!
//! All JavaScript entry points convert [`NapiOptions`] directly into in-memory [`ProjectOverrides`],
//! execute against a shared process-lifetime [`Session`] with per-run telemetry deltas, and project
//! results through [`firkin::report`] onto explicit camelCase wire types.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use camino::{Utf8Path, Utf8PathBuf};
use firkin::Session;
use firkin::config::{EntryOverride, ProjectOverrides, load_workspace_defaults};
use firkin::error::FirkinError;
use firkin::file_io::{FileIoError, FileIoOp, canonicalize_best_effort, into_utf8_path, resolve_path};
use firkin::report::{ExplainReport, GenerateReport, ReportDiagnostic, VerifyReport};
use firkin::types::{
    CyclePolicy, DepthMode, EntriesMode, OverrideSource, ProjectPlan, RunStats, SpecifierExtension, TypeFormat,
};
use firkin::workspace::find_workspace_root;
use napi::{Error as NapiError, Result as NapiResult, Status};

static SESSION: LazyLock<Session> = LazyLock::new(Session::new);

// `napi-derive` expands `#[napi(object)]` and `#[napi(catch_unwind)]` into `unsafe` FFI glue.
// Keep that macro-generated glue isolated to this module so the rest of the crate enforces
// `unsafe_code = "deny"` without any manual `unsafe` blocks anywhere.
#[allow(unsafe_code)]
mod ffi {
    use std::collections::{BTreeMap, HashMap};

    use napi_derive::napi;

    use crate::{SESSION, explain_with_session, generate_with_session, verify_with_session};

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
        /// Entry names skipped during generation while preserving peer boundaries.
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
        /// Parse cache hits during this call.
        pub cache_hits: u32,
        /// Distinct `tsconfig.json` resolvers created during this call.
        pub resolvers_created: u32,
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
        /// Diagnostics emitted for this entry.
        pub diagnostics: Vec<NapiDiagnostic>,
    }

    /// Aggregated result returned by [`generate`].
    #[napi(object)]
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct NapiGenerateResult {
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
        generate_with_session(&SESSION, options.as_ref())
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
        verify_with_session(&SESSION, options.as_ref())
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
        explain_with_session(&SESSION, options.as_ref(), file_path.as_deref())
    }

    /// Clears the shared process-lifetime parse cache and cached `tsconfig.json` resolvers.
    ///
    /// # Examples
    /// ```
    /// firkin_napi::clear_cache();
    /// ```
    #[napi(catch_unwind)]
    pub fn clear_cache() {
        SESSION.clear_cache();
    }
}

pub use ffi::{
    NapiDiagnostic, NapiEntryOverride, NapiExplainEntry, NapiExplainResult, NapiExplainSetting, NapiFileExplain,
    NapiGenerateEntryResult, NapiGenerateResult, NapiOptions, NapiRunStats, NapiVerifyEntryResult, NapiVerifyResult,
    NapiWorkspaceOptions, clear_cache, explain, generate, verify,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedOptions {
    pub(crate) cwd: Utf8PathBuf,
    pub(crate) explicit_config: Option<Utf8PathBuf>,
    pub(crate) overrides: ProjectOverrides,
    pub(crate) force: bool,
    pub(crate) verbose: bool,
}

impl TryFrom<&NapiOptions> for ParsedOptions {
    type Error = NapiError;

    fn try_from(options: &NapiOptions) -> NapiResult<Self> {
        parse_napi_options(options).map_err(|err| firkin_err_to_napi(&err))
    }
}

fn parse_napi_options(options: &NapiOptions) -> Result<ParsedOptions, FirkinError> {
    let cwd = if let Some(raw) = options.cwd.as_deref() {
        if raw.trim().is_empty() {
            return Err(FirkinError::InvalidConfigValue {
                key: "cwd".to_owned(),
                value: raw.to_owned(),
                expected: "non-empty directory path",
            });
        }
        let path = Utf8Path::new(raw);
        if path.is_absolute() { path.to_path_buf() } else { resolve_path(path)? }
    } else {
        let current = std::env::current_dir().map_err(|err| FileIoError::new(FileIoOp::Read, ".", err))?;
        into_utf8_path(current)?
    };

    let explicit_config = match options.config.as_deref() {
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err(FirkinError::InvalidConfigValue {
                    key: "config".to_owned(),
                    value: raw.to_owned(),
                    expected: "non-empty config file path",
                });
            }
            let path = Utf8Path::new(raw);
            Some(if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) })
        }
        None => None,
    };

    let type_format = options.type_format.as_deref().map(TypeFormat::parse).transpose()?;
    let specifier_extension = options.specifier_extension.as_deref().map(SpecifierExtension::parse).transpose()?;
    let cycles = options.cycles.as_deref().map(CyclePolicy::parse).transpose()?;

    let entries = parse_entries_map("entries", options.entries.as_ref())?;
    let fallback_entries = parse_entries_map("defaultEntries", options.default_entries.as_ref())?;
    let entry = parse_entry_overrides(options.entry.as_ref())?;

    let entries_mode = match options.workspace.as_ref().and_then(|ws| ws.entries.as_deref()) {
        Some(raw) => Some(EntriesMode::parse_for_key("workspace.entries", raw)?),
        None => None,
    };

    let overrides = ProjectOverrides {
        source: OverrideSource::Programmatic,
        tsconfig: options.tsconfig.clone(),
        type_format,
        strip_internal: options.strip_internal,
        specifier_extension,
        cycles,
        header: options.header,
        exclude: options.exclude.clone(),
        omit: options.omit.clone(),
        entries_mode,
        enabled: options.enabled,
        entries,
        fallback_entries,
        entry,
        skip: options.skip.clone().unwrap_or_default(),
    };

    Ok(ParsedOptions {
        cwd,
        explicit_config,
        overrides,
        force: options.force.unwrap_or(false),
        verbose: options.verbose.unwrap_or(false),
    })
}

fn parse_entries_map(
    key_prefix: &str,
    raw: Option<&HashMap<String, String>>,
) -> Result<BTreeMap<String, String>, FirkinError> {
    let Some(map) = raw else {
        return Ok(BTreeMap::new());
    };
    let sorted: BTreeMap<&String, &String> = map.iter().collect();
    let mut entries = BTreeMap::new();
    for (name, path) in sorted {
        if name.trim().is_empty() {
            return Err(FirkinError::InvalidConfigValue {
                key: key_prefix.to_owned(),
                value: name.clone(),
                expected: "non-empty entry name",
            });
        }
        if path.trim().is_empty() {
            return Err(FirkinError::InvalidConfigValue {
                key: format!("{key_prefix}.{name}"),
                value: path.clone(),
                expected: "non-empty barrel output path",
            });
        }
        entries.insert(name.clone(), path.clone());
    }
    Ok(entries)
}

fn parse_entry_overrides(
    raw: Option<&HashMap<String, NapiEntryOverride>>,
) -> Result<BTreeMap<String, EntryOverride>, FirkinError> {
    let Some(map) = raw else {
        return Ok(BTreeMap::new());
    };
    // Sort keys first so validation errors are deterministic across runs.
    let sorted: BTreeMap<&String, &NapiEntryOverride> = map.iter().collect();
    let mut parsed = BTreeMap::new();
    for (name, override_cfg) in sorted {
        if name.trim().is_empty() {
            return Err(FirkinError::InvalidConfigValue {
                key: "entry".to_owned(),
                value: name.clone(),
                expected: "non-empty entry name",
            });
        }
        let depth = override_cfg.depth.as_deref().map(DepthMode::parse).transpose()?;
        parsed.insert(name.clone(), EntryOverride { depth, exclude_dirs: override_cfg.exclude_dirs.clone() });
    }
    Ok(parsed)
}

pub(crate) fn generate_with_session(
    session: &Session,
    options: Option<&NapiOptions>,
) -> NapiResult<NapiGenerateResult> {
    let default_options = NapiOptions::default();
    let parsed = ParsedOptions::try_from(options.unwrap_or(&default_options))?;
    let baseline = session.stats();

    let plan = plan_with_options(session, &parsed).map_err(|err| firkin_err_to_napi(&err))?;
    let entries = session.generate_project(&plan, parsed.force).map_err(|err| firkin_err_to_napi(&err))?;
    let stats = session.stats_since(&baseline);

    let report = GenerateReport::from_results(&plan.project_root, &entries, &plan.diagnostics, &stats, parsed.verbose);
    Ok(convert_generate_report(&report))
}

pub(crate) fn verify_with_session(session: &Session, options: Option<&NapiOptions>) -> NapiResult<NapiVerifyResult> {
    let default_options = NapiOptions::default();
    let parsed = ParsedOptions::try_from(options.unwrap_or(&default_options))?;
    let baseline = session.stats();

    let plan = plan_with_options(session, &parsed).map_err(|err| firkin_err_to_napi(&err))?;
    let entries = session.verify_project(&plan).map_err(|err| firkin_err_to_napi(&err))?;
    let stats = session.stats_since(&baseline);

    let report = VerifyReport::from_results(&plan.project_root, &entries, &plan.diagnostics, &stats, parsed.verbose);
    Ok(convert_verify_report(&report))
}

pub(crate) fn explain_with_session(
    session: &Session,
    options: Option<&NapiOptions>,
    file_path: Option<&str>,
) -> NapiResult<NapiExplainResult> {
    let default_options = NapiOptions::default();
    let parsed = ParsedOptions::try_from(options.unwrap_or(&default_options))?;
    let plan = plan_with_options(session, &parsed).map_err(|err| firkin_err_to_napi(&err))?;
    let report = ExplainReport::from_plan(&plan, file_path.map(Utf8Path::new), parsed.verbose);
    Ok(convert_explain_report(&report))
}

fn plan_with_options(session: &Session, parsed: &ParsedOptions) -> Result<ProjectPlan, FirkinError> {
    let project_root = canonicalize_best_effort(&parsed.cwd);
    let ws_defaults =
        find_workspace_root(&project_root).map(|ws| load_workspace_defaults(&ws.root)).transpose()?.flatten();
    let ws_defaults_ref = ws_defaults.as_ref().map(|(path, defaults)| (path.as_path(), defaults));

    session.plan_project(&project_root, ws_defaults_ref, parsed.explicit_config.as_deref(), &parsed.overrides)
}

fn convert_generate_report(report: &GenerateReport) -> NapiGenerateResult {
    NapiGenerateResult {
        entries: report
            .entries
            .iter()
            .map(|entry| NapiGenerateEntryResult {
                name: entry.name.clone(),
                file: entry.file.clone(),
                changed: entry.changed,
                export_count: to_u32(entry.export_count),
                diagnostics: entry.diagnostics.iter().map(convert_diagnostic).collect(),
            })
            .collect(),
        written: to_u32(report.written),
        unchanged: to_u32(report.unchanged),
        skipped_files: report.skipped_files.iter().map(|(k, v)| (k.clone(), to_u32(*v))).collect(),
        omitted_exports: report.omitted_exports.iter().map(|(k, v)| (k.clone(), to_u32(*v))).collect(),
        diagnostics: report.diagnostics.iter().map(convert_diagnostic).collect(),
        stats: convert_stats(&report.stats),
    }
}

fn convert_verify_report(report: &VerifyReport) -> NapiVerifyResult {
    NapiVerifyResult {
        in_sync: report.in_sync,
        entries: report
            .entries
            .iter()
            .map(|entry| NapiVerifyEntryResult {
                name: entry.name.clone(),
                file: entry.file.clone(),
                in_sync: entry.in_sync,
                diff: entry.diff.clone(),
                missing_exports: entry.missing_exports.clone(),
                extra_exports: entry.extra_exports.clone(),
                diagnostics: entry.diagnostics.iter().map(convert_diagnostic).collect(),
            })
            .collect(),
        stale: to_u32(report.stale),
        diagnostics: report.diagnostics.iter().map(convert_diagnostic).collect(),
        stats: convert_stats(&report.stats),
    }
}

fn convert_explain_report(report: &ExplainReport) -> NapiExplainResult {
    NapiExplainResult {
        project_root: report.project_root.clone(),
        tsconfig: report.tsconfig.clone(),
        tsconfig_extends: report.tsconfig_extends.clone(),
        settings: report
            .settings
            .iter()
            .map(|s| NapiExplainSetting {
                setting: s.setting.clone(),
                value: s.value.clone(),
                source: s.source.clone(),
            })
            .collect(),
        entries: report
            .entries
            .iter()
            .map(|entry| NapiExplainEntry {
                name: entry.name.clone(),
                output: entry.output.clone(),
                depth: entry.depth.to_string(),
                skipped: entry.skipped,
            })
            .collect(),
        matched_files: to_u32(report.matched_files),
        excluded_files: report.excluded_files.iter().map(|(k, v)| (k.clone(), to_u32(*v))).collect(),
        omitted_exports: report.omitted_exports.iter().map(|(k, v)| (k.clone(), to_u32(*v))).collect(),
        file_query: report.file_query.as_ref().map(|fq| {
            let diagnostics: Vec<NapiDiagnostic> = fq.file_diagnostics.iter().map(convert_diagnostic).collect();
            NapiFileExplain {
                path: fq.path.clone(),
                included: fq.included,
                entry: fq.entry.clone(),
                barrel: fq.barrel.clone(),
                excluded_by: fq.excluded_by.clone(),
                detail: fq.detail.clone(),
                diagnostics: (!diagnostics.is_empty()).then_some(diagnostics),
            }
        }),
    }
}

fn convert_diagnostic(diag: &ReportDiagnostic) -> NapiDiagnostic {
    NapiDiagnostic {
        level: diag.level.to_string(),
        code: diag.code.clone(),
        message: diag.message.clone(),
        file: diag.file.clone(),
        fields: (!diag.fields.is_empty()).then(|| diag.fields.clone()),
    }
}

fn convert_stats(stats: &RunStats) -> NapiRunStats {
    NapiRunStats {
        files_scanned: to_u32(stats.files_scanned),
        files_parsed: to_u32(stats.files_parsed),
        cache_hits: to_u32(stats.cache_hits),
        resolvers_created: to_u32(stats.resolvers_created),
    }
}

fn to_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn firkin_err_to_napi(err: &FirkinError) -> NapiError {
    let status = if err.is_config_or_usage_error() { Status::InvalidArg } else { Status::GenericFailure };
    NapiError::new(status, format!("[{}] {err}", err.code()))
}

#[cfg(test)]
mod tests;
