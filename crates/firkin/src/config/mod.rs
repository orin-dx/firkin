//! Configuration loading, validation, schema generation, and precedence resolution.

use std::collections::BTreeMap;
use std::fs;

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use rustc_hash::FxHashSet;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::error::{FirkinError, Result};
use crate::file_io::FileIoError;
use crate::scanner::compute_peer_boundaries;
use crate::tsconfig::LoadedTsconfig;
use crate::types::{
    CyclePolicy, DepthMode, ProjectSettings, Provenanced, ResolvedEntry, ResolvedExtension, SpecifierExtension,
    TypeFormat, ValueSource,
};

const JARO_WINKLER_THRESHOLD: f64 = 0.72;

const TOP_LEVEL_KEYS: &[&str] = &[
    "tsconfig",
    "type_format",
    "strip_internal",
    "specifier_extension",
    "cycles",
    "header",
    "exclude",
    "skip",
    "enabled",
    "entries",
    "entry",
    "workspace",
    "defaults",
];

const DEFAULTS_KEYS: &[&str] =
    &["tsconfig", "type_format", "strip_internal", "specifier_extension", "cycles", "header", "exclude", "entries"];

const WORKSPACE_KEYS: &[&str] = &["entries"];

const ENTRY_OVERRIDE_KEYS: &[&str] = &["depth", "exclude_dirs"];

/// Entry configuration under `entries` in `firkin.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum EntriesToml {
    /// Entry discovery mode (`"config"` or `"package-json"`).
    Mode(String),
    /// Explicit mapping of logical entry names to project-relative barrel output paths.
    Map(BTreeMap<String, String>),
}

/// Workspace-level settings under `[workspace]` in `firkin.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct WorkspaceToml {
    /// Entry discovery mode (`"config"` or `"package-json"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries: Option<String>,
}

/// Parsed `firkin.toml` configuration file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct FirkinToml {
    /// Path to the `tsconfig.json` file relative to the project root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tsconfig: Option<String>,
    /// Output syntax for type re-exports (`declaration` or `modifier`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_format: Option<String>,
    /// Whether `@internal` exports are stripped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strip_internal: Option<bool>,
    /// Specifier extension mode (`auto`, `none`, `js`, or `ts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specifier_extension: Option<String>,
    /// Severity policy for barrel-induced cycles (`warn`, `error`, or `off`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycles: Option<String>,
    /// Whether generated barrels include the leading header comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<bool>,
    /// Project-relative glob patterns excluded from scanning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,
    /// Entry names owned by another tool and skipped during generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip: Option<Vec<String>>,
    /// Whether this project is enabled during workspace runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Mapping of logical entry names to project-relative barrel output paths, or `"package-json"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries: Option<EntriesToml>,
    /// Per-entry scanning overrides keyed by entry name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub entry: BTreeMap<String, EntryOverrideToml>,
    /// Workspace-level behavior settings (`[workspace]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceToml>,
    /// Shared defaults inherited by projects in a workspace (workspace root file only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<DefaultsToml>,
}

impl FirkinToml {
    /// Returns `true` when this config defines workspace-only settings (`[defaults]` or `[workspace]`)
    /// without declaring entries or explicitly enabling the root directory as a project.
    #[must_use]
    pub const fn is_workspace_only(&self) -> bool {
        (self.defaults.is_some() || self.workspace.is_some()) && self.entries.is_none() && self.enabled.is_none()
    }

    /// Returns `true` when this config declares project entries (either a non-empty `[entries]` map
    /// or `entries = "package-json"`).
    #[must_use]
    pub fn has_project_entries(&self) -> bool {
        match &self.entries {
            Some(EntriesToml::Map(map)) => !map.is_empty(),
            Some(EntriesToml::Mode(mode)) => mode == "package-json",
            None => false,
        }
    }
}

/// Per-entry configuration under `[entry.<name>]` in `firkin.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct EntryOverrideToml {
    /// Directory scanning depth mode (`recursive`, `shallow`, or `directory-modules`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<String>,
    /// Directory names excluded by component match at any depth.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_dirs: Option<Vec<String>>,
}

/// Shared workspace defaults under `[defaults]` in the workspace root `firkin.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct DefaultsToml {
    /// Path to the `tsconfig.json` file relative to each project root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tsconfig: Option<String>,
    /// Output syntax for type re-exports (`declaration` or `modifier`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_format: Option<String>,
    /// Whether `@internal` exports are stripped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strip_internal: Option<bool>,
    /// Specifier extension mode (`auto`, `none`, `js`, or `ts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specifier_extension: Option<String>,
    /// Severity policy for barrel-induced cycles (`warn`, `error`, or `off`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycles: Option<String>,
    /// Whether generated barrels include the leading header comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<bool>,
    /// Project-relative glob patterns excluded from scanning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,
    /// Default entry discovery mode (`"config"` or `"package-json"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries: Option<String>,
}

/// Extracted metadata and reverse-mapped entry points from a `package.json` manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageJsonInfo {
    /// Path to the `package.json` file.
    pub path: Utf8PathBuf,
    /// Package `name` field, if present.
    pub name: Option<String>,
    /// Package `type` field (`"module"` or `"commonjs"`), if present.
    pub module_type: Option<String>,
    /// Whether the manifest declares a `workspaces` field.
    pub has_workspaces: bool,
    /// Entry paths reverse-mapped back to source `.ts`/`.tsx` files.
    pub exports_entries: BTreeMap<String, Utf8PathBuf>,
    /// Export keys that could not be mapped unambiguously to a source file.
    pub unmapped_exports: Vec<String>,
    /// Whether `sideEffects` is explicitly set to `false`.
    pub side_effects_false: bool,
}

/// Command-line overrides applied at the highest configuration precedence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliOverrides {
    /// Explicit `tsconfig.json` path override.
    pub tsconfig: Option<String>,
    /// Output syntax for type re-exports.
    pub type_format: Option<TypeFormat>,
    /// Whether `@internal` exports are stripped.
    pub strip_internal: Option<bool>,
    /// Specifier extension mode.
    pub specifier_extension: Option<SpecifierExtension>,
    /// Cycle diagnostic policy.
    pub cycles: Option<CyclePolicy>,
    /// Whether generated barrels include the header comment.
    pub header: Option<bool>,
    /// Entry definitions supplied via `--entry`, adding to or overriding configured entries.
    pub entries: BTreeMap<String, String>,
    /// Low-precedence fallback entries (for example from a bundler plugin) used only when neither
    /// `entries`, `firkin.toml` `[entries]`, nor opted-in `package.json` exports declare entries.
    pub fallback_entries: BTreeMap<String, String>,
    /// Entry names skipped via `--skip`.
    pub skip: Vec<String>,
}

/// Parses and validates a `firkin.toml` string, rejecting unknown keys and invalid enum values.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::config::parse_firkin_toml;
/// let cfg = parse_firkin_toml(Utf8Path::new("firkin.toml"), "type_format = \"modifier\"\n")?;
/// assert_eq!(cfg.type_format.as_deref(), Some("modifier"));
/// # Ok::<(), firkin::FirkinError>(())
/// ```
pub fn parse_firkin_toml(path: &Utf8Path, content: &str) -> Result<FirkinToml> {
    let table: toml::Table = toml::from_str(content)
        .map_err(|err| FirkinError::InvalidConfig { path: path.to_owned(), detail: err.to_string() })?;

    validate_keys(path, &table, TOP_LEVEL_KEYS, None)?;

    if let Some(defaults) = table.get("defaults").and_then(toml::Value::as_table) {
        validate_keys(path, defaults, DEFAULTS_KEYS, Some("defaults"))?;
    }

    if let Some(workspace) = table.get("workspace").and_then(toml::Value::as_table) {
        validate_keys(path, workspace, WORKSPACE_KEYS, Some("workspace"))?;
    }

    if let Some(entry_overrides) = table.get("entry").and_then(toml::Value::as_table) {
        for (entry_name, value) in entry_overrides {
            if let Some(entry_table) = value.as_table() {
                let prefix = format!("entry.{entry_name}");
                validate_keys(path, entry_table, ENTRY_OVERRIDE_KEYS, Some(&prefix))?;
            }
        }
    }

    let config: FirkinToml = toml::from_str(content)
        .map_err(|err| FirkinError::InvalidConfig { path: path.to_owned(), detail: err.to_string() })?;

    validate_config_enums(&config)?;

    Ok(config)
}

/// Loads and validates a `firkin.toml` file from disk, returning `Ok(None)` when absent.
pub fn load_firkin_toml(path: &Utf8Path) -> Result<Option<FirkinToml>> {
    match fs::read_to_string(path) {
        Ok(content) => parse_firkin_toml(path, &content).map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(FileIoError::read(path, err).into()),
    }
}

/// Loads and validates an explicitly requested `firkin.toml` file, failing when it does not exist.
pub fn load_explicit_firkin_toml(path: &Utf8Path) -> Result<FirkinToml> {
    let content = fs::read_to_string(path).map_err(|err| FileIoError::read(path, err))?;
    parse_firkin_toml(path, &content)
}

/// Loads effective workspace defaults from `<workspace_root>/firkin.toml`, merging `[workspace].entries`
/// when `[defaults].entries` is unset.
pub fn load_workspace_defaults(workspace_root: &Utf8Path) -> Result<Option<(Utf8PathBuf, DefaultsToml)>> {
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

/// Generates a pretty-printed Draft 2020-12 JSON Schema for [`FirkinToml`].
///
/// # Examples
/// ```
/// # use firkin::config::json_schema_string;
/// let schema = json_schema_string()?;
/// assert!(schema.contains("FirkinToml"));
/// # Ok::<(), firkin::FirkinError>(())
/// ```
pub fn json_schema_string() -> Result<String> {
    let schema = schemars::schema_for!(FirkinToml);
    serde_json::to_string_pretty(&schema)
        .map_err(|err| FirkinError::InvalidConfig { path: Utf8PathBuf::from("<schema>"), detail: err.to_string() })
}

/// Reads `<project_root>/package.json` when present and reverse-maps built export paths to source files.
pub fn read_package_json(
    project_root: &Utf8Path,
    out_dir: Option<&Utf8Path>,
    root_dir: Option<&Utf8Path>,
) -> Result<Option<PackageJsonInfo>> {
    let path = project_root.join("package.json");
    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(FileIoError::read(&path, err).into()),
    };

    let value: JsonValue = serde_json::from_str(&content)
        .map_err(|err| FirkinError::PackageJsonParse { path: path.clone(), reason: err.to_string() })?;

    let Some(obj) = value.as_object() else {
        return Err(FirkinError::PackageJsonParse { path, reason: "expected top-level JSON object".to_owned() });
    };

    let name = obj.get("name").and_then(JsonValue::as_str).map(ToOwned::to_owned);
    let module_type = obj
        .get("type")
        .and_then(JsonValue::as_str)
        .filter(|t| *t == "module" || *t == "commonjs")
        .map(ToOwned::to_owned);
    let has_workspaces = obj.get("workspaces").is_some_and(|v| !v.is_null());
    let side_effects_false = obj.get("sideEffects").and_then(JsonValue::as_bool) == Some(false);

    let rel_out_dir = out_dir.and_then(|dir| relative_dir(project_root, dir));
    let rel_root_dir = root_dir.and_then(|dir| relative_dir(project_root, dir));

    let mut exports_entries = BTreeMap::new();
    let mut unmapped_exports = Vec::new();

    if let Some(exports) = obj.get("exports").filter(|v| !v.is_null()) {
        collect_exports_entries(
            project_root,
            exports,
            rel_out_dir.as_deref(),
            rel_root_dir.as_deref(),
            &mut exports_entries,
            &mut unmapped_exports,
        );
    } else if let Some((field, target)) = obj
        .get("module")
        .and_then(JsonValue::as_str)
        .map(|s| ("module", s))
        .or_else(|| obj.get("main").and_then(JsonValue::as_str).map(|s| ("main", s)))
    {
        if let Some(mapped) =
            map_target_to_source(project_root, target, rel_out_dir.as_deref(), rel_root_dir.as_deref())
        {
            exports_entries.insert("index".to_owned(), mapped);
        } else {
            unmapped_exports.push(field.to_owned());
        }
    }

    unmapped_exports.sort();
    unmapped_exports.dedup();

    Ok(Some(PackageJsonInfo {
        path,
        name,
        module_type,
        has_workspaces,
        exports_entries,
        unmapped_exports,
        side_effects_false,
    }))
}

/// Validates and normalizes an entry output path, rejecting any path that escapes `project_root`.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::config::validate_entry_path;
/// let resolved = validate_entry_path(Utf8Path::new("/repo/pkg"), "index", "src/index.ts")?;
/// assert_eq!(resolved, "/repo/pkg/src/index.ts");
/// # Ok::<(), firkin::FirkinError>(())
/// ```
pub fn validate_entry_path(project_root: &Utf8Path, entry_name: &str, raw_path: &str) -> Result<Utf8PathBuf> {
    if raw_path.trim().is_empty() {
        return Err(FirkinError::EntryPathEscapesRoot {
            entry: entry_name.to_owned(),
            path: Utf8PathBuf::from(raw_path),
            root: project_root.to_owned(),
        });
    }

    let candidate = Utf8Path::new(raw_path);
    let norm_root = normalize_lexical(project_root);

    if candidate.is_absolute() {
        let norm_candidate = normalize_lexical(candidate);
        let Ok(rel) = norm_candidate.strip_prefix(&norm_root) else {
            return Err(FirkinError::EntryPathEscapesRoot {
                entry: entry_name.to_owned(),
                path: Utf8PathBuf::from(raw_path),
                root: project_root.to_owned(),
            });
        };
        if rel.as_str().is_empty() {
            return Err(FirkinError::EntryPathEscapesRoot {
                entry: entry_name.to_owned(),
                path: Utf8PathBuf::from(raw_path),
                root: project_root.to_owned(),
            });
        }
        return Ok(norm_candidate);
    }

    let mut depth_segments: Vec<&str> = Vec::new();
    for component in candidate.components() {
        match component {
            Utf8Component::CurDir => {}
            Utf8Component::Normal(seg) => depth_segments.push(seg),
            Utf8Component::ParentDir => {
                if depth_segments.pop().is_none() {
                    return Err(FirkinError::EntryPathEscapesRoot {
                        entry: entry_name.to_owned(),
                        path: Utf8PathBuf::from(raw_path),
                        root: project_root.to_owned(),
                    });
                }
            }
            Utf8Component::RootDir | Utf8Component::Prefix(_) => {
                return Err(FirkinError::EntryPathEscapesRoot {
                    entry: entry_name.to_owned(),
                    path: Utf8PathBuf::from(raw_path),
                    root: project_root.to_owned(),
                });
            }
        }
    }

    if depth_segments.is_empty() {
        return Err(FirkinError::EntryPathEscapesRoot {
            entry: entry_name.to_owned(),
            path: Utf8PathBuf::from(raw_path),
            root: project_root.to_owned(),
        });
    }

    let mut resolved = norm_root;
    for seg in depth_segments {
        resolved.push(seg);
    }
    Ok(resolved)
}

/// Resolves effective [`ProjectSettings`] with full provenance across CLI, project config,
/// workspace defaults, `tsconfig.json`, `package.json`, and built-in defaults.
pub fn resolve_project_settings(
    project_root: &Utf8Path,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    tsconfig: Option<&LoadedTsconfig>,
    pkg_json: Option<&PackageJsonInfo>,
    cli: &CliOverrides,
) -> Result<ProjectSettings> {
    let type_format = resolve_type_format(cli, project_toml, workspace_defaults)?;
    let strip_internal = resolve_strip_internal(cli, project_toml, workspace_defaults, tsconfig);
    let specifier_extension = resolve_specifier_extension(cli, project_toml, workspace_defaults, tsconfig, pkg_json)?;
    let cycles = resolve_cycles(cli, project_toml, workspace_defaults)?;
    let header = resolve_header(cli, project_toml, workspace_defaults);
    let exclude = resolve_exclude(project_toml, workspace_defaults);
    let entries = resolve_entries(project_root, project_toml, workspace_defaults, pkg_json, cli)?;

    Ok(ProjectSettings {
        project_root: project_root.to_owned(),
        tsconfig_path: tsconfig.map(|ts| ts.path.clone()),
        tsconfig_extends: tsconfig.map_or_else(Vec::new, |ts| ts.extended_paths.clone()),
        type_format,
        strip_internal,
        specifier_extension,
        cycles,
        header,
        exclude,
        entries,
    })
}

/// Lexically normalizes `.` and `..` path components without hitting the filesystem.
pub(crate) fn normalize_lexical(path: &Utf8Path) -> Utf8PathBuf {
    let mut parts: Vec<Utf8Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Utf8Component::CurDir => {}
            Utf8Component::ParentDir => match parts.last() {
                Some(Utf8Component::Normal(_)) => {
                    parts.pop();
                }
                Some(Utf8Component::RootDir | Utf8Component::Prefix(_)) => {}
                Some(Utf8Component::ParentDir | Utf8Component::CurDir) | None => {
                    parts.push(component);
                }
            },
            Utf8Component::Prefix(_) | Utf8Component::RootDir | Utf8Component::Normal(_) => {
                parts.push(component);
            }
        }
    }
    let mut out = Utf8PathBuf::new();
    for part in parts {
        out.push(part.as_str());
    }
    out
}

fn find_closest_key<'a>(candidate: &str, allowed: &[&'a str]) -> Option<&'a str> {
    let mut best: Option<(&'a str, f64)> = None;
    for &valid in allowed {
        let score = strsim::jaro_winkler(candidate, valid);
        if score >= JARO_WINKLER_THRESHOLD && best.is_none_or(|(_, best_score)| score > best_score) {
            best = Some((valid, score));
        }
    }
    best.map(|(key, _)| key)
}

fn validate_keys(path: &Utf8Path, table: &toml::Table, allowed: &[&str], prefix: Option<&str>) -> Result<()> {
    for key in table.keys() {
        if !allowed.contains(&key.as_str()) {
            let suggestion = find_closest_key(key, allowed).map(|best| match prefix {
                Some(p) => format!("{p}.{best}"),
                None => best.to_owned(),
            });
            let full_key = match prefix {
                Some(p) => format!("{p}.{key}"),
                None => key.clone(),
            };
            return Err(FirkinError::UnknownConfigKey { path: path.to_owned(), key: full_key, suggestion });
        }
    }
    Ok(())
}

fn validate_config_enums(config: &FirkinToml) -> Result<()> {
    if let Some(value) = config.type_format.as_deref() {
        TypeFormat::parse(value)?;
    }
    if let Some(value) = config.specifier_extension.as_deref() {
        SpecifierExtension::parse(value)?;
    }
    if let Some(value) = config.cycles.as_deref() {
        CyclePolicy::parse(value)?;
    }
    if let Some(EntriesToml::Mode(mode)) = &config.entries {
        validate_entries_mode("entries", mode)?;
    }
    if let Some(workspace) = &config.workspace
        && let Some(mode) = workspace.entries.as_deref()
    {
        validate_entries_mode("workspace.entries", mode)?;
    }
    if let Some(defaults) = &config.defaults {
        if let Some(value) = defaults.type_format.as_deref() {
            TypeFormat::parse(value)?;
        }
        if let Some(value) = defaults.specifier_extension.as_deref() {
            SpecifierExtension::parse(value)?;
        }
        if let Some(value) = defaults.cycles.as_deref() {
            CyclePolicy::parse(value)?;
        }
        if let Some(mode) = defaults.entries.as_deref() {
            validate_entries_mode("defaults.entries", mode)?;
        }
    }
    for entry_cfg in config.entry.values() {
        if let Some(depth) = entry_cfg.depth.as_deref() {
            DepthMode::parse(depth)?;
        }
    }
    Ok(())
}

fn validate_entries_mode(key: &str, value: &str) -> Result<()> {
    match value {
        "config" | "package-json" => Ok(()),
        other => Err(FirkinError::InvalidConfigValue {
            key: key.to_owned(),
            value: other.to_owned(),
            expected: "config, package-json",
        }),
    }
}

fn resolve_type_format(
    cli: &CliOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Result<Provenanced<TypeFormat>> {
    if let Some(value) = cli.type_format {
        return Ok(Provenanced::new(value, ValueSource::CliFlag));
    }
    if let Some((path, cfg)) = project_toml
        && let Some(raw) = cfg.type_format.as_deref()
    {
        return Ok(Provenanced::new(TypeFormat::parse(raw)?, ValueSource::ProjectConfig(path.to_owned())));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(raw) = defaults.type_format.as_deref()
    {
        return Ok(Provenanced::new(TypeFormat::parse(raw)?, ValueSource::WorkspaceDefaults(path.to_owned())));
    }
    Ok(Provenanced::new(TypeFormat::Declaration, ValueSource::Default))
}

fn resolve_strip_internal(
    cli: &CliOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    tsconfig: Option<&LoadedTsconfig>,
) -> Provenanced<bool> {
    if let Some(value) = cli.strip_internal {
        return Provenanced::new(value, ValueSource::CliFlag);
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.strip_internal
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.strip_internal
    {
        return Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    if let Some(ts) = tsconfig
        && let Some(value) = ts.strip_internal
    {
        return Provenanced::new(value, ValueSource::Tsconfig("compilerOptions.stripInternal".to_owned()));
    }
    Provenanced::new(false, ValueSource::Default)
}

fn resolve_specifier_extension(
    cli: &CliOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    tsconfig: Option<&LoadedTsconfig>,
    pkg_json: Option<&PackageJsonInfo>,
) -> Result<Provenanced<ResolvedExtension>> {
    let (configured, source) = if let Some(value) = cli.specifier_extension {
        (value, ValueSource::CliFlag)
    } else if let Some((path, cfg)) = project_toml
        && let Some(raw) = cfg.specifier_extension.as_deref()
    {
        (SpecifierExtension::parse(raw)?, ValueSource::ProjectConfig(path.to_owned()))
    } else if let Some((path, defaults)) = workspace_defaults
        && let Some(raw) = defaults.specifier_extension.as_deref()
    {
        (SpecifierExtension::parse(raw)?, ValueSource::WorkspaceDefaults(path.to_owned()))
    } else {
        (SpecifierExtension::Auto, ValueSource::Default)
    };

    let resolved = match configured {
        SpecifierExtension::None => Provenanced::new(ResolvedExtension::None, source),
        SpecifierExtension::Js => Provenanced::new(ResolvedExtension::Js, source),
        SpecifierExtension::Ts => Provenanced::new(ResolvedExtension::Ts, source),
        SpecifierExtension::Auto => {
            let pkg_type = pkg_json.and_then(|pkg| pkg.module_type.as_deref());
            match tsconfig {
                Some(ts) => {
                    let (ext, detail) = ts.resolve_specifier_extension(pkg_type);
                    Provenanced::new(ext, ValueSource::Tsconfig(detail))
                }
                None => Provenanced::new(ResolvedExtension::None, ValueSource::Default),
            }
        }
    };

    Ok(resolved)
}

fn resolve_cycles(
    cli: &CliOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Result<Provenanced<CyclePolicy>> {
    if let Some(value) = cli.cycles {
        return Ok(Provenanced::new(value, ValueSource::CliFlag));
    }
    if let Some((path, cfg)) = project_toml
        && let Some(raw) = cfg.cycles.as_deref()
    {
        return Ok(Provenanced::new(CyclePolicy::parse(raw)?, ValueSource::ProjectConfig(path.to_owned())));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(raw) = defaults.cycles.as_deref()
    {
        return Ok(Provenanced::new(CyclePolicy::parse(raw)?, ValueSource::WorkspaceDefaults(path.to_owned())));
    }
    Ok(Provenanced::new(CyclePolicy::Warn, ValueSource::Default))
}

fn resolve_header(
    cli: &CliOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<bool> {
    if let Some(value) = cli.header {
        return Provenanced::new(value, ValueSource::CliFlag);
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.header
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.header
    {
        return Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(true, ValueSource::Default)
}

fn resolve_exclude(
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<Vec<String>> {
    if let Some((path, cfg)) = project_toml
        && let Some(list) = &cfg.exclude
    {
        return Provenanced::new(list.clone(), ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(list) = &defaults.exclude
    {
        return Provenanced::new(list.clone(), ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(Vec::new(), ValueSource::Default)
}

/// Returns `true` when effective configuration precedence opts into `package.json` entry derivation.
#[must_use]
pub fn uses_package_json_entries(project_toml: Option<&FirkinToml>, workspace_defaults: Option<&DefaultsToml>) -> bool {
    match project_toml.and_then(|cfg| cfg.entries.as_ref()) {
        Some(EntriesToml::Map(_)) => false,
        Some(EntriesToml::Mode(mode)) => mode == "package-json",
        None => {
            if let Some(mode) = project_toml.and_then(|cfg| cfg.workspace.as_ref()).and_then(|ws| ws.entries.as_deref())
            {
                mode == "package-json"
            } else if let Some(mode) = workspace_defaults.and_then(|defaults| defaults.entries.as_deref()) {
                mode == "package-json"
            } else {
                false
            }
        }
    }
}

fn resolve_entries(
    project_root: &Utf8Path,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    pkg_json: Option<&PackageJsonInfo>,
    cli: &CliOverrides,
) -> Result<Provenanced<Vec<ResolvedEntry>>> {
    let use_package_json =
        uses_package_json_entries(project_toml.map(|(_, cfg)| cfg), workspace_defaults.map(|(_, d)| d));

    let (mut raw_entries, mut source): (BTreeMap<String, String>, ValueSource) = if let Some((path, cfg)) = project_toml
        && let Some(EntriesToml::Map(entries)) = cfg.entries.as_ref()
        && !entries.is_empty()
    {
        (entries.clone(), ValueSource::ProjectConfig(path.to_owned()))
    } else if use_package_json && let Some(pkg) = pkg_json.filter(|p| !p.exports_entries.is_empty()) {
        let map = pkg.exports_entries.iter().map(|(k, v)| (k.clone(), v.as_str().to_owned())).collect();
        (map, ValueSource::PackageJson(pkg.path.clone()))
    } else {
        (BTreeMap::new(), ValueSource::Default)
    };

    if !cli.entries.is_empty() {
        for (name, path) in &cli.entries {
            raw_entries.insert(name.clone(), path.clone());
        }
        source = ValueSource::CliFlag;
    }

    if raw_entries.is_empty() && !cli.fallback_entries.is_empty() {
        raw_entries = cli.fallback_entries.clone();
        source = ValueSource::Default;
    }

    if raw_entries.is_empty() {
        raw_entries.insert("index".to_owned(), "src/index.ts".to_owned());
        source = ValueSource::Default;
    }

    let mut skip_set: FxHashSet<&str> = FxHashSet::default();
    if let Some((_, cfg)) = project_toml
        && let Some(skips) = &cfg.skip
    {
        for name in skips {
            skip_set.insert(name.as_str());
        }
    }
    for name in &cli.skip {
        skip_set.insert(name.as_str());
    }

    let mut resolved = Vec::with_capacity(raw_entries.len());
    for (name, raw_path) in raw_entries {
        let output_path = validate_entry_path(project_root, &name, &raw_path)?;
        let source_dir = output_path
            .parent()
            .filter(|p| !p.as_str().is_empty())
            .map_or_else(|| project_root.to_owned(), Utf8Path::to_owned);

        let override_cfg = project_toml.and_then(|(_, cfg)| cfg.entry.get(&name));
        let depth = match override_cfg.and_then(|o| o.depth.as_deref()) {
            Some(raw_depth) => DepthMode::parse(raw_depth)?,
            None => DepthMode::Recursive,
        };
        let exclude_dirs = override_cfg.and_then(|o| o.exclude_dirs.clone()).unwrap_or_default();
        let skipped = skip_set.contains(name.as_str());

        resolved.push(ResolvedEntry {
            name,
            output_path,
            source_dir,
            depth,
            exclude_dirs,
            peer_excluded_subtrees: Vec::new(),
            peer_output_paths: Vec::new(),
            skipped,
        });
    }

    compute_peer_boundaries(&mut resolved);

    Ok(Provenanced::new(resolved, source))
}

fn relative_dir(project_root: &Utf8Path, dir: &Utf8Path) -> Option<Utf8PathBuf> {
    let norm_root = normalize_lexical(project_root);
    let norm_dir = normalize_lexical(dir);
    if norm_dir.is_absolute() { norm_dir.strip_prefix(&norm_root).ok().map(Utf8Path::to_owned) } else { Some(norm_dir) }
}

fn collect_exports_entries(
    project_root: &Utf8Path,
    exports: &JsonValue,
    rel_out_dir: Option<&Utf8Path>,
    rel_root_dir: Option<&Utf8Path>,
    entries: &mut BTreeMap<String, Utf8PathBuf>,
    unmapped: &mut Vec<String>,
) {
    match exports {
        JsonValue::String(target) => {
            if let Some(mapped) = map_target_to_source(project_root, target, rel_out_dir, rel_root_dir) {
                entries.insert("index".to_owned(), mapped);
            } else {
                unmapped.push(".".to_owned());
            }
        }
        JsonValue::Object(map) => {
            let is_subpath_map = map.keys().any(|k| k.starts_with('.'));
            if is_subpath_map {
                for (key, val) in map {
                    if key == "./package.json" {
                        continue;
                    }
                    if key.contains('*') {
                        unmapped.push(key.clone());
                        continue;
                    }
                    if let Some(mapped) = map_export_value_to_source(project_root, val, rel_out_dir, rel_root_dir) {
                        entries.insert(export_key_to_entry_name(key), mapped);
                    } else {
                        unmapped.push(key.clone());
                    }
                }
            } else if let Some(mapped) = map_export_value_to_source(project_root, exports, rel_out_dir, rel_root_dir) {
                entries.insert("index".to_owned(), mapped);
            } else {
                unmapped.push(".".to_owned());
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::Array(_) => {
            unmapped.push(".".to_owned());
        }
    }
}

fn export_key_to_entry_name(key: &str) -> String {
    if key == "." { "index".to_owned() } else { key.strip_prefix("./").unwrap_or(key).to_owned() }
}

fn map_export_value_to_source(
    project_root: &Utf8Path,
    value: &JsonValue,
    rel_out_dir: Option<&Utf8Path>,
    rel_root_dir: Option<&Utf8Path>,
) -> Option<Utf8PathBuf> {
    match value {
        JsonValue::String(target) => map_target_to_source(project_root, target, rel_out_dir, rel_root_dir),
        JsonValue::Object(map) => {
            for condition in ["types", "import", "default"] {
                if let Some(nested) = map.get(condition)
                    && let Some(mapped) = map_export_value_to_source(project_root, nested, rel_out_dir, rel_root_dir)
                {
                    return Some(mapped);
                }
            }
            None
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::Array(_) => None,
    }
}

fn strip_built_extension(path: &str) -> Option<(&str, bool)> {
    for ext in [".d.mts", ".d.cts", ".d.ts", ".mjs", ".cjs", ".js"] {
        if let Some(stem) = path.strip_suffix(ext) {
            return Some((stem, false));
        }
    }
    for ext in [".tsx", ".ts"] {
        if let Some(stem) = path.strip_suffix(ext) {
            return Some((stem, true));
        }
    }
    None
}

fn map_target_to_source(
    project_root: &Utf8Path,
    target: &str,
    rel_out_dir: Option<&Utf8Path>,
    rel_root_dir: Option<&Utf8Path>,
) -> Option<Utf8PathBuf> {
    if target.contains('*') {
        return None;
    }

    let target_path = Utf8Path::new(target);
    if target_path.is_absolute() {
        return None;
    }

    let clean = normalize_lexical(target_path);
    if clean.as_str().is_empty() || clean.components().any(|c| c == Utf8Component::ParentDir) {
        return None;
    }

    let (stem, is_ts_source) = strip_built_extension(clean.as_str())?;
    if is_ts_source {
        let full = project_root.join(&clean);
        return (full.is_file() || full.parent().is_some_and(Utf8Path::is_dir)).then_some(full);
    }

    let stem_path = Utf8Path::new(stem);
    let remainder = match rel_out_dir {
        Some(out_dir) if !out_dir.as_str().is_empty() => stem_path.strip_prefix(out_dir).ok()?,
        Some(_) => stem_path,
        None => {
            stem_path.strip_prefix("dist").ok().or_else(|| stem_path.strip_prefix("build").ok()).unwrap_or(stem_path)
        }
    };

    let src_stem = match rel_root_dir {
        Some(root_dir) if !root_dir.as_str().is_empty() => {
            if remainder.starts_with(root_dir) {
                remainder.to_owned()
            } else {
                root_dir.join(remainder)
            }
        }
        Some(_) | None => {
            if remainder.starts_with("src") {
                remainder.to_owned()
            } else {
                Utf8Path::new("src").join(remainder)
            }
        }
    };

    resolve_source_stem(project_root, &src_stem)
}

fn resolve_source_stem(project_root: &Utf8Path, src_stem: &Utf8Path) -> Option<Utf8PathBuf> {
    let script_file = project_root.join(format!("{src_stem}.ts"));
    let component_file = project_root.join(format!("{src_stem}.tsx"));

    match (script_file.is_file(), component_file.is_file()) {
        (true, true) => None,
        (true, false) => Some(script_file),
        (false, true) => Some(component_file),
        (false, false) => {
            let dir_path = project_root.join(src_stem);
            if dir_path.is_dir() {
                let index_script = dir_path.join("index.ts");
                let index_component = dir_path.join("index.tsx");
                match (index_script.is_file(), index_component.is_file()) {
                    (true, true) => None,
                    (true | false, false) => Some(index_script),
                    (false, true) => Some(index_component),
                }
            } else if script_file.parent().is_some_and(Utf8Path::is_dir) {
                Some(script_file)
            } else {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests;
