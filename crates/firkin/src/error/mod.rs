//! Error types for firkin.

use camino::Utf8PathBuf;
use thiserror::Error;

use crate::file_io::FileIoError;

/// Unified error type for all firkin operations.
#[derive(Debug, Error)]
#[cfg_attr(feature = "cli", derive(miette::Diagnostic))]
#[non_exhaustive]
pub enum FirkinError {
    /// A filesystem operation failed.
    #[error(transparent)]
    #[cfg_attr(feature = "cli", diagnostic(code(firkin::io)))]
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
    #[error("invalid value `{value}` for `{key}`; expected one of: {expected}")]
    #[cfg_attr(feature = "cli", diagnostic(code(firkin::config::invalid_value)))]
    InvalidConfigValue {
        /// Config key or flag name.
        key: String,
        /// Rejected input value.
        value: String,
        /// Comma-separated list of accepted values.
        expected: &'static str,
    },

    /// An entry output path escapes its project directory.
    #[error("entry `{entry}` path `{path}` escapes project root `{root}`")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(code(firkin::config::entry_escape), help("keep every entry output path inside the project root"))
    )]
    EntryPathEscapesRoot {
        /// Logical entry name.
        entry: String,
        /// Offending output path.
        path: Utf8PathBuf,
        /// Project root boundary.
        root: Utf8PathBuf,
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

    /// A `package.json` could not be parsed.
    #[error("failed to parse package.json at {path}: {reason}")]
    #[cfg_attr(feature = "cli", diagnostic(code(firkin::package_json::parse)))]
    PackageJsonParse {
        /// Path to the package manifest.
        path: Utf8PathBuf,
        /// Underlying JSON parse reason.
        reason: String,
    },

    /// A TypeScript source file failed to parse.
    #[error("parse error in {path}: {messages}")]
    #[cfg_attr(feature = "cli", diagnostic(code(firkin::parse)))]
    Parse {
        /// Path to the source file.
        path: Utf8PathBuf,
        /// Joined parser error messages.
        messages: String,
    },

    /// Target barrel contains hand-written non-barrel statements and overwrite was refused.
    #[error("refusing to overwrite non-barrel file {path}; pass --force or move hand-written code out of the barrel")]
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

    /// Two projects in a workspace target the same barrel output path.
    #[error("workspace output collision at {output}: claimed by both {first_project} and {second_project}")]
    #[cfg_attr(
        feature = "cli",
        diagnostic(code(firkin::workspace::output_collision), help("give each project a distinct barrel output path"))
    )]
    OutputCollision {
        /// Colliding barrel output path.
        output: Utf8PathBuf,
        /// First project root claiming the path.
        first_project: Utf8PathBuf,
        /// Second project root claiming the path.
        second_project: Utf8PathBuf,
    },

    /// A path is not valid UTF-8.
    #[error("non-UTF-8 path encountered: {display}")]
    #[cfg_attr(feature = "cli", diagnostic(code(firkin::path::non_utf8)))]
    NonUtf8Path {
        /// Lossy display representation of the path.
        display: String,
    },
}

/// Convenience result alias using [`FirkinError`].
pub type Result<T> = std::result::Result<T, FirkinError>;

#[cfg(test)]
mod tests;
