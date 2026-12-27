//! Panic-contained NAPI-RS v3 bindings for `firkin`.
//!
//! All JavaScript entry points convert [`NapiOptions`] through a single [`TryFrom`] validation
//! boundary, execute against a shared process-lifetime [`Session`], and map results onto explicit
//! camelCase wire types.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::sync::LazyLock;

use camino::{Utf8Path, Utf8PathBuf};
use firkin::Session;
use firkin::config::{
    CliOverrides, DefaultsToml, EntriesToml, FirkinToml, load_explicit_firkin_toml, load_firkin_toml,
};
use firkin::error::FirkinError;
use firkin::file_io::{FileIoError, FileIoOp, canonicalize_utf8, into_utf8_path};
use firkin::session::aggregate_excluded_counts;
use firkin::types::{
    CyclePolicy, DepthMode, Diagnostic, EntryGenerateResult, EntryVerifyResult, ProjectPlan, Provenanced, RunStats,
    SpecifierExtension, TypeFormat, ValueSource,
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
        /// Whether `@internal` exports are stripped.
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
        /// Project-relative glob patterns excluded from scanning.
        pub exclude: Option<Vec<String>>,
        /// Entry names skipped during generation while preserving peer boundaries.
        pub skip: Option<Vec<String>>,
        /// Mapping of logical entry names to project-relative barrel output paths.
        pub entries: Option<HashMap<String, String>>,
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

    /// Session telemetry counters returned with [`NapiGenerateResult`] and [`NapiVerifyResult`].
    #[napi(object)]
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct NapiRunStats {
        /// Total candidate files examined.
        pub files_scanned: u32,
        /// Total files freshly parsed with OXC.
        pub files_parsed: u32,
        /// Parse cache hits across the session.
        pub cache_hits: u32,
        /// Distinct `tsconfig.json` resolvers created.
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
        /// All deterministically sorted project and entry diagnostics.
        pub diagnostics: Vec<NapiDiagnostic>,
        /// Cumulative session telemetry counters.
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
        /// Cumulative session telemetry counters.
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
pub(crate) struct ParsedEntryOverride {
    pub(crate) depth: Option<DepthMode>,
    pub(crate) exclude_dirs: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceEntriesMode {
    Config,
    PackageJson,
}

impl WorkspaceEntriesMode {
    fn parse(value: &str) -> Result<Self, FirkinError> {
        match value {
            "config" => Ok(Self::Config),
            "package-json" => Ok(Self::PackageJson),
            _ => Err(FirkinError::InvalidConfigValue {
                key: "workspace.entries".to_owned(),
                value: value.to_owned(),
                expected: "config, package-json",
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedOptions {
    pub(crate) cwd: Utf8PathBuf,
    pub(crate) explicit_config: Option<Utf8PathBuf>,
    pub(crate) cli: CliOverrides,
    pub(crate) force: bool,
    pub(crate) enabled: Option<bool>,
    pub(crate) exclude: Option<Vec<String>>,
    pub(crate) entry: BTreeMap<String, ParsedEntryOverride>,
    pub(crate) workspace_entries: Option<WorkspaceEntriesMode>,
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
        Utf8PathBuf::from(raw)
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

    let entries = parse_entries_map(options.entries.as_ref())?;
    let entry = parse_entry_overrides(options.entry.as_ref())?;

    let workspace_entries = match options.workspace.as_ref().and_then(|ws| ws.entries.as_deref()) {
        Some(raw) => Some(WorkspaceEntriesMode::parse(raw)?),
        None => None,
    };

    let cli = CliOverrides {
        tsconfig: options.tsconfig.clone(),
        type_format,
        strip_internal: options.strip_internal,
        specifier_extension,
        cycles,
        header: options.header,
        entries,
        skip: options.skip.clone().unwrap_or_default(),
    };

    Ok(ParsedOptions {
        cwd,
        explicit_config,
        cli,
        force: options.force.unwrap_or(false),
        enabled: options.enabled,
        exclude: options.exclude.clone(),
        entry,
        workspace_entries,
    })
}

fn parse_entries_map(raw: Option<&HashMap<String, String>>) -> Result<BTreeMap<String, String>, FirkinError> {
    let Some(map) = raw else {
        return Ok(BTreeMap::new());
    };
    let sorted: BTreeMap<&String, &String> = map.iter().collect();
    let mut entries = BTreeMap::new();
    for (name, path) in sorted {
        if name.trim().is_empty() {
            return Err(FirkinError::InvalidConfigValue {
                key: "entries".to_owned(),
                value: name.clone(),
                expected: "non-empty entry name",
            });
        }
        if path.trim().is_empty() {
            return Err(FirkinError::InvalidConfigValue {
                key: format!("entries.{name}"),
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
) -> Result<BTreeMap<String, ParsedEntryOverride>, FirkinError> {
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
        parsed.insert(name.clone(), ParsedEntryOverride { depth, exclude_dirs: override_cfg.exclude_dirs.clone() });
    }
    Ok(parsed)
}

pub(crate) fn generate_with_session(
    session: &Session,
    options: Option<&NapiOptions>,
) -> NapiResult<NapiGenerateResult> {
    let default_options = NapiOptions::default();
    let parsed = ParsedOptions::try_from(options.unwrap_or(&default_options))?;

    if parsed.enabled == Some(false) {
        return Ok(NapiGenerateResult {
            entries: Vec::new(),
            written: 0,
            unchanged: 0,
            skipped_files: BTreeMap::new(),
            diagnostics: Vec::new(),
            stats: convert_stats(&session.stats()),
        });
    }

    let plan = plan_with_options(session, &parsed).map_err(|err| firkin_err_to_napi(&err))?;
    let entries = session.generate_project(&plan, parsed.force).map_err(|err| firkin_err_to_napi(&err))?;
    let stats = session.stats();

    Ok(build_generate_result(&plan.project_root, &entries, &plan.diagnostics, &stats))
}

pub(crate) fn verify_with_session(session: &Session, options: Option<&NapiOptions>) -> NapiResult<NapiVerifyResult> {
    let default_options = NapiOptions::default();
    let parsed = ParsedOptions::try_from(options.unwrap_or(&default_options))?;

    if parsed.enabled == Some(false) {
        return Ok(NapiVerifyResult {
            in_sync: true,
            entries: Vec::new(),
            stale: 0,
            diagnostics: Vec::new(),
            stats: convert_stats(&session.stats()),
        });
    }

    let plan = plan_with_options(session, &parsed).map_err(|err| firkin_err_to_napi(&err))?;
    let entries = session.verify_project(&plan).map_err(|err| firkin_err_to_napi(&err))?;
    let stats = session.stats();

    Ok(build_verify_result(&plan.project_root, &entries, &plan.diagnostics, &stats))
}

pub(crate) fn explain_with_session(
    session: &Session,
    options: Option<&NapiOptions>,
    file_path: Option<&str>,
) -> NapiResult<NapiExplainResult> {
    let default_options = NapiOptions::default();
    let parsed = ParsedOptions::try_from(options.unwrap_or(&default_options))?;
    let plan = plan_with_options(session, &parsed).map_err(|err| firkin_err_to_napi(&err))?;
    let query = file_path.map(Utf8Path::new);
    Ok(build_explain_result(&plan, query))
}

fn load_workspace_defaults(workspace_root: &Utf8Path) -> Result<Option<(Utf8PathBuf, DefaultsToml)>, FirkinError> {
    let path = workspace_root.join("firkin.toml");
    let Some(toml_cfg) = load_firkin_toml(&path)? else {
        return Ok(None);
    };
    let ws_entries = toml_cfg.workspace.and_then(|ws| ws.entries);
    match (toml_cfg.defaults, ws_entries) {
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

fn plan_with_options(session: &Session, parsed: &ParsedOptions) -> Result<ProjectPlan, FirkinError> {
    let ws_defaults =
        find_workspace_root(&parsed.cwd).map(|ws| load_workspace_defaults(&ws.root)).transpose()?.flatten();
    let ws_defaults_ref = ws_defaults.as_ref().map(|(path, defaults)| (path.as_path(), defaults));

    let needs_config_overlay = parsed.exclude.is_some()
        || !parsed.entry.is_empty()
        || parsed.workspace_entries == Some(WorkspaceEntriesMode::PackageJson);

    if !needs_config_overlay {
        return session.plan_project(&parsed.cwd, ws_defaults_ref, parsed.explicit_config.as_deref(), &parsed.cli);
    }

    let project_root = canonicalize_utf8(&parsed.cwd).unwrap_or_else(|_| parsed.cwd.clone());
    let (original_config_path, existing) = if let Some(explicit) = &parsed.explicit_config {
        (explicit.clone(), Some(load_explicit_firkin_toml(explicit)?))
    } else {
        let default_path = project_root.join("firkin.toml");
        let loaded = load_firkin_toml(&default_path)?;
        (default_path, loaded)
    };
    let mut merged: FirkinToml = existing.clone().unwrap_or_default();

    if let Some(exclude) = &parsed.exclude {
        merged.exclude = Some(exclude.clone());
    }

    for (name, override_cfg) in &parsed.entry {
        let entry_toml = merged.entry.entry(name.clone()).or_default();
        if let Some(depth) = override_cfg.depth {
            entry_toml.depth = Some(depth.to_string());
        }
        if let Some(exclude_dirs) = &override_cfg.exclude_dirs {
            entry_toml.exclude_dirs = Some(exclude_dirs.clone());
        }
    }

    if parsed.workspace_entries == Some(WorkspaceEntriesMode::PackageJson) {
        merged.entries = Some(EntriesToml::Mode("package-json".to_owned()));
    }

    let serialized = toml::to_string(&merged)
        .map_err(|err| FirkinError::InvalidConfig { path: original_config_path.clone(), detail: err.to_string() })?;

    let mut temp_file = tempfile::Builder::new()
        .prefix("firkin-napi-")
        .suffix(".toml")
        .tempfile()
        .map_err(|err| FileIoError::new(FileIoOp::CreateTemp, &project_root, err))?;
    temp_file
        .write_all(serialized.as_bytes())
        .map_err(|err| FileIoError::new(FileIoOp::Write, &original_config_path, err))?;
    temp_file.flush().map_err(|err| FileIoError::new(FileIoOp::Write, &original_config_path, err))?;

    let temp_path = into_utf8_path(temp_file.path().to_path_buf())?;
    let mut plan = session.plan_project(&parsed.cwd, ws_defaults_ref, Some(&temp_path), &parsed.cli)?;

    let replacement_source =
        if existing.is_some() { ValueSource::ProjectConfig(original_config_path) } else { ValueSource::CliFlag };
    rewrite_temp_provenance(&mut plan, &temp_path, &replacement_source);

    Ok(plan)
}

fn rewrite_temp_provenance(plan: &mut ProjectPlan, temp_path: &Utf8Path, replacement: &ValueSource) {
    rewrite_provenanced_source(&mut plan.settings.type_format, temp_path, replacement);
    rewrite_provenanced_source(&mut plan.settings.strip_internal, temp_path, replacement);
    rewrite_provenanced_source(&mut plan.settings.specifier_extension, temp_path, replacement);
    rewrite_provenanced_source(&mut plan.settings.cycles, temp_path, replacement);
    rewrite_provenanced_source(&mut plan.settings.header, temp_path, replacement);
    rewrite_provenanced_source(&mut plan.settings.exclude, temp_path, replacement);
    rewrite_provenanced_source(&mut plan.settings.entries, temp_path, replacement);
}

fn rewrite_provenanced_source<T>(provenanced: &mut Provenanced<T>, temp_path: &Utf8Path, replacement: &ValueSource) {
    if let ValueSource::ProjectConfig(path) = &provenanced.source
        && path == temp_path
    {
        provenanced.source = replacement.clone();
    }
}

fn build_generate_result(
    base_dir: &Utf8Path,
    entries: &[EntryGenerateResult],
    project_diagnostics: &[Diagnostic],
    stats: &RunStats,
) -> NapiGenerateResult {
    let written = entries.iter().filter(|entry| entry.changed).count();
    let unchanged = entries.len().saturating_sub(written);

    let mut skipped_files = BTreeMap::new();
    for entry in entries {
        for (reason, count) in &entry.excluded_counts {
            let total = skipped_files.entry(reason.to_string()).or_insert(0usize);
            *total = total.saturating_add(*count);
        }
    }

    let mut all_diagnostics: Vec<Diagnostic> = project_diagnostics.to_vec();
    for entry in entries {
        all_diagnostics.extend(entry.diagnostics.iter().cloned());
    }
    Diagnostic::sort_deterministic(&mut all_diagnostics);

    NapiGenerateResult {
        entries: entries
            .iter()
            .map(|entry| NapiGenerateEntryResult {
                name: entry.name.clone(),
                file: rel_display(&entry.file, base_dir),
                changed: entry.changed,
                export_count: to_u32(entry.export_count),
                diagnostics: convert_visible_diagnostics(&entry.diagnostics, base_dir),
            })
            .collect(),
        written: to_u32(written),
        unchanged: to_u32(unchanged),
        skipped_files: skipped_files.into_iter().map(|(k, v)| (k, to_u32(v))).collect(),
        diagnostics: convert_visible_diagnostics(&all_diagnostics, base_dir),
        stats: convert_stats(stats),
    }
}

fn build_verify_result(
    base_dir: &Utf8Path,
    entries: &[EntryVerifyResult],
    project_diagnostics: &[Diagnostic],
    stats: &RunStats,
) -> NapiVerifyResult {
    let stale = entries.iter().filter(|entry| !entry.in_sync).count();

    let mut all_diagnostics: Vec<Diagnostic> = project_diagnostics.to_vec();
    for entry in entries {
        all_diagnostics.extend(entry.diagnostics.iter().cloned());
    }
    Diagnostic::sort_deterministic(&mut all_diagnostics);

    NapiVerifyResult {
        in_sync: stale == 0,
        entries: entries
            .iter()
            .map(|entry| NapiVerifyEntryResult {
                name: entry.name.clone(),
                file: rel_display(&entry.file, base_dir),
                in_sync: entry.in_sync,
                diff: entry.diff.clone(),
                missing_exports: entry.missing_exports.clone(),
                extra_exports: entry.extra_exports.clone(),
                diagnostics: convert_visible_diagnostics(&entry.diagnostics, base_dir),
            })
            .collect(),
        stale: to_u32(stale),
        diagnostics: convert_visible_diagnostics(&all_diagnostics, base_dir),
        stats: convert_stats(stats),
    }
}

fn build_explain_result(plan: &ProjectPlan, query_path: Option<&Utf8Path>) -> NapiExplainResult {
    let base = &plan.project_root;
    let settings = vec![
        NapiExplainSetting {
            setting: "type_format".to_owned(),
            value: plan.settings.type_format.value.to_string(),
            source: plan.settings.type_format.source.to_string(),
        },
        NapiExplainSetting {
            setting: "strip_internal".to_owned(),
            value: plan.settings.strip_internal.value.to_string(),
            source: plan.settings.strip_internal.source.to_string(),
        },
        NapiExplainSetting {
            setting: "specifier_extension".to_owned(),
            value: plan.settings.specifier_extension.value.to_string(),
            source: plan.settings.specifier_extension.source.to_string(),
        },
        NapiExplainSetting {
            setting: "cycles".to_owned(),
            value: plan.settings.cycles.value.to_string(),
            source: plan.settings.cycles.source.to_string(),
        },
        NapiExplainSetting {
            setting: "header".to_owned(),
            value: plan.settings.header.value.to_string(),
            source: plan.settings.header.source.to_string(),
        },
    ];

    let matched_files: usize = plan.entries.iter().map(|entry| entry.matched_files.len()).sum();
    let excluded_files: BTreeMap<String, u32> = aggregate_excluded_counts(plan)
        .into_iter()
        .map(|(reason, count)| (reason.to_string(), to_u32(count)))
        .collect();

    NapiExplainResult {
        project_root: plan.project_root.to_string(),
        tsconfig: plan.settings.tsconfig_path.as_deref().map(|path| rel_display(path, base)),
        tsconfig_extends: plan.settings.tsconfig_extends.iter().map(|path| rel_display(path, base)).collect(),
        settings,
        entries: plan
            .settings
            .entries
            .value
            .iter()
            .map(|entry| NapiExplainEntry {
                name: entry.name.clone(),
                output: rel_display(&entry.output_path, base),
                depth: entry.depth.to_string(),
                skipped: entry.skipped,
            })
            .collect(),
        matched_files: to_u32(matched_files),
        excluded_files,
        file_query: query_path.map(|query| explain_single_file(plan, query)),
    }
}

fn explain_single_file(plan: &ProjectPlan, query: &Utf8Path) -> NapiFileExplain {
    let rel = if query.is_absolute() {
        let canonical = canonicalize_utf8(query).unwrap_or_else(|_| query.to_path_buf());
        canonical.strip_prefix(&plan.project_root).map_or_else(|_| canonical.clone(), Utf8Path::to_path_buf)
    } else {
        Utf8PathBuf::from(query.as_str().trim_start_matches("./"))
    };

    for entry in &plan.entries {
        if let Some(decision) = entry.file_decisions.iter().find(|decision| decision.path == rel) {
            let included = decision.entry.is_some();
            return NapiFileExplain {
                path: rel.to_string(),
                included,
                entry: decision.entry.clone(),
                barrel: included.then(|| rel_display(&entry.output_path, &plan.project_root)),
                excluded_by: decision.excluded_by.as_ref().map(ToString::to_string),
                detail: decision.detail.clone(),
            };
        }
    }

    NapiFileExplain {
        path: rel.to_string(),
        included: false,
        entry: None,
        barrel: None,
        excluded_by: Some("outside all entry territories".to_owned()),
        detail: None,
    }
}

fn convert_visible_diagnostics(diagnostics: &[Diagnostic], base_dir: &Utf8Path) -> Vec<NapiDiagnostic> {
    diagnostics
        .iter()
        .filter(|diag| !diag.is_derived_info())
        .map(|diag| NapiDiagnostic {
            level: diag.level.to_string(),
            code: diag.code.clone(),
            message: diag.message.clone(),
            file: diag.file.as_deref().map(|path| rel_display(path, base_dir)),
            fields: (!diag.fields.is_empty()).then(|| diag.fields.clone()),
        })
        .collect()
}

fn convert_stats(stats: &RunStats) -> NapiRunStats {
    NapiRunStats {
        files_scanned: to_u32(stats.files_scanned),
        files_parsed: to_u32(stats.files_parsed),
        cache_hits: to_u32(stats.cache_hits),
        resolvers_created: to_u32(stats.resolvers_created),
    }
}

fn rel_display(path: &Utf8Path, base: &Utf8Path) -> String {
    path.strip_prefix(base).map_or_else(|_| path.as_str().to_owned(), |rel| rel.as_str().to_owned())
}

fn to_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn firkin_err_to_napi(err: &FirkinError) -> NapiError {
    let status = match err {
        FirkinError::InvalidConfig { .. }
        | FirkinError::UnknownConfigKey { .. }
        | FirkinError::InvalidConfigValue { .. }
        | FirkinError::EntryPathEscapesRoot { .. } => Status::InvalidArg,
        _ => Status::GenericFailure,
    };
    NapiError::new(status, err.to_string())
}

#[cfg(test)]
mod tests;
