//! `firkin.toml` schema types, parsing with unknown-key and enum-value diagnostics, and JSON Schema export.

use std::collections::BTreeMap;
use std::fs;

use camino::{Utf8Path, Utf8PathBuf};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::extends::{ExtendedToml, load_extends_chain};
use crate::error::{FirkinError, Result};
use crate::file_io::FileIoError;
use crate::types::{CyclePolicy, DepthMode, EntriesMode, SpecifierExtension, TypeFormat};

const JARO_WINKLER_THRESHOLD: f64 = 0.72;

pub(super) const TOP_LEVEL_KEYS: &[&str] = &[
    "extends",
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
    /// `["**/internal/**", "**/_*", "**/_*/**"]` and any inherited list. Lists never merge.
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

/// `extends` in `firkin.toml`: one path or a list of paths.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum ExtendsToml {
    /// One file to inherit settings from.
    One(String),
    /// Files to inherit settings from; a later file overrides an earlier one.
    Many(Vec<String>),
}

impl ExtendsToml {
    /// The paths as written, in declaration order.
    #[must_use]
    pub fn paths(&self) -> &[String] {
        match self {
            Self::One(path) => std::slice::from_ref(path),
            Self::Many(paths) => paths,
        }
    }
}

/// Parsed `firkin.toml` configuration file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct FirkinToml {
    /// `firkin.toml` files whose shared settings this file inherits, each path relative to this file and starting with
    /// `./` or `../`. A later file overrides an earlier one, this file overrides them all, and a list replaces an
    /// inherited list. A file reached through `extends` may set only shared settings and `extends`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<ExtendsToml>,
    /// Shared project settings (`tsconfig`, `type_format`, `strip_internal`, `specifier_extension`,
    /// `cycles`, `header`, `exclude`, and `omit`).
    #[serde(flatten)]
    pub common: CommonSettingsToml,
    /// Entry names owned by another tool and skipped during generation. Each must name an entry; a CLI or
    /// plugin `skip` list replaces this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip: Option<Vec<String>>,
    /// Whether this project is enabled during workspace runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Mapping of logical entry names to project-relative barrel output paths, or `"package-json"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entries: Option<EntriesToml>,
    /// Per-entry scanning overrides keyed by entry name. Each key must name an entry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub entry: BTreeMap<String, EntryOverrideToml>,
    /// Workspace-level behavior settings (`[workspace]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceToml>,
    /// Shared defaults inherited by projects in a workspace (workspace root file only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<DefaultsToml>,
    /// Every file reached through `extends`, base first. [`load_firkin_toml`] fills it; [`parse_firkin_toml`], which
    /// reads no other file, leaves it empty.
    #[serde(skip)]
    #[schemars(skip)]
    pub extended: Vec<ExtendedToml>,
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
            if let Some(mut enum_err) = classify_enum_error(&table) {
                if let FirkinError::InvalidConfigValue { path: file, .. } = &mut enum_err {
                    *file = Some(path.to_owned());
                }
                return Err(enum_err);
            }
            Err(FirkinError::InvalidConfig { path: path.to_owned(), detail: err.to_string() })
        }
    }
}

/// Loads and validates a `firkin.toml` file and its `extends` chain from disk, returning `Ok(None)` when absent.
pub fn load_firkin_toml(path: &Utf8Path) -> Result<Option<FirkinToml>> {
    load_firkin_toml_reading(path, &mut Vec::new())
}

/// [`load_firkin_toml`], pushing to `read` every file reached through `extends` as it is tried, the failing one
/// included.
pub(crate) fn load_firkin_toml_reading(path: &Utf8Path, read: &mut Vec<Utf8PathBuf>) -> Result<Option<FirkinToml>> {
    match fs::read_to_string(path) {
        Ok(content) => with_extends_chain(path, &content, read).map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(FileIoError::read(path, err).into()),
    }
}

/// Loads and validates an explicitly requested `firkin.toml` file and its `extends` chain, failing when it does not
/// exist.
#[cfg(any(test, feature = "internals"))]
pub fn load_explicit_firkin_toml(path: &Utf8Path) -> Result<FirkinToml> {
    load_explicit_firkin_toml_reading(path, &mut Vec::new())
}

/// [`load_explicit_firkin_toml`], pushing to `read` every file reached through `extends` as it is tried.
pub(crate) fn load_explicit_firkin_toml_reading(path: &Utf8Path, read: &mut Vec<Utf8PathBuf>) -> Result<FirkinToml> {
    let content = fs::read_to_string(path).map_err(|err| FileIoError::read(path, err))?;
    with_extends_chain(path, &content, read)
}

fn with_extends_chain(path: &Utf8Path, content: &str, read: &mut Vec<Utf8PathBuf>) -> Result<FirkinToml> {
    let mut config = parse_firkin_toml(path, content)?;
    config.extended = load_extends_chain(path, &config, read)?;
    Ok(config)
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

pub(super) fn find_closest_key<'a>(candidate: &str, allowed: &[&'a str]) -> Option<&'a str> {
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
