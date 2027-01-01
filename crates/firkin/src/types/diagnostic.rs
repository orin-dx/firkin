//! Diagnostics: level, stable code, message, file and structured fields.

use std::collections::BTreeMap;
use std::fmt;

use camino::Utf8PathBuf;

use super::DiagnosticCode;

/// Severity of a structured diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticLevel {
    /// Fatal for the entry or project; causes exit code 1.
    Error,
    /// Potential problem that does not stop generation.
    Warn,
    /// Informational or derived-setting provenance note.
    Info,
}

impl fmt::Display for DiagnosticLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Error => f.write_str("error"),
            Self::Warn => f.write_str("warn"),
            Self::Info => f.write_str("info"),
        }
    }
}

/// Structured, deterministically sortable diagnostic emitted by any pipeline stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Severity level.
    pub level: DiagnosticLevel,
    /// Stable diagnostic code; [`DiagnosticCode::as_str`] gives the dotted wire form.
    pub code: DiagnosticCode,
    /// Single-sentence message naming cause and fix.
    pub message: String,
    /// Associated file path, when applicable.
    pub file: Option<Utf8PathBuf>,
    /// Ordered structured context fields for machine consumers.
    pub fields: BTreeMap<String, String>,
}

impl Diagnostic {
    /// Creates a new diagnostic with no extra structured fields.
    pub fn new(
        level: DiagnosticLevel,
        code: DiagnosticCode,
        message: impl Into<String>,
        file: Option<Utf8PathBuf>,
    ) -> Self {
        Self { level, code, message: message.into(), file, fields: BTreeMap::new() }
    }

    /// Attaches a structured key-value field and returns `self`.
    #[must_use]
    pub fn with_field(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.fields.insert(key.into(), value.into());
        self
    }

    /// Returns `true` when this diagnostic explains a derived setting (`derived.*`).
    pub fn is_derived_info(&self) -> bool {
        self.level == DiagnosticLevel::Info && self.code.as_str().starts_with("derived.")
    }

    /// Sorts diagnostics deterministically by file path, then code, then message.
    pub fn sort_deterministic(diagnostics: &mut [Self]) {
        diagnostics.sort_by(|a, b| {
            a.file
                .cmp(&b.file)
                .then_with(|| a.code.as_str().cmp(b.code.as_str()))
                .then_with(|| a.message.cmp(&b.message))
        });
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.file {
            Some(file) => write!(f, "[{}] {}: {}", self.level, file, self.message),
            None => write!(f, "[{}] {}", self.level, self.message),
        }
    }
}
