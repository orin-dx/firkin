//! Error types for firkin.

use camino::{Utf8Path, Utf8PathBuf};
use thiserror::Error;

use crate::file_io::FileIoError;
use crate::types::ValueSource;

/// Unified error type for all firkin operations.
#[derive(Debug, Error)]
#[cfg_attr(feature = "cli", derive(miette::Diagnostic))]
#[non_exhaustive]
pub enum FirkinError {
    /// A filesystem operation failed.
    #[error(transparent)]
    #[cfg_attr(feature = "cli", diagnostic(code(firkin::io), help("check file permissions and that the path exists")))]
    Io(#[from] FileIoError),

    /// Configuration file failed to parse or validate.
    #[error("invalid configuration in {path}: {detail}")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(code(firkin::config::invalid), help("run `firkin schema` to see the valid firkin.toml schema"))
    )]
    InvalidConfig {
        /// Path to the configuration file.
        path: Utf8PathBuf,
        /// Human-readable validation failure detail.
        detail: String,
    },

    /// An unknown configuration key was encountered.
    #[error("unknown config key `{key}` in {path}{}", suggestion.as_ref().map_or(String::new(), |s| format!("; did you mean `{s}`?")))]
    #[cfg_attr(
        feature = "cli",
        diagnostic(code(firkin::config::unknown_key), help("run `firkin schema` to inspect valid keys"))
    )]
    UnknownConfigKey {
        /// Path to the configuration file.
        path: Utf8PathBuf,
        /// The unrecognized key.
        key: String,
        /// Closest valid key name, if one is close enough.
        suggestion: Option<String>,
    },

    /// An invalid configuration value was supplied.
    #[error("invalid value `{value}` for `{key}`{}; expected one of: {expected}", path.as_ref().map_or(String::new(), |p| format!(" in {p}")))]
    #[cfg_attr(
        feature = "cli",
        diagnostic(
            code(firkin::config::invalid_value),
            help("pass one of the accepted values, or run `firkin schema` to inspect valid options")
        )
    )]
    InvalidConfigValue {
        /// The config file that set the value; `None` for a flag or plugin option.
        path: Option<Utf8PathBuf>,
        /// Config key or flag name.
        key: String,
        /// Rejected input value.
        value: String,
        /// Comma-separated list of accepted values.
        expected: &'static str,
    },

    /// A `firkin.toml` `extends` names a file that does not exist.
    #[error("`extends` in {path} names {target}, which does not exist")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(
            code(firkin::config::extends_missing),
            help("fix the `extends` path; it is relative to the file that declares it")
        )
    )]
    ConfigExtendsMissing {
        /// The file whose `extends` names the target.
        path: Utf8PathBuf,
        /// The missing file, resolved against the declaring file's directory.
        target: Utf8PathBuf,
    },

    /// A `firkin.toml` `extends` chain comes back to a file already in it.
    #[error("`extends` cycle: {}", chain.iter().map(|path| path.as_str()).collect::<Vec<_>>().join(" -> "))]
    #[cfg_attr(
        feature = "cli",
        diagnostic(code(firkin::config::extends_cycle), help("remove one `extends` in the cycle so the chain ends"))
    )]
    ConfigExtendsCycle {
        /// The files of the cycle in `extends` order, the repeated file first and last.
        chain: Vec<Utf8PathBuf>,
    },

    /// A `firkin.toml` `extends` chain holds more files than firkin follows.
    #[error("firkin.toml `extends` chain from {path} holds more than {limit} files")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(
            code(firkin::config::extends_depth),
            help("shorten the `extends` chain; real chains are a handful of files deep")
        )
    )]
    ConfigExtendsDepth {
        /// The project file the chain starts from.
        path: Utf8PathBuf,
        /// Most files one chain may hold.
        limit: usize,
    },

    /// An entry output path escapes its project directory, lexically or through a symlinked directory.
    #[error("{}", escape_message(entry, path, resolved.as_deref(), root))]
    #[cfg_attr(
        feature = "cli",
        diagnostic(code(firkin::config::entry_escape), help("keep every entry output path inside the project root"))
    )]
    EntryPathEscapesRoot {
        /// Logical entry name.
        entry: String,
        /// Offending output path, as configured.
        path: Utf8PathBuf,
        /// Where the path lands once symlinks resolve, when that and not the path itself is what escapes.
        resolved: Option<Utf8PathBuf>,
        /// Project root boundary.
        root: Utf8PathBuf,
    },

    /// A `skip` name or `[entry.<name>]` table names no resolved entry.
    #[error(
        "unknown entry `{name}` in `{}` ({origin}){}; entries are: {}",
        key.location(name),
        suggestion.as_ref().map_or(String::new(), |s| format!("; did you mean `{s}`?")),
        known.join(", ")
    )]
    #[cfg_attr(
        feature = "cli",
        diagnostic(
            code(firkin::config::unknown_entry),
            help("name an entry declared under `[entries]`, or remove the reference; `firkin explain` lists entries")
        )
    )]
    UnknownEntry {
        /// The config key holding the reference.
        key: EntryRefKey,
        /// The name that matched no entry.
        name: String,
        /// Where the reference was set.
        origin: ValueSource,
        /// Closest entry name, if one is close enough.
        suggestion: Option<String>,
        /// Every resolved entry name, sorted.
        known: Vec<String>,
    },

    /// Invalid CLI flag combination or command usage.
    #[error("{message}")]
    #[cfg_attr(feature = "cli", diagnostic(code(firkin::usage), help("run `firkin --help` to inspect command usage")))]
    Usage {
        /// Human-readable usage error description.
        message: String,
    },

    /// A `tsconfig.json` could not be loaded or parsed.
    #[error("failed to load tsconfig at {path}: {reason}")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(code(firkin::tsconfig::load), help("check the tsconfig path and JSONC syntax"))
    )]
    TsconfigLoad {
        /// Path to the tsconfig file.
        path: Utf8PathBuf,
        /// Underlying loader or parser reason.
        reason: String,
    },

    /// A `tsconfig.json` `extends` chain holds more configs than firkin follows.
    #[error("tsconfig `extends` chain from {path} is deeper than {limit} configs")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(
            code(firkin::tsconfig::extends_depth),
            help("shorten the `extends` chain; real chains are a handful of configs deep")
        )
    )]
    TsconfigExtendsDepth {
        /// The chain's first config: the one firkin was asked to load.
        path: Utf8PathBuf,
        /// Most configs one chain may hold.
        limit: usize,
    },

    /// The thread pool that planning runs on could not be started.
    #[error("failed to start the planning thread pool: {source}")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(
            code(firkin::threads),
            help("check the process thread and memory limits (`ulimit -u`, `ulimit -v`)")
        )
    )]
    PlanningThreads {
        /// Underlying thread pool build failure.
        #[source]
        source: rayon::ThreadPoolBuildError,
    },

    /// A `package.json` could not be parsed.
    #[error("failed to parse package.json at {path}: {reason}")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(code(firkin::package_json::parse), help("fix the JSON syntax in package.json"))
    )]
    PackageJsonParse {
        /// Path to the package manifest.
        path: Utf8PathBuf,
        /// Underlying JSON parse reason.
        reason: String,
    },

    /// Target barrel contains hand-written non-barrel statements and overwrite was refused.
    #[error("refusing to overwrite non-barrel file {path}")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(
            code(firkin::write::non_barrel_target),
            help("move hand-written code to a separate module, skip this entry, or re-run with --force")
        )
    )]
    NonBarrelTarget {
        /// Path to the protected file.
        path: Utf8PathBuf,
    },

    /// An entry with no exports would replace an existing barrel that has exports, and overwrite was refused.
    #[error(
        "refusing to replace {path} ({existing_exports} existing exports) with an empty barrel: entry `{entry}` matched no exports"
    )]
    #[cfg_attr(
        feature = "cli",
        diagnostic(
            code(firkin::write::empty_barrel),
            help(
                "the tsconfig file set may match no scanned files (for example a `files`-only tsconfig); run `firkin explain`, or re-run with --force"
            )
        )
    )]
    EmptyBarrel {
        /// Logical entry name.
        entry: String,
        /// Path to the barrel that would be emptied.
        path: Utf8PathBuf,
        /// Number of exports (named and `export *`) in the existing barrel.
        existing_exports: usize,
    },

    /// Two entries, in one project or in two, write the same file.
    #[error(
        "output collision at {output}: claimed by entry `{first_entry}` in {first_project} and entry `{second_entry}` in {second_project}"
    )]
    #[cfg_attr(
        feature = "cli",
        diagnostic(code(firkin::workspace::output_collision), help("give each entry a distinct barrel output path"))
    )]
    OutputCollision {
        /// Colliding barrel output path, as the second entry spells it.
        output: Utf8PathBuf,
        /// Project root of the first entry claiming the path.
        first_project: Utf8PathBuf,
        /// Name of the first entry claiming the path.
        first_entry: String,
        /// Project root of the second entry claiming the path.
        second_project: Utf8PathBuf,
        /// Name of the second entry claiming the path.
        second_entry: String,
    },

    /// A path is not valid UTF-8.
    #[error("non-UTF-8 path encountered: {display}")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(code(firkin::path::non_utf8), help("rename the path using valid UTF-8 characters"))
    )]
    NonUtf8Path {
        /// Lossy display representation of the path.
        display: String,
    },

    /// An interactive setup prompt was cancelled or failed to read terminal input.
    #[error("interactive setup aborted: {detail}")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(
            code(firkin::init::aborted),
            help("re-run `firkin init` in an interactive terminal or pass `--yes` to accept defaults")
        )
    )]
    PromptAborted {
        /// Underlying prompt cancellation or terminal read detail.
        detail: String,
    },
}

/// The config key that referenced an entry name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryRefKey {
    /// A name in the `skip` list.
    Skip,
    /// An `[entry.<name>]` table.
    EntryTable,
}

impl EntryRefKey {
    /// Renders the key as written in `firkin.toml`, for the entry `name`.
    ///
    /// # Examples
    /// ```
    /// # use firkin::error::EntryRefKey;
    /// assert_eq!(EntryRefKey::Skip.location("icons"), "skip");
    /// assert_eq!(EntryRefKey::EntryTable.location("icons"), "[entry.icons]");
    /// ```
    #[must_use]
    pub fn location(self, name: &str) -> String {
        match self {
            Self::Skip => "skip".to_owned(),
            Self::EntryTable => format!("[entry.{name}]"),
        }
    }
}

impl FirkinError {
    /// Returns the stable machine-readable diagnostic code for this error.
    ///
    /// # Examples
    /// ```
    /// # use firkin::FirkinError;
    /// let err = FirkinError::Usage { message: "bad flag".to_owned() };
    /// assert_eq!(err.code(), "firkin::usage");
    /// ```
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Io(_) => "firkin::io",
            Self::InvalidConfig { .. } => "firkin::config::invalid",
            Self::UnknownConfigKey { .. } => "firkin::config::unknown_key",
            Self::InvalidConfigValue { .. } => "firkin::config::invalid_value",
            Self::ConfigExtendsMissing { .. } => "firkin::config::extends_missing",
            Self::ConfigExtendsCycle { .. } => "firkin::config::extends_cycle",
            Self::ConfigExtendsDepth { .. } => "firkin::config::extends_depth",
            Self::EntryPathEscapesRoot { .. } => "firkin::config::entry_escape",
            Self::UnknownEntry { .. } => "firkin::config::unknown_entry",
            Self::Usage { .. } => "firkin::usage",
            Self::TsconfigLoad { .. } => "firkin::tsconfig::load",
            Self::TsconfigExtendsDepth { .. } => "firkin::tsconfig::extends_depth",
            Self::PlanningThreads { .. } => "firkin::threads",
            Self::PackageJsonParse { .. } => "firkin::package_json::parse",
            Self::NonBarrelTarget { .. } => "firkin::write::non_barrel_target",
            Self::EmptyBarrel { .. } => "firkin::write::empty_barrel",
            Self::OutputCollision { .. } => "firkin::workspace::output_collision",
            Self::NonUtf8Path { .. } => "firkin::path::non_utf8",
            Self::PromptAborted { .. } => "firkin::init::aborted",
        }
    }

    /// Returns the actionable recovery hint for this error.
    ///
    /// # Examples
    /// ```
    /// # use firkin::FirkinError;
    /// let err = FirkinError::Usage { message: "bad flag".to_owned() };
    /// assert_eq!(err.help_text(), "run `firkin --help` to inspect command usage");
    /// ```
    #[must_use]
    pub const fn help_text(&self) -> &'static str {
        match self {
            Self::Io(_) => "check file permissions and that the path exists",
            Self::InvalidConfig { .. } => "run `firkin schema` to see the valid firkin.toml schema",
            Self::UnknownConfigKey { .. } => "run `firkin schema` to inspect valid keys",
            Self::InvalidConfigValue { .. } => {
                "pass one of the accepted values, or run `firkin schema` to inspect valid options"
            }
            Self::ConfigExtendsMissing { .. } => "fix the `extends` path; it is relative to the file that declares it",
            Self::ConfigExtendsCycle { .. } => "remove one `extends` in the cycle so the chain ends",
            Self::ConfigExtendsDepth { .. } => "shorten the `extends` chain; real chains are a handful of files deep",
            Self::EntryPathEscapesRoot { .. } => "keep every entry output path inside the project root",
            Self::UnknownEntry { .. } => {
                "name an entry declared under `[entries]`, or remove the reference; `firkin explain` lists entries"
            }
            Self::Usage { .. } => "run `firkin --help` to inspect command usage",
            Self::TsconfigLoad { .. } => "check the tsconfig path and JSONC syntax",
            Self::TsconfigExtendsDepth { .. } => {
                "shorten the `extends` chain; real chains are a handful of configs deep"
            }
            Self::PlanningThreads { .. } => "check the process thread and memory limits (`ulimit -u`, `ulimit -v`)",
            Self::PackageJsonParse { .. } => "fix the JSON syntax in package.json",
            Self::NonBarrelTarget { .. } => {
                "move hand-written code to a separate module, skip this entry, or re-run with --force"
            }
            Self::EmptyBarrel { .. } => {
                "the tsconfig file set may match no scanned files (for example a `files`-only tsconfig); run `firkin explain`, or re-run with --force"
            }
            Self::OutputCollision { .. } => "give each entry a distinct barrel output path",
            Self::NonUtf8Path { .. } => "rename the path using valid UTF-8 characters",
            Self::PromptAborted { .. } => {
                "re-run `firkin init` in an interactive terminal or pass `--yes` to accept defaults"
            }
        }
    }

    /// Returns the process exit code for this error: 2 for configuration and usage errors, 1 otherwise.
    ///
    /// # Examples
    /// ```
    /// # use firkin::FirkinError;
    /// assert_eq!(FirkinError::Usage { message: "bad flag".to_owned() }.exit_code(), 2);
    /// ```
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        if self.is_config_or_usage_error() { 2 } else { 1 }
    }

    /// Returns `true` for configuration and CLI usage errors (exit code 2 / `InvalidArg`).
    ///
    /// # Examples
    /// ```
    /// # use firkin::FirkinError;
    /// let usage = FirkinError::Usage { message: "bad flag".to_owned() };
    /// assert!(usage.is_config_or_usage_error());
    /// ```
    #[must_use]
    pub const fn is_config_or_usage_error(&self) -> bool {
        match self {
            Self::InvalidConfig { .. }
            | Self::UnknownConfigKey { .. }
            | Self::InvalidConfigValue { .. }
            | Self::ConfigExtendsMissing { .. }
            | Self::ConfigExtendsCycle { .. }
            | Self::ConfigExtendsDepth { .. }
            | Self::EntryPathEscapesRoot { .. }
            | Self::UnknownEntry { .. }
            | Self::Usage { .. } => true,
            Self::Io(_)
            | Self::TsconfigLoad { .. }
            | Self::TsconfigExtendsDepth { .. }
            | Self::PlanningThreads { .. }
            | Self::PackageJsonParse { .. }
            | Self::NonBarrelTarget { .. }
            | Self::EmptyBarrel { .. }
            | Self::OutputCollision { .. }
            | Self::NonUtf8Path { .. }
            | Self::PromptAborted { .. } => false,
        }
    }
}

fn escape_message(entry: &str, path: &Utf8Path, resolved: Option<&Utf8Path>, root: &Utf8Path) -> String {
    match resolved {
        Some(resolved) => {
            format!("entry `{entry}` path `{path}` resolves to `{resolved}` outside project root `{root}`")
        }
        None => format!("entry `{entry}` path `{path}` escapes project root `{root}`"),
    }
}

/// Convenience result alias using [`FirkinError`].
pub type Result<T> = std::result::Result<T, FirkinError>;

#[cfg(test)]
mod tests;
