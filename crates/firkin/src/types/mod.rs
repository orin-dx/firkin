//! Core domain types shared across all firkin pipeline stages.
//!
//! Core result types intentionally do not implement `serde::Serialize`; wire shapes live in the output layer.

use std::fmt;

mod diagnostic;
mod options;
mod plan;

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

/// Single exported symbol discovered in a TypeScript module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportItem {
    /// Exported symbol identifier (or `"default"`).
    pub name: String,
    /// Value or type classification.
    pub kind: ExportKind,
}

#[cfg(test)]
mod tests;
