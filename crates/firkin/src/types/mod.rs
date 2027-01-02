//! Core domain types shared across all firkin pipeline stages.
//!
//! Core result types intentionally do not implement `serde::Serialize`; wire shapes live in the output layer.

use std::fmt;

use camino::Utf8PathBuf;

mod code;
mod diagnostic;
mod options;
mod plan;

pub use self::code::DiagnosticCode;
pub use self::diagnostic::{Diagnostic, DiagnosticLevel};
pub use self::options::{
    CyclePolicy, DepthMode, EntriesMode, OverrideSource, Provenanced, ResolvedExtension, SpecifierExtension,
    TypeFormat, ValueSource,
};
pub use self::plan::{
    EntryGenerateResult, EntryPlan, EntryVerifyResult, ExcludeReason, FileDecision, FileExports, ProjectPlan,
    ProjectSettings, ResolvedEntry, RunStats,
};
/// Relative path within an entry source directory, always using `/` separators.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelativePath(String);

impl RelativePath {
    /// Creates a normalized relative path using `/` separators and no leading `./`.
    pub fn new(path: impl Into<String>) -> Self {
        let s = path.into().replace('\\', "/");
        let trimmed = s.strip_prefix("./").unwrap_or(&s);
        Self(trimmed.to_owned())
    }

    /// Returns the inner string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for RelativePath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RelativePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Built-in `exclude` patterns: files under an `internal/` directory and `_`-prefixed files or directories.
pub const DEFAULT_EXCLUDE: &[&str] = &["**/internal/**", "**/_*", "**/_*/**"];

/// Whether an exported symbol is a runtime value or a type-only declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExportKind {
    /// Runtime value (function, const, class, enum, namespace).
    Value,
    /// Type-only declaration (type alias, interface, `export type`).
    Type,
}

impl ExportKind {
    /// Merges two export kinds for declaration merging; a value never downgrades to a type.
    #[must_use]
    pub const fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Value, _) | (_, Self::Value) => Self::Value,
            (Self::Type, Self::Type) => Self::Type,
        }
    }
}

/// The binding an export ultimately refers to: the module that declares it and its local name there.
///
/// Two exports with equal origins are the same binding re-exported, never a naming clash.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExportOrigin {
    /// Canonical path of the declaring module.
    pub module: Utf8PathBuf,
    /// Name of the binding inside that module (`"default"` for a default export).
    pub name: String,
}

/// Single exported symbol discovered in a TypeScript module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportItem {
    /// Exported symbol identifier (or `"default"`).
    pub name: String,
    /// Value or type classification.
    pub kind: ExportKind,
    /// Declaring binding, when it could be resolved to a file.
    pub origin: Option<ExportOrigin>,
}

/// One name a generated barrel re-exports, with the member file it re-exports it from.
///
/// Importing `name` from `file` gives the same binding as importing it from the barrel, because the barrel's own
/// export statement for `name` names `file`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BarrelExport {
    /// Exported name, as the barrel and `file` both export it.
    pub name: String,
    /// Value or type classification of the re-export.
    pub kind: ExportKind,
    /// Canonical absolute path of the member file the barrel re-exports `name` from.
    pub file: Utf8PathBuf,
}

/// Why an export a member file declares is left out of the barrel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OmitReason {
    /// A member file's `export default`, which a barrel never lifts.
    DefaultExport,
    /// Tagged `@internal` while `strip_internal` is on.
    Internal,
    /// Named in the `omit` setting.
    Configured,
    /// An `export *` of the entry's own barrel, which would re-export the barrel's own output.
    OwnBarrel,
    /// A re-export whose only route comes back around an `export *` cycle, so no file declares the name.
    StarCycle,
}

impl fmt::Display for OmitReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DefaultExport => f.write_str("export default"),
            Self::Internal => f.write_str("@internal"),
            Self::Configured => f.write_str("omit"),
            Self::OwnBarrel => f.write_str("own barrel"),
            Self::StarCycle => f.write_str("export * cycle"),
        }
    }
}

#[cfg(test)]
mod tests;
