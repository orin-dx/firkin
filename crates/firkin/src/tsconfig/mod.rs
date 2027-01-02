//! TypeScript configuration loading, inheritance resolution, and file-set matching.

use camino::Utf8PathBuf;
use globset::GlobSet;

use crate::types::Diagnostic;

mod extends_depth;
mod file_set;
mod inherit;
mod load;
mod specifier;

pub(crate) use self::extends_depth::extends_chain_files;
use self::file_set::SymlinkRemap;
#[cfg(any(test, feature = "internals"))]
pub use self::load::build_resolver;
pub use self::load::{find_nearest_tsconfig, load_tsconfig};

const CONFIG_DIR_VAR: &str = "${configDir}";

/// Resolved TypeScript configuration and compiled file-set matchers for a project.
#[derive(Debug, Clone)]
#[cfg_attr(
    not(any(test, feature = "internals")),
    allow(dead_code, reason = "settings the pipeline does not read yet are kept for `tsc --showConfig` comparison")
)]
pub struct LoadedTsconfig {
    /// Absolute path to the loaded `tsconfig.json` file.
    pub path: Utf8PathBuf,
    /// Directory containing the loaded `tsconfig.json` file.
    pub directory: Utf8PathBuf,
    /// Transitive `extends` targets resolved by `oxc_resolver`.
    pub extended_paths: Vec<Utf8PathBuf>,
    /// `extends` targets at any depth missing from [`Self::extended_paths`] because `oxc_resolver` could not load
    /// them, such as a file that does not exist yet, sorted. Creating or fixing one changes the config, so each is a
    /// plan input.
    pub(crate) unloaded_extends: Vec<Utf8PathBuf>,
    /// Transitive project `references` tsconfig paths resolved by `oxc_resolver`.
    pub referenced_paths: Vec<Utf8PathBuf>,
    /// Effective `compilerOptions.stripInternal` setting.
    pub strip_internal: Option<bool>,
    /// Effective `compilerOptions.moduleResolution` setting.
    pub module_resolution: Option<String>,
    /// Effective `compilerOptions.module` setting.
    pub module: Option<String>,
    /// Effective `compilerOptions.allowImportingTsExtensions` setting.
    pub allow_importing_ts_extensions: Option<bool>,
    /// Effective `compilerOptions.rewriteRelativeImportExtensions` setting.
    pub rewrite_relative_import_extensions: Option<bool>,
    /// Effective `compilerOptions.allowJs` setting.
    pub allow_js: Option<bool>,
    /// Effective `compilerOptions.outDir` directory, resolved to an absolute path.
    pub out_dir: Option<Utf8PathBuf>,
    /// Effective `compilerOptions.declarationDir` directory, resolved to an absolute path.
    pub declaration_dir: Option<Utf8PathBuf>,
    /// Effective `compilerOptions.rootDir` directory, defaulting to [`Self::directory`].
    pub root_dir: Option<Utf8PathBuf>,
    /// Configured `contentMappers` entries, if any.
    pub content_mappers: Vec<String>,
    /// Whether the config (or its `extends` chain) sets `files` or `include`.
    pub has_files_or_include: bool,
    /// Diagnostics produced while loading and inspecting the configuration.
    pub diagnostics: Vec<Diagnostic>,

    files: Option<Vec<Utf8PathBuf>>,
    include_globs: Option<GlobSet>,
    exclude_globs: Option<GlobSet>,
    default_exclude_dirs: Vec<Utf8PathBuf>,
    symlink_remap: Option<SymlinkRemap>,
    case_insensitive: bool,
}

#[cfg(test)]
mod tests;
