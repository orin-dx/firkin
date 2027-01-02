//! Wire types and output rendering for text, JSON, and TOON (`michi-core`) formats.
//!
//! Core result types deliberately do not derive `Serialize`; all wire serialization lives here,
//! projecting through [`crate::report`].

use michi::toon::Value as ToonValue;
use michi::{AgentResponse, DomainError, ErrorCode, OutputFormat as MichiFormat, TruncationOutcome, truncate_by_count};

use crate::error::{FirkinError, Result};
use crate::report::ReportDiagnostic;
use crate::types::DiagnosticLevel;

mod explain;
mod generate;
mod verify;
mod wire;

pub use self::explain::{render_explain, render_explain_workspace};
pub use self::generate::render_generate;
pub use self::verify::render_verify;
use self::wire::{WireError, WireErrorEnvelope, to_pretty_json};

/// Default maximum list rows rendered before truncating with a counted hint.
pub const DEFAULT_ROW_CAP: usize = 50;

/// User-facing output format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
pub enum RenderFormat {
    /// Compact human-readable terminal text.
    #[default]
    Text,
    /// Stable camelCase JSON for scripts and tooling.
    Json,
    /// Token-efficient TOON document rendered via `michi-core` for coding agents.
    Toon,
}

impl RenderFormat {
    /// Parses a format string (`text`, `json`, `toon`).
    #[cfg(any(test, feature = "internals"))]
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "text" => Ok(Self::Text),
            "json" => Ok(Self::Json),
            "toon" => Ok(Self::Toon),
            _ => Err(FirkinError::InvalidConfigValue {
                path: None,
                key: "format".to_owned(),
                value: value.to_owned(),
                expected: "text, json, toon",
            }),
        }
    }
}

/// Rendering options shared across commands.
#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    /// Target format.
    pub format: RenderFormat,
    /// Include auto-detected setting diagnostics and telemetry.
    pub verbose: bool,
    /// Print errors only in text mode.
    pub quiet: bool,
    /// Maximum rows shown before truncating with a counted hint.
    pub limit: usize,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self { format: RenderFormat::Text, verbose: false, quiet: false, limit: DEFAULT_ROW_CAP }
    }
}

/// Counted truncation slice shared across text and TOON renderers.
struct ListWindow<T> {
    outcome: TruncationOutcome<T>,
    items_returned: usize,
    items_total: usize,
}

impl<T> ListWindow<T> {
    fn new(items: Vec<T>, limit: usize) -> Self {
        let outcome = truncate_by_count(items, limit);
        let items_returned = outcome.kept().len();
        let items_total = outcome.total_before();
        Self { outcome, items_returned, items_total }
    }

    const fn truncated(&self) -> bool {
        self.items_returned < self.items_total
    }

    fn limit_guidance(&self) -> String {
        format!("pass --limit {}", self.items_total)
    }

    fn text_hint(&self, noun: &str) -> String {
        format!(
            "help: showing {} of {} {noun}; pass --limit {}",
            self.items_returned, self.items_total, self.items_total
        )
    }
}

/// Renders a fatal [`FirkinError`] in the requested [`RenderFormat`].
pub fn render_error(err: &FirkinError, format: RenderFormat) -> Result<String> {
    match format {
        RenderFormat::Json => to_pretty_json(&WireErrorEnvelope {
            error: WireError { code: err.code(), message: err.to_string(), help: err.help_text() },
        }),
        RenderFormat::Toon => Ok(AgentResponse::empty().error(domain_error(err)).render(MichiFormat::Text)),
        RenderFormat::Text => Ok(format!("error: {err}\nhelp: {}\n", err.help_text())),
    }
}

/// Maps a [`FirkinError`] onto michi's error block. michi's codes are a closed set of classes, so the stable firkin
/// code leads the message in brackets, the same form the NAPI errors use.
fn domain_error(err: &FirkinError) -> DomainError {
    let class = match err {
        FirkinError::InvalidConfig { .. }
        | FirkinError::UnknownConfigKey { .. }
        | FirkinError::InvalidConfigValue { .. }
        | FirkinError::ConfigExtendsMissing { .. }
        | FirkinError::ConfigExtendsCycle { .. }
        | FirkinError::ConfigExtendsDepth { .. }
        | FirkinError::UnknownEntry { .. }
        | FirkinError::EntryPathEscapesRoot { .. }
        | FirkinError::Usage { .. }
        | FirkinError::TsconfigLoad { .. }
        | FirkinError::TsconfigExtendsDepth { .. }
        | FirkinError::PackageJsonParse { .. }
        | FirkinError::NonUtf8Path { .. }
        | FirkinError::PromptAborted { .. } => ErrorCode::InvalidInput,
        FirkinError::NonBarrelTarget { .. } | FirkinError::EmptyBarrel { .. } | FirkinError::OutputCollision { .. } => {
            ErrorCode::Conflict
        }
        FirkinError::Io(_) | FirkinError::PlanningThreads { .. } => ErrorCode::ExternalFailure,
    };
    DomainError::new(class, format!("[{}] {err}", err.code())).retryable(false).hint(err.help_text())
}

/// The error block a TOON report leads with when any diagnostic is an error, so the document reads as a failure and
/// not only the exit status. It names the first error diagnostic; the `diagnostics` section lists every one.
fn diagnostics_error(diags: &[ReportDiagnostic]) -> Option<DomainError> {
    let mut errors = diags.iter().filter(|d| d.level == DiagnosticLevel::Error);
    let first = errors.next()?;
    let hint = match errors.count() {
        0 => "the `diagnostics` section lists it".to_owned(),
        rest => format!("the `diagnostics` section lists all {} errors", rest + 1),
    };
    Some(
        DomainError::new(ErrorCode::InvalidInput, format!("[{}] {}", first.code, first.message))
            .retryable(false)
            .hint(hint),
    )
}

fn append_toon_diagnostics(resp: AgentResponse, visible_diags: &[ReportDiagnostic], limit: usize) -> AgentResponse {
    let window = ListWindow::new(visible_diags.to_vec(), limit);
    resp.truncated_section(
        "diagnostics",
        vec!["level".to_owned(), "code".to_owned(), "file".to_owned(), "message".to_owned()],
        &window.outcome,
        |d| {
            vec![
                ToonValue::from(d.level.to_string()),
                ToonValue::from(d.code.as_str()),
                ToonValue::from(d.file.as_deref().unwrap_or("")),
                ToonValue::from(d.message.as_str()),
            ]
        },
        window.limit_guidance(),
    )
}

fn render_text_diagnostics(out: &mut String, visible_diags: &[ReportDiagnostic], limit: usize, quiet: bool) {
    let mut filtered: Vec<&ReportDiagnostic> =
        visible_diags.iter().filter(|d| !quiet || d.level == DiagnosticLevel::Error).collect();
    if filtered.len() > limit {
        filtered.sort_by_key(|d| match d.level {
            DiagnosticLevel::Error => 0u8,
            DiagnosticLevel::Warn => 1u8,
            DiagnosticLevel::Info => 2u8,
        });
    }
    let total_errors = filtered.iter().filter(|d| d.level == DiagnosticLevel::Error).count();
    let window = ListWindow::new(filtered, limit);
    for diag in window.outcome.kept() {
        match &diag.file {
            Some(file) => push_line(out, &format!("{} {file}: {}", diag.level, diag.message)),
            None => push_line(out, &format!("{} {}", diag.level, diag.message)),
        }
    }
    let hidden_errors =
        total_errors.saturating_sub(window.outcome.kept().iter().filter(|d| d.level == DiagnosticLevel::Error).count());
    render_text_truncation_hint(out, &window, "diagnostics", quiet && hidden_errors == 0);
}

fn render_text_truncation_hint<T>(out: &mut String, window: &ListWindow<T>, noun: &str, quiet: bool) {
    if window.truncated() && !quiet {
        push_line(out, &window.text_hint(noun));
    }
}

fn push_line(out: &mut String, line: &str) {
    out.push_str(line);
    out.push('\n');
}

/// Renders reason counts as `reason count, reason count` in key order.
fn count_breakdown(counts: &std::collections::BTreeMap<String, usize>) -> String {
    counts.iter().map(|(reason, count)| format!("{reason} {count}")).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests;
