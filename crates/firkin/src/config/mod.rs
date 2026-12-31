//! Configuration loading, validation, schema generation, and precedence resolution.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use rustc_hash::FxHashSet;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::analyzer::declares_own_exports;
use crate::error::{FirkinError, Result};
use crate::file_io::{FileIoError, normalize_lexical};
use crate::scanner::compute_peer_boundaries;
use crate::tsconfig::LoadedTsconfig;
use crate::types::{
    CyclePolicy, DEFAULT_EXCLUDE, DepthMode, EntriesMode, OverrideSource, ProjectSettings, Provenanced, ResolvedEntry,
    ResolvedExtension, SpecifierExtension, TypeFormat, ValueSource,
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
    "omit",
    "skip",
    "enabled",
    "entries",
    "entry",
    "workspace",
    "defaults",
];

const DEFAULTS_KEYS: &[&str] = &[
    "tsconfig",
    "type_format",
    "strip_internal",
    "specifier_extension",
    "cycles",
    "header",
    "exclude",
    "omit",
    "entries",
];

const WORKSPACE_KEYS: &[&str] = &["entries"];

const ENTRY_OVERRIDE_KEYS: &[&str] = &["depth", "exclude_dirs"];

/// Settings shared between top-level `firkin.toml` and `[defaults]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct CommonSettingsToml {
    /// Path to the `tsconfig.json` file relative to the project root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tsconfig: Option<String>,
    /// Output syntax for type re-exports (`declaration` or `modifier`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_format: Option<TypeFormat>,
    /// Whether `@internal` exports are left out of barrels (default `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strip_internal: Option<bool>,
    /// Specifier extension mode (`auto`, `none`, `js`, or `ts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specifier_extension: Option<SpecifierExtension>,
    /// Severity policy for barrel-induced cycles (`warn`, `error`, or `off`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycles: Option<CyclePolicy>,
    /// Whether generated barrels include the leading header comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<bool>,
    /// Project-relative glob patterns excluded from scanning; replaces the default
    /// `["**/internal/**", "**/_*", "**/_*/**"]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,
    /// Export names left out of every barrel in the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omit: Option<Vec<String>>,
}

/// Entry configuration under `entries` in `firkin.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum EntriesToml {
    /// Entry discovery mode (`"config"` or `"package-json"`).
    Mode(EntriesMode),
    /// Explicit mapping of logical entry names to project-relative barrel output paths.
    Map(BTreeMap<String, String>),
}

/// Workspace-level settings under `[workspace]` in `firkin.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct WorkspaceToml {
    /// Entry discovery mode (`"config"` or `"package-json"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries: Option<EntriesMode>,
}

/// Parsed `firkin.toml` configuration file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct FirkinToml {
    /// Shared project settings (`tsconfig`, `type_format`, `strip_internal`, `specifier_extension`,
    /// `cycles`, `header`, `exclude`, and `omit`).
    #[serde(flatten)]
    pub common: CommonSettingsToml,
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
            Some(EntriesToml::Mode(mode)) => *mode == EntriesMode::PackageJson,
            None => false,
        }
    }
}

/// Per-entry configuration under `[entry.<name>]` in `firkin.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct EntryOverrideToml {
    /// Directory scanning depth mode (`recursive`, `shallow`, or `directory-modules`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<DepthMode>,
    /// Directory names excluded by component match at any depth.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_dirs: Option<Vec<String>>,
}

/// Shared workspace defaults under `[defaults]` in the workspace root `firkin.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct DefaultsToml {
    /// Shared settings inherited by every member project in the workspace.
    #[serde(flatten)]
    pub common: CommonSettingsToml,
    /// Default entry discovery mode (`"config"` or `"package-json"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries: Option<EntriesMode>,
}

/// Extracted metadata and reverse-mapped entry points from a `package.json` manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageJsonInfo {
    /// Path to the `package.json` file.
    pub path: Utf8PathBuf,
    /// Package `name` field, if present.
    pub name: Option<String>,
    /// Package `type` field (`"module"` or `"commonjs"`), if present.
    pub module_type: Option<String>,
    /// Whether the manifest declares a non-null `exports` field.
    pub has_exports: bool,
    /// Whether the manifest declares a non-empty `workspaces` definition.
    pub has_workspaces: bool,
    /// Entry paths reverse-mapped back to source `.ts`/`.tsx` files.
    pub exports_entries: BTreeMap<String, Utf8PathBuf>,
    /// Mapped entry names whose source file declares its own exports, so it is a module rather than a barrel.
    pub module_entries: BTreeSet<String>,
    /// Export keys that could not be mapped unambiguously to a source file.
    pub unmapped_exports: Vec<String>,
    /// Wildcard subpath export keys (`./utils/*`), which expose files directly and have no barrel.
    pub wildcard_exports: Vec<String>,
    /// Whether `sideEffects` is explicitly set to `false`.
    pub side_effects_false: bool,
}

/// In-memory per-entry scanning override supplied via CLI or programmatic options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryOverride {
    /// Directory scanning depth mode.
    pub depth: Option<DepthMode>,
    /// Directory names excluded by component match at any depth.
    pub exclude_dirs: Option<Vec<String>>,
}

/// In-memory overrides applied at the highest configuration precedence (CLI flags or programmatic API).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectOverrides {
    /// Origin of these overrides for `explain` provenance reporting.
    pub source: OverrideSource,
    /// Explicit `tsconfig.json` path override.
    pub tsconfig: Option<String>,
    /// Output syntax for type re-exports.
    pub type_format: Option<TypeFormat>,
    /// Whether `@internal` exports are left out of barrels.
    pub strip_internal: Option<bool>,
    /// Specifier extension mode.
    pub specifier_extension: Option<SpecifierExtension>,
    /// Cycle diagnostic policy.
    pub cycles: Option<CyclePolicy>,
    /// Whether generated barrels include the header comment.
    pub header: Option<bool>,
    /// Project-relative glob patterns overriding `exclude`.
    pub exclude: Option<Vec<String>>,
    /// Export names overriding `omit`.
    pub omit: Option<Vec<String>>,
    /// Entry discovery mode override (`config` or `package-json`).
    pub entries_mode: Option<EntriesMode>,
    /// Explicit project enable/disable override.
    pub enabled: Option<bool>,
    /// Entry definitions supplied via `--entry` or programmatic `entries`, adding to or overriding configured entries.
    pub entries: BTreeMap<String, String>,
    /// Low-precedence fallback entries (for example from a bundler plugin) used only when neither
    /// `entries`, `firkin.toml` `[entries]`, nor opted-in `package.json` exports declare entries.
    pub fallback_entries: BTreeMap<String, String>,
    /// Per-entry scanning overrides keyed by entry name.
    pub entry: BTreeMap<String, EntryOverride>,
    /// Entry names skipped via `--skip` or programmatic `skip`.
    pub skip: Vec<String>,
}

/// Backwards-compatible alias for [`ProjectOverrides`].
pub type CliOverrides = ProjectOverrides;

/// Parses and validates a `firkin.toml` string, rejecting unknown keys and invalid enum values.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::config::parse_firkin_toml;
/// # use firkin::types::TypeFormat;
/// let cfg = parse_firkin_toml(Utf8Path::new("firkin.toml"), "type_format = \"modifier\"\n")?;
/// assert_eq!(cfg.common.type_format, Some(TypeFormat::Modifier));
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

    match toml::Value::Table(table.clone()).try_into::<FirkinToml>() {
        Ok(config) => Ok(config),
        Err(err) => {
            if let Some(enum_err) = classify_enum_error(&table) {
                return Err(enum_err);
            }
            Err(FirkinError::InvalidConfig { path: path.to_owned(), detail: err.to_string() })
        }
    }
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

/// Extracts workspace member glob patterns from a parsed `package.json` JSON value.
///
/// Accepts either a non-empty array of strings (`"workspaces": ["packages/*"]`) or a Yarn-style
/// object (`"workspaces": { "packages": ["packages/*"] }`). Rejects `false`, `[]`, `{}`, and `null`.
pub(crate) fn package_json_workspaces_globs(value: &JsonValue) -> Option<Vec<String>> {
    let workspaces = value.as_object()?.get("workspaces")?;
    let array = match workspaces {
        JsonValue::Array(items) => items,
        JsonValue::Object(map) => map.get("packages")?.as_array()?,
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => return None,
    };
    let patterns: Vec<String> = array
        .iter()
        .filter_map(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    (!patterns.is_empty()).then_some(patterns)
}

/// Walks `start_dir` and its ancestors to find the nearest existing `package.json` and returns its
/// `"type"` field (`"module"` or `"commonjs"`), stopping at the first `package.json` encountered
/// even when `"type"` is omitted (matching Node.js and `tsc` ESM boundary semantics).
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::config::read_nearest_package_type;
/// assert_eq!(read_nearest_package_type(Utf8Path::new("/nonexistent/dir")), None);
/// ```
#[must_use]
pub fn read_nearest_package_type(start_dir: &Utf8Path) -> Option<String> {
    find_nearest_package_json_path(start_dir).and_then(|path| {
        let content = fs::read_to_string(&path).ok()?;
        let value: JsonValue = serde_json::from_str(&content).ok()?;
        value
            .as_object()?
            .get("type")
            .and_then(JsonValue::as_str)
            .filter(|t| *t == "module" || *t == "commonjs")
            .map(ToOwned::to_owned)
    })
}

/// Finds the nearest existing `package.json` walking upward from `start_dir`.
pub(crate) fn find_nearest_package_json_path(start_dir: &Utf8Path) -> Option<Utf8PathBuf> {
    for dir in start_dir.ancestors() {
        let candidate = dir.join("package.json");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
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
    let has_workspaces = package_json_workspaces_globs(&value).is_some();
    let side_effects_false = obj.get("sideEffects").and_then(JsonValue::as_bool) == Some(false);

    let rel_out_dir = out_dir.and_then(|dir| relative_dir(project_root, dir));
    let rel_root_dir = root_dir.and_then(|dir| relative_dir(project_root, dir));

    let mut exports_entries = BTreeMap::new();
    let mut unmapped_exports = Vec::new();
    let exports = obj.get("exports").filter(|v| !v.is_null());

    if let Some(exports) = exports {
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
        .or_else(|| obj.get("types").and_then(JsonValue::as_str).map(|s| ("types", s)))
        .or_else(|| obj.get("typings").and_then(JsonValue::as_str).map(|s| ("typings", s)))
    {
        if let Some(mapped) =
            map_target_to_source(project_root, target, rel_out_dir.as_deref(), rel_root_dir.as_deref())
        {
            exports_entries.insert("index".to_owned(), mapped);
        } else {
            unmapped_exports.push(field.to_owned());
        }
    }

    // A wildcard subpath exposes files directly, so it is reported apart from targets that failed to map.
    let (mut wildcard_exports, mut unmapped_exports): (Vec<String>, Vec<String>) =
        unmapped_exports.into_iter().partition(|key| key.contains('*'));
    unmapped_exports.sort();
    unmapped_exports.dedup();
    wildcard_exports.sort();
    wildcard_exports.dedup();

    let mut module_entries = BTreeSet::new();
    for (name, source) in &exports_entries {
        match fs::read_to_string(source) {
            Ok(content) => {
                if declares_own_exports(&content, source) {
                    module_entries.insert(name.clone());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(FileIoError::read(source, err).into()),
        }
    }

    Ok(Some(PackageJsonInfo {
        path,
        name,
        module_type,
        has_exports: exports.is_some(),
        has_workspaces,
        exports_entries,
        module_entries,
        unmapped_exports,
        wildcard_exports,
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

/// Resolves effective [`ProjectSettings`] with full provenance across overrides, project config,
/// workspace defaults, `tsconfig.json`, `package.json`, and built-in defaults.
pub fn resolve_project_settings(
    project_root: &Utf8Path,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    tsconfig: Option<&LoadedTsconfig>,
    pkg_json: Option<&PackageJsonInfo>,
    overrides: &ProjectOverrides,
) -> Result<ProjectSettings> {
    let type_format = resolve_type_format(overrides, project_toml, workspace_defaults);
    let strip_internal = resolve_strip_internal(overrides, project_toml, workspace_defaults);
    let specifier_extension =
        resolve_specifier_extension(project_root, overrides, project_toml, workspace_defaults, tsconfig, pkg_json);
    let cycles = resolve_cycles(overrides, project_toml, workspace_defaults);
    let header = resolve_header(overrides, project_toml, workspace_defaults);
    let exclude = resolve_exclude(overrides, project_toml, workspace_defaults);
    let omit = resolve_omit(overrides, project_toml, workspace_defaults);
    let entries = resolve_entries(project_root, project_toml, workspace_defaults, pkg_json, overrides)?;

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
        omit,
        entries,
    })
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

/// Inspects a raw TOML table only after typed deserialization fails so invalid enum strings
/// surface crisp [`FirkinError::InvalidConfigValue`] diagnostics with the accepted values.
fn classify_enum_error(table: &toml::Table) -> Option<FirkinError> {
    if let Some(err) = classify_common_enum_error(table) {
        return Some(err);
    }
    if let Some(mode) = table.get("entries").and_then(toml::Value::as_str)
        && let Err(err) = EntriesMode::parse_for_key("entries", mode)
    {
        return Some(err);
    }
    if let Some(workspace) = table.get("workspace").and_then(toml::Value::as_table)
        && let Some(mode) = workspace.get("entries").and_then(toml::Value::as_str)
        && let Err(err) = EntriesMode::parse_for_key("workspace.entries", mode)
    {
        return Some(err);
    }
    if let Some(defaults) = table.get("defaults").and_then(toml::Value::as_table) {
        if let Some(err) = classify_common_enum_error(defaults) {
            return Some(err);
        }
        if let Some(mode) = defaults.get("entries").and_then(toml::Value::as_str)
            && let Err(err) = EntriesMode::parse_for_key("defaults.entries", mode)
        {
            return Some(err);
        }
    }
    if let Some(entries) = table.get("entry").and_then(toml::Value::as_table) {
        for entry_val in entries.values() {
            if let Some(entry_table) = entry_val.as_table()
                && let Some(depth) = entry_table.get("depth").and_then(toml::Value::as_str)
                && let Err(err) = DepthMode::parse(depth)
            {
                return Some(err);
            }
        }
    }
    None
}

fn classify_common_enum_error(table: &toml::Table) -> Option<FirkinError> {
    if let Some(value) = table.get("type_format").and_then(toml::Value::as_str)
        && let Err(err) = TypeFormat::parse(value)
    {
        return Some(err);
    }
    if let Some(value) = table.get("specifier_extension").and_then(toml::Value::as_str)
        && let Err(err) = SpecifierExtension::parse(value)
    {
        return Some(err);
    }
    if let Some(value) = table.get("cycles").and_then(toml::Value::as_str)
        && let Err(err) = CyclePolicy::parse(value)
    {
        return Some(err);
    }
    None
}

fn resolve_type_format(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<TypeFormat> {
    if let Some(value) = overrides.type_format {
        return Provenanced::new(value, overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.type_format
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.type_format
    {
        return Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(TypeFormat::Declaration, ValueSource::Default)
}

fn resolve_strip_internal(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<bool> {
    if let Some(value) = overrides.strip_internal {
        return Provenanced::new(value, overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.strip_internal
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.strip_internal
    {
        return Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    // tsconfig `stripInternal` only controls `.d.ts` emit; the `@internal` tag itself states the export is not public.
    Provenanced::new(true, ValueSource::Default)
}

fn resolve_specifier_extension(
    project_root: &Utf8Path,
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    tsconfig: Option<&LoadedTsconfig>,
    pkg_json: Option<&PackageJsonInfo>,
) -> Provenanced<ResolvedExtension> {
    let (configured, source) = if let Some(value) = overrides.specifier_extension {
        (value, overrides.source.value_source())
    } else if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.specifier_extension
    {
        (value, ValueSource::ProjectConfig(path.to_owned()))
    } else if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.specifier_extension
    {
        (value, ValueSource::WorkspaceDefaults(path.to_owned()))
    } else {
        (SpecifierExtension::Auto, ValueSource::Default)
    };

    match configured {
        SpecifierExtension::None => Provenanced::new(ResolvedExtension::None, source),
        SpecifierExtension::Js => Provenanced::new(ResolvedExtension::Js, source),
        SpecifierExtension::Ts => Provenanced::new(ResolvedExtension::Ts, source),
        SpecifierExtension::Auto => {
            let ancestor_pkg_type = if pkg_json.is_none() { read_nearest_package_type(project_root) } else { None };
            let pkg_type = pkg_json.map_or(ancestor_pkg_type.as_deref(), |pkg| pkg.module_type.as_deref());
            match tsconfig {
                Some(ts) => {
                    let (ext, detail) = ts.resolve_specifier_extension(pkg_type);
                    Provenanced::new(ext, ValueSource::Tsconfig(detail))
                }
                None => Provenanced::new(ResolvedExtension::None, ValueSource::Default),
            }
        }
    }
}

fn resolve_cycles(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<CyclePolicy> {
    if let Some(value) = overrides.cycles {
        return Provenanced::new(value, overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.cycles
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.cycles
    {
        return Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(CyclePolicy::Warn, ValueSource::Default)
}

fn resolve_header(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<bool> {
    if let Some(value) = overrides.header {
        return Provenanced::new(value, overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.header
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.header
    {
        return Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(true, ValueSource::Default)
}

fn resolve_exclude(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<Vec<String>> {
    if let Some(list) = &overrides.exclude {
        return Provenanced::new(list.clone(), overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(list) = &cfg.common.exclude
    {
        return Provenanced::new(list.clone(), ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(list) = &defaults.common.exclude
    {
        return Provenanced::new(list.clone(), ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(DEFAULT_EXCLUDE.iter().map(|pattern| (*pattern).to_owned()).collect(), ValueSource::Default)
}

fn resolve_omit(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<Vec<String>> {
    if let Some(list) = &overrides.omit {
        return Provenanced::new(list.clone(), overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(list) = &cfg.common.omit
    {
        return Provenanced::new(list.clone(), ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(list) = &defaults.common.omit
    {
        return Provenanced::new(list.clone(), ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(Vec::new(), ValueSource::Default)
}

/// Returns `true` when entries are derived from `package.json`: an explicit `package-json` mode, or no mode at all
/// for a manifest with an `exports` field.
///
/// Explicit `[entries]` maps in `firkin.toml` always take precedence over `entries_mode` so setting
/// `workspace.entries = "package-json"` never overwrites an explicit `[entries]` table.
#[must_use]
pub fn uses_package_json_entries(
    project_toml: Option<&FirkinToml>,
    workspace_defaults: Option<&DefaultsToml>,
    override_entries_mode: Option<EntriesMode>,
    pkg_json: Option<&PackageJsonInfo>,
) -> bool {
    if let Some(EntriesToml::Map(entries)) = project_toml.and_then(|cfg| cfg.entries.as_ref())
        && !entries.is_empty()
    {
        return false;
    }
    if let Some(mode) = override_entries_mode {
        return mode == EntriesMode::PackageJson;
    }
    if let Some(EntriesToml::Mode(mode)) = project_toml.and_then(|cfg| cfg.entries.as_ref()) {
        return *mode == EntriesMode::PackageJson;
    }
    if let Some(mode) = project_toml.and_then(|cfg| cfg.workspace.as_ref()).and_then(|ws| ws.entries) {
        return mode == EntriesMode::PackageJson;
    }
    if let Some(mode) = workspace_defaults.and_then(|defaults| defaults.entries) {
        return mode == EntriesMode::PackageJson;
    }
    pkg_json.is_some_and(|pkg| pkg.has_exports)
}

fn resolve_entries(
    project_root: &Utf8Path,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    pkg_json: Option<&PackageJsonInfo>,
    overrides: &ProjectOverrides,
) -> Result<Provenanced<Vec<ResolvedEntry>>> {
    let project_cfg = project_toml.map(|(_, cfg)| cfg);
    let defaults_cfg = workspace_defaults.map(|(_, d)| d);
    // Explicit override entries replace the entries a manifest's `exports` would imply, unless package.json entries
    // were asked for by mode, in which case the overrides are added on top.
    let use_package_json = uses_package_json_entries(project_cfg, defaults_cfg, overrides.entries_mode, pkg_json)
        && (overrides.entries.is_empty()
            || uses_package_json_entries(project_cfg, defaults_cfg, overrides.entries_mode, None));

    let mut only_modules = false;
    let (mut raw_entries, mut source): (BTreeMap<String, String>, ValueSource) = if let Some((path, cfg)) = project_toml
        && let Some(EntriesToml::Map(entries)) = cfg.entries.as_ref()
        && !entries.is_empty()
    {
        (entries.clone(), ValueSource::ProjectConfig(path.to_owned()))
    } else if use_package_json && let Some(pkg) = pkg_json.filter(|p| !p.exports_entries.is_empty()) {
        // A subpath that maps to an implementation module is published as written: it is not a barrel and has no
        // territory, so it stays an ordinary member file of whichever barrel contains it.
        let map: BTreeMap<String, String> = pkg
            .exports_entries
            .iter()
            .filter(|(name, _)| !pkg.module_entries.contains(*name))
            .map(|(k, v)| (k.clone(), v.as_str().to_owned()))
            .collect();
        only_modules = map.is_empty();
        (map, ValueSource::PackageJson(pkg.path.clone()))
    } else {
        (BTreeMap::new(), ValueSource::Default)
    };

    if !overrides.entries.is_empty() {
        for (name, path) in &overrides.entries {
            raw_entries.insert(name.clone(), path.clone());
        }
        source = overrides.source.value_source();
    }

    if raw_entries.is_empty() && !overrides.fallback_entries.is_empty() && !only_modules {
        raw_entries = overrides.fallback_entries.clone();
        source = ValueSource::Default;
    }

    if raw_entries.is_empty() && !only_modules {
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
    for name in &overrides.skip {
        skip_set.insert(name.as_str());
    }

    let mut resolved = Vec::with_capacity(raw_entries.len());
    for (name, raw_path) in raw_entries {
        let output_path = validate_entry_path(project_root, &name, &raw_path)?;
        let source_dir = output_path
            .parent()
            .filter(|p| !p.as_str().is_empty())
            .map_or_else(|| project_root.to_owned(), Utf8Path::to_owned);

        let toml_override = project_toml.and_then(|(_, cfg)| cfg.entry.get(&name));
        let mem_override = overrides.entry.get(&name);
        let depth = mem_override
            .and_then(|o| o.depth)
            .or_else(|| toml_override.and_then(|o| o.depth))
            .unwrap_or(DepthMode::Recursive);
        let exclude_dirs = mem_override
            .and_then(|o| o.exclude_dirs.clone())
            .or_else(|| toml_override.and_then(|o| o.exclude_dirs.clone()))
            .unwrap_or_default();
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
                    // `./package.json` is metadata, and a `null` target is an exclusion: neither is a subpath to map.
                    if key == "./package.json" || is_excluded_export(val) {
                        continue;
                    }
                    if key.contains('*') {
                        unmapped.push(key.clone());
                        continue;
                    }
                    if let Some(mapped) = map_export_value_to_source(project_root, val, rel_out_dir, rel_root_dir) {
                        insert_export_entry(entries, export_key_to_entry_name(key), mapped);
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

/// Adds a derived entry unless another subpath already maps to the same source, as `"."` and `"./index.js"` aliases
/// do: one barrel is written once, under the shorter entry name.
fn insert_export_entry(entries: &mut BTreeMap<String, Utf8PathBuf>, name: String, source: Utf8PathBuf) {
    let existing = entries.iter().find(|(_, path)| **path == source).map(|(existing, _)| existing.clone());
    match existing {
        Some(existing) if (existing.len(), existing.as_str()) <= (name.len(), name.as_str()) => {}
        Some(existing) => {
            entries.remove(&existing);
            entries.insert(name, source);
        }
        None => {
            entries.insert(name, source);
        }
    }
}

/// Whether an `exports` value hides its subpath: `null`, or conditions that are all `null`, as Node and tsc read it.
fn is_excluded_export(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null => true,
        JsonValue::Object(map) => !map.is_empty() && map.values().all(is_excluded_export),
        JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) | JsonValue::Array(_) => false,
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
            // `types`, `import` and `default` point closest to the source; any other condition (`require`, `node`,
            // a custom one) still names a file Node resolves, so it is tried next, in key order.
            let preferred = ["types", "import", "default"];
            let others = map.iter().filter(|(condition, _)| !preferred.contains(&condition.as_str()));
            preferred
                .iter()
                .filter_map(|condition| map.get(*condition))
                .chain(others.map(|(_, nested)| nested))
                .find_map(|nested| map_export_value_to_source(project_root, nested, rel_out_dir, rel_root_dir))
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
