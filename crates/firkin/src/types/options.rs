//! Option values a project can set, and where each value came from.

use std::fmt;

use camino::Utf8PathBuf;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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

/// Whether a bare `export *` is followed into another package of the workspace.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FollowPolicy {
    /// Never follow: the names are left out and `star.unresolved` reports the specifier.
    #[default]
    Never,
    /// Follow a specifier that resolves to a source file outside every `node_modules` directory.
    Workspace,
}

impl FollowPolicy {
    /// Parses a follow policy string.
    pub fn parse(value: &str) -> Result<Self, crate::error::FirkinError> {
        match value {
            "never" => Ok(Self::Never),
            "workspace" => Ok(Self::Workspace),
            _ => Err(crate::error::FirkinError::InvalidConfigValue {
                key: "follow".to_owned(),
                value: value.to_owned(),
                expected: "never, workspace",
            }),
        }
    }
}

impl fmt::Display for FollowPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Never => f.write_str("never"),
            Self::Workspace => f.write_str("workspace"),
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
