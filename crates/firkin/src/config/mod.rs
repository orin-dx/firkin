//! Configuration loading, validation, schema generation, and precedence resolution.

use std::collections::BTreeMap;

use crate::types::{CyclePolicy, DepthMode, EntriesMode, OverrideSource, SpecifierExtension, TypeFormat};

mod entries;
mod entry_refs;
mod extends;
mod firkin_toml;
mod package_json;
mod settings;

pub use self::entries::uses_package_json_entries;
#[cfg(any(test, feature = "internals"))]
pub use self::entries::validate_entry_path;
pub(crate) use self::entry_refs::check_workspace_skip;
#[cfg(any(test, feature = "internals"))]
pub use self::extends::ExtendedToml;
#[cfg(any(test, feature = "internals"))]
pub use self::firkin_toml::load_explicit_firkin_toml;
pub use self::firkin_toml::{
    CommonSettingsToml, DefaultsToml, FirkinToml, json_schema_string, load_firkin_toml, load_workspace_defaults,
};
#[cfg(any(test, feature = "internals"))]
pub use self::firkin_toml::{EntriesToml, EntryOverrideToml, ExtendsToml, WorkspaceToml, parse_firkin_toml};
pub(crate) use self::firkin_toml::{load_explicit_firkin_toml_reading, load_firkin_toml_reading};
#[cfg(any(test, feature = "internals"))]
pub use self::package_json::read_nearest_package_type;
pub use self::package_json::{PackageJsonInfo, read_package_json};
pub(crate) use self::package_json::{find_nearest_package_json_path, package_json_workspaces_globs};
#[cfg(any(test, feature = "internals"))]
pub use self::settings::resolve_project_settings;
pub(crate) use self::settings::resolve_project_settings_scoped;
pub(crate) use self::settings::{configured_tsconfig, join_configured_tsconfig};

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
    /// Entry names skipped via `--skip` or programmatic `skip`. When set, replaces the project file's `skip`.
    pub skip: Option<Vec<String>>,
}

/// Overrides paired with the scope in which their `skip` names are checked.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScopedOverrides<'a> {
    /// The overrides being applied.
    pub(crate) overrides: &'a ProjectOverrides,
    /// Where each override `skip` name must name an entry.
    pub(crate) skip_scope: SkipScope,
}

/// Where an override `skip` name must name an entry. File `skip` lists and `[entry.<name>]` tables are always
/// checked against their own project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkipScope {
    /// Every name must be an entry of the planned project.
    Project,
    /// A name only has to be an entry of some project in the run; a project without it skips nothing. Workspace
    /// planning sets this and checks the names against the union of entry names.
    Workspace,
}

/// Backwards-compatible alias for [`ProjectOverrides`].
#[cfg(any(test, feature = "internals"))]
pub type CliOverrides = ProjectOverrides;

#[cfg(test)]
mod tests;
