//! Shared, non-`Serialize` domain report projections consumed by CLI output and NAPI bindings.
//!
//! Building reports once here keeps text, JSON, TOON, and JavaScript projections consistent
//! without leaking `serde::Serialize` onto core domain types.

use std::collections::BTreeMap;

use camino::Utf8Path;

use crate::file_io::{canonicalize_best_effort, rel_display};
use crate::session::{aggregate_excluded_counts, aggregate_omitted_exports, explain_file_decision};
use crate::types::{
    BarrelExport, DepthMode, Diagnostic, DiagnosticCode, DiagnosticLevel, EntryGenerateResult, EntryVerifyResult,
    ProjectPlan, RunStats, ValueSource,
};

/// Diagnostic projected relative to a presentation base directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportDiagnostic {
    /// Severity level.
    pub level: DiagnosticLevel,
    /// Stable dotted lowercase diagnostic code.
    pub code: String,
    /// Single-sentence diagnostic message.
    pub message: String,
    /// File path relative to the report base directory, when applicable.
    pub file: Option<String>,
    /// Ordered structured context fields.
    pub fields: BTreeMap<String, String>,
}

impl ReportDiagnostic {
    /// Projects a core [`Diagnostic`] relative to `base_dir`.
    #[must_use]
    pub fn from_core(diag: &Diagnostic, base_dir: &Utf8Path) -> Self {
        Self {
            level: diag.level,
            code: diag.code.as_str().to_owned(),
            message: diag.message.clone(),
            file: diag.file.as_deref().map(|path| rel_display(path, base_dir)),
            fields: diag.fields.clone(),
        }
    }
}

/// Projected per-entry outcome for a `generate` run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerateEntryReport {
    /// Logical entry name.
    pub name: String,
    /// Barrel output path relative to the report base directory.
    pub file: String,
    /// Whether the barrel file on disk changed.
    pub changed: bool,
    /// Number of exported symbols in the generated barrel.
    pub export_count: usize,
    /// Each name the barrel emits with the member file it re-exports it from, sorted by name bytes.
    pub exports: Vec<BarrelExport>,
    /// Visible diagnostics emitted for this entry.
    pub diagnostics: Vec<ReportDiagnostic>,
}

/// Aggregated projection for a `generate` run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerateReport {
    /// Projected per-entry generation outcomes.
    pub entries: Vec<GenerateEntryReport>,
    /// Number of barrels written to disk.
    pub written: usize,
    /// Number of barrels already up to date.
    pub unchanged: usize,
    /// Total excluded files keyed by human-readable exclusion reason.
    pub skipped_files: BTreeMap<String, usize>,
    /// Total exports left out of barrels keyed by human-readable reason.
    pub omitted_exports: BTreeMap<String, usize>,
    /// Deterministically sorted visible project and entry diagnostics.
    pub diagnostics: Vec<ReportDiagnostic>,
    /// Whether any diagnostic (including entry diagnostics) has [`DiagnosticLevel::Error`].
    pub has_error: bool,
    /// Telemetry counters for the run.
    pub stats: RunStats,
}

impl GenerateReport {
    /// Builds a [`GenerateReport`] from core generation results and diagnostics.
    #[must_use]
    pub fn from_results(
        base_dir: &Utf8Path,
        entries: &[EntryGenerateResult],
        project_diagnostics: &[Diagnostic],
        stats: &RunStats,
        include_derived: bool,
    ) -> Self {
        let written = entries.iter().filter(|entry| entry.changed).count();
        let unchanged = entries.len().saturating_sub(written);

        let mut skipped_files = BTreeMap::new();
        for entry in entries {
            for (reason, count) in &entry.excluded_counts {
                let total = skipped_files.entry(reason.to_string()).or_insert(0usize);
                *total = total.saturating_add(*count);
            }
        }

        let mut omitted_exports = BTreeMap::new();
        for entry in entries {
            for (reason, count) in &entry.omitted_exports {
                let total = omitted_exports.entry(reason.to_string()).or_insert(0usize);
                *total = total.saturating_add(*count);
            }
        }

        let mut all_diagnostics: Vec<Diagnostic> = project_diagnostics.to_vec();
        for entry in entries {
            all_diagnostics.extend(entry.diagnostics.iter().cloned());
        }
        Diagnostic::sort_deterministic(&mut all_diagnostics);
        all_diagnostics.dedup();

        let has_error = all_diagnostics.iter().any(|diag| diag.level == DiagnosticLevel::Error);

        Self {
            entries: entries
                .iter()
                .map(|entry| GenerateEntryReport {
                    name: entry.name.clone(),
                    file: rel_display(&entry.file, base_dir),
                    changed: entry.changed,
                    export_count: entry.export_count,
                    exports: entry.exports.clone(),
                    diagnostics: project_diagnostics_list(&entry.diagnostics, base_dir, include_derived),
                })
                .collect(),
            written,
            unchanged,
            skipped_files,
            omitted_exports,
            diagnostics: project_diagnostics_list(&all_diagnostics, base_dir, include_derived),
            has_error,
            stats: stats.clone(),
        }
    }
}

/// Projected per-entry outcome for a `verify` run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyEntryReport {
    /// Logical entry name.
    pub name: String,
    /// Barrel output path relative to the report base directory.
    pub file: String,
    /// Whether the barrel on disk matches expected output.
    pub in_sync: bool,
    /// Human-readable unified diff when stale.
    pub diff: String,
    /// Export names expected by firkin but missing on disk.
    pub missing_exports: Vec<String>,
    /// Export names present on disk but not expected by firkin.
    pub extra_exports: Vec<String>,
    /// Visible diagnostics emitted for this entry.
    pub diagnostics: Vec<ReportDiagnostic>,
}

/// Aggregated projection for a `verify` run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    /// Whether every entry is in sync with disk.
    pub in_sync: bool,
    /// Projected per-entry verification outcomes.
    pub entries: Vec<VerifyEntryReport>,
    /// Number of stale entries.
    pub stale: usize,
    /// Deterministically sorted visible project and entry diagnostics.
    pub diagnostics: Vec<ReportDiagnostic>,
    /// Whether any diagnostic has [`DiagnosticLevel::Error`].
    pub has_error: bool,
    /// Telemetry counters for the run.
    pub stats: RunStats,
}

impl VerifyReport {
    /// Builds a [`VerifyReport`] from core verification results and diagnostics.
    #[must_use]
    pub fn from_results(
        base_dir: &Utf8Path,
        entries: &[EntryVerifyResult],
        project_diagnostics: &[Diagnostic],
        stats: &RunStats,
        include_derived: bool,
    ) -> Self {
        let stale = entries.iter().filter(|entry| !entry.in_sync).count();

        let mut all_diagnostics: Vec<Diagnostic> = project_diagnostics.to_vec();
        for entry in entries {
            all_diagnostics.extend(entry.diagnostics.iter().cloned());
        }
        Diagnostic::sort_deterministic(&mut all_diagnostics);
        all_diagnostics.dedup();

        let has_error = all_diagnostics.iter().any(|diag| diag.level == DiagnosticLevel::Error);

        Self {
            in_sync: stale == 0,
            entries: entries
                .iter()
                .map(|entry| VerifyEntryReport {
                    name: entry.name.clone(),
                    file: rel_display(&entry.file, base_dir),
                    in_sync: entry.in_sync,
                    diff: entry.diff.clone(),
                    missing_exports: entry.missing_exports.clone(),
                    extra_exports: entry.extra_exports.clone(),
                    diagnostics: project_diagnostics_list(&entry.diagnostics, base_dir, include_derived),
                })
                .collect(),
            stale,
            diagnostics: project_diagnostics_list(&all_diagnostics, base_dir, include_derived),
            has_error,
            stats: stats.clone(),
        }
    }
}

/// Effective setting paired with its display value and provenance source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainSetting {
    /// Configuration setting name.
    pub setting: String,
    /// Effective formatted value.
    pub value: String,
    /// Provenance source describing where the value originated.
    pub source: String,
}

/// Projected barrel entry metadata for `explain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainEntry {
    /// Logical entry name.
    pub name: String,
    /// Project-relative barrel output path.
    pub output: String,
    /// Effective directory scanning depth mode.
    pub depth: DepthMode,
    /// Whether this entry is skipped during generation.
    pub skipped: bool,
}

/// Single-file inclusion, exclusion, and diagnostic explanation for `explain <file>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileExplanation {
    /// Queried path normalized relative to the project root.
    pub path: String,
    /// Whether the file is included in a barrel.
    pub included: bool,
    /// Owning entry name when included.
    pub entry: Option<String>,
    /// Project-relative barrel path when included.
    pub barrel: Option<String>,
    /// Exclusion reason when excluded.
    pub excluded_by: Option<String>,
    /// Additional exclusion detail such as the matching glob or peer entry name.
    pub detail: Option<String>,
    /// Diagnostics from the project plan associated with this file.
    pub file_diagnostics: Vec<ReportDiagnostic>,
}

/// Complete projected `explain` report for one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainReport {
    /// Canonical project root path.
    pub project_root: String,
    /// Project-relative `tsconfig.json` path, if resolved.
    pub tsconfig: Option<String>,
    /// Transitive `extends` paths relative to the project root.
    pub tsconfig_extends: Vec<String>,
    /// Resolved settings with provenance, from `tsconfig` through `enabled`.
    pub settings: Vec<ExplainSetting>,
    /// Resolved barrel entries including skipped entries.
    pub entries: Vec<ExplainEntry>,
    /// Provenance source for the resolved entries list.
    pub entries_source: String,
    /// Total matched TypeScript files across active entries.
    pub matched_files: usize,
    /// Excluded file counts keyed by human-readable exclusion reason.
    pub excluded_files: BTreeMap<String, usize>,
    /// Exports left out of barrels keyed by human-readable reason.
    pub omitted_exports: BTreeMap<String, usize>,
    /// Single-file explanation when a query path was supplied.
    pub file_query: Option<FileExplanation>,
}

impl ExplainReport {
    /// Builds an [`ExplainReport`] from a [`ProjectPlan`] and optional file query.
    #[must_use]
    pub fn from_plan(plan: &ProjectPlan, query_path: Option<&Utf8Path>, include_derived: bool) -> Self {
        let base = &plan.project_root;
        let settings = explain_settings(plan);

        let matched_files: usize = plan.entries.iter().map(|entry| entry.matched_files.len()).sum();
        let excluded_files: BTreeMap<String, usize> =
            aggregate_excluded_counts(plan).into_iter().map(|(reason, count)| (reason.to_string(), count)).collect();
        let omitted_exports: BTreeMap<String, usize> =
            aggregate_omitted_exports(plan).into_iter().map(|(reason, count)| (reason.to_string(), count)).collect();

        let file_query = query_path.map(|query| build_file_explanation(plan, query, include_derived));

        Self {
            project_root: plan.project_root.to_string(),
            tsconfig: plan.settings.tsconfig_path.value.as_deref().map(|path| rel_display(path, base)),
            tsconfig_extends: plan.settings.tsconfig_extends.iter().map(|path| rel_display(path, base)).collect(),
            settings,
            entries: plan
                .settings
                .entries
                .value
                .iter()
                .map(|entry| ExplainEntry {
                    name: entry.name.clone(),
                    output: rel_display(&entry.output_path, base),
                    depth: entry.depth,
                    skipped: entry.skipped,
                })
                .collect(),
            entries_source: plan.settings.entries.source.to_string(),
            matched_files,
            excluded_files,
            omitted_exports,
            file_query,
        }
    }
}

/// Projects every resolved setting with its provenance, in the order `explain` prints them.
fn explain_settings(plan: &ProjectPlan) -> Vec<ExplainSetting> {
    let settings = &plan.settings;
    let row = |setting: &str, value: String, source: &ValueSource| ExplainSetting {
        setting: setting.to_owned(),
        value,
        source: source.to_string(),
    };
    let tsconfig_value = settings
        .tsconfig_path
        .value
        .as_deref()
        .map_or_else(|| "none".to_owned(), |p| rel_display(p, &plan.project_root));
    let list_value = |list: &[String]| if list.is_empty() { "none".to_owned() } else { list.join(", ") };
    vec![
        row("tsconfig", tsconfig_value, &settings.tsconfig_path.source),
        row("type_format", settings.type_format.value.to_string(), &settings.type_format.source),
        row("strip_internal", settings.strip_internal.value.to_string(), &settings.strip_internal.source),
        row(
            "specifier_extension",
            settings.specifier_extension.value.to_string(),
            &settings.specifier_extension.source,
        ),
        row("cycles", settings.cycles.value.to_string(), &settings.cycles.source),
        row("header", settings.header.value.to_string(), &settings.header.source),
        row("exclude", list_value(&settings.exclude.value), &settings.exclude.source),
        row("omit", list_value(&settings.omit.value), &settings.omit.source),
        row("enabled", settings.enabled.value.to_string(), &settings.enabled.source),
    ]
}

/// Filters and projects a slice of core diagnostics relative to `base_dir`.
#[must_use]
pub fn project_diagnostics_list(
    diagnostics: &[Diagnostic],
    base_dir: &Utf8Path,
    include_derived: bool,
) -> Vec<ReportDiagnostic> {
    diagnostics
        .iter()
        .filter(|diag| include_derived || !diag.is_derived_info())
        .map(|diag| ReportDiagnostic::from_core(diag, base_dir))
        .collect()
}

fn build_file_explanation(plan: &ProjectPlan, query: &Utf8Path, include_derived: bool) -> FileExplanation {
    let project_disabled = plan.diagnostics.iter().any(|diag| diag.code == DiagnosticCode::ProjectDisabled);
    let (decision, barrel) = explain_file_decision(plan, query);
    let included = !project_disabled && decision.entry.is_some();
    let queried_rel = decision.path.as_str();
    let queried_abs = canonicalize_best_effort(&plan.project_root.join(&decision.path));

    let mut matching_diags = Vec::new();
    for diag in plan.diagnostics.iter().chain(plan.entries.iter().flat_map(|entry| entry.diagnostics.iter())) {
        if let Some(diag_file) = &diag.file {
            let matches_rel = rel_display(diag_file, &plan.project_root) == queried_rel;
            let matches_abs = canonicalize_best_effort(diag_file) == queried_abs;
            if matches_rel || matches_abs {
                matching_diags.push(diag.clone());
            }
        }
    }
    Diagnostic::sort_deterministic(&mut matching_diags);
    matching_diags.dedup();

    let (entry, barrel, excluded_by, detail) = if project_disabled {
        (None, None, Some("project disabled".to_owned()), Some("enabled = false".to_owned()))
    } else if included {
        (decision.entry, barrel.map(|b| rel_display(&b, &plan.project_root)), None, decision.detail)
    } else {
        (
            None,
            None,
            Some(decision.excluded_by.map_or_else(|| "outside all entry territories".to_owned(), |r| r.to_string())),
            decision.detail,
        )
    };

    FileExplanation {
        path: decision.path.to_string(),
        included,
        entry,
        barrel,
        excluded_by,
        detail,
        file_diagnostics: project_diagnostics_list(&matching_diags, &plan.project_root, include_derived),
    }
}

#[cfg(test)]
mod tests;
