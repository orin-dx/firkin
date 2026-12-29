//! Wire types and output rendering for text, JSON, and TOON (`michi-core`) formats.
//!
//! Core result types deliberately do not derive `Serialize`; all wire serialization lives here,
//! projecting through [`crate::report`].

use std::collections::BTreeMap;

use camino::Utf8Path;
use michi::kv::{KvItem, KvValue};
use michi::toon::Value as ToonValue;
use michi::{AgentResponse, OutputFormat as MichiFormat, Section, TruncationOutcome, truncate_by_count};
use serde::Serialize;

use crate::error::{FirkinError, Result};
use crate::file_io::{FileIoError, FileIoOp, rel_display};
use crate::report::{
    ExplainEntry, ExplainReport, ExplainSetting, FileExplanation, GenerateEntryReport, GenerateReport,
    ReportDiagnostic, VerifyEntryReport, VerifyReport, project_diagnostics_list,
};
use crate::types::{
    DepthMode, Diagnostic, DiagnosticLevel, EntryGenerateResult, EntryVerifyResult, ProjectPlan, RunStats,
};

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
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "text" => Ok(Self::Text),
            "json" => Ok(Self::Json),
            "toon" => Ok(Self::Toon),
            _ => Err(FirkinError::InvalidConfigValue {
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
        let items_returned = outcome.kept.len();
        let items_total = outcome.total_before;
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

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireDiagnostic {
    level: String,
    code: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    fields: BTreeMap<String, String>,
}

impl From<&ReportDiagnostic> for WireDiagnostic {
    fn from(d: &ReportDiagnostic) -> Self {
        Self {
            level: d.level.to_string(),
            code: d.code.clone(),
            message: d.message.clone(),
            file: d.file.clone(),
            fields: d.fields.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireGenerateEntry {
    name: String,
    file: String,
    changed: bool,
    export_count: usize,
    diagnostics: Vec<WireDiagnostic>,
}

impl From<&GenerateEntryReport> for WireGenerateEntry {
    fn from(e: &GenerateEntryReport) -> Self {
        Self {
            name: e.name.clone(),
            file: e.file.clone(),
            changed: e.changed,
            export_count: e.export_count,
            diagnostics: e.diagnostics.iter().map(WireDiagnostic::from).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireGenerateReport {
    entries: Vec<WireGenerateEntry>,
    written: usize,
    unchanged: usize,
    skipped_files: BTreeMap<String, usize>,
    omitted_exports: BTreeMap<String, usize>,
    diagnostics: Vec<WireDiagnostic>,
    stats: WireStats,
}

impl From<&GenerateReport> for WireGenerateReport {
    fn from(r: &GenerateReport) -> Self {
        Self {
            entries: r.entries.iter().map(WireGenerateEntry::from).collect(),
            written: r.written,
            unchanged: r.unchanged,
            skipped_files: r.skipped_files.clone(),
            omitted_exports: r.omitted_exports.clone(),
            diagnostics: r.diagnostics.iter().map(WireDiagnostic::from).collect(),
            stats: WireStats::from(&r.stats),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireVerifyEntry {
    name: String,
    file: String,
    in_sync: bool,
    diff: String,
    missing_exports: Vec<String>,
    extra_exports: Vec<String>,
    diagnostics: Vec<WireDiagnostic>,
}

impl From<&VerifyEntryReport> for WireVerifyEntry {
    fn from(e: &VerifyEntryReport) -> Self {
        Self {
            name: e.name.clone(),
            file: e.file.clone(),
            in_sync: e.in_sync,
            diff: e.diff.clone(),
            missing_exports: e.missing_exports.clone(),
            extra_exports: e.extra_exports.clone(),
            diagnostics: e.diagnostics.iter().map(WireDiagnostic::from).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireVerifyReport {
    in_sync: bool,
    entries: Vec<WireVerifyEntry>,
    stale: usize,
    diagnostics: Vec<WireDiagnostic>,
    stats: WireStats,
}

impl From<&VerifyReport> for WireVerifyReport {
    fn from(r: &VerifyReport) -> Self {
        Self {
            in_sync: r.in_sync,
            entries: r.entries.iter().map(WireVerifyEntry::from).collect(),
            stale: r.stale,
            diagnostics: r.diagnostics.iter().map(WireDiagnostic::from).collect(),
            stats: WireStats::from(&r.stats),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireStats {
    files_scanned: usize,
    files_parsed: usize,
    cache_hits: usize,
    resolvers_created: usize,
}

impl From<&RunStats> for WireStats {
    fn from(s: &RunStats) -> Self {
        Self {
            files_scanned: s.files_scanned,
            files_parsed: s.files_parsed,
            cache_hits: s.cache_hits,
            resolvers_created: s.resolvers_created,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireExplainSetting {
    setting: String,
    value: String,
    source: String,
}

impl From<&ExplainSetting> for WireExplainSetting {
    fn from(s: &ExplainSetting) -> Self {
        Self { setting: s.setting.clone(), value: s.value.clone(), source: s.source.clone() }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireExplainEntry {
    name: String,
    output: String,
    depth: String,
    skipped: bool,
}

impl From<&ExplainEntry> for WireExplainEntry {
    fn from(e: &ExplainEntry) -> Self {
        Self { name: e.name.clone(), output: e.output.clone(), depth: e.depth.to_string(), skipped: e.skipped }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireFileExplain {
    path: String,
    included: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    entry: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    barrel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    excluded_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<WireDiagnostic>,
}

impl From<&FileExplanation> for WireFileExplain {
    fn from(fq: &FileExplanation) -> Self {
        Self {
            path: fq.path.clone(),
            included: fq.included,
            entry: fq.entry.clone(),
            barrel: fq.barrel.clone(),
            excluded_by: fq.excluded_by.clone(),
            detail: fq.detail.clone(),
            diagnostics: fq.file_diagnostics.iter().map(WireDiagnostic::from).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireExplainReport {
    project_root: String,
    tsconfig: Option<String>,
    tsconfig_extends: Vec<String>,
    settings: Vec<WireExplainSetting>,
    entries: Vec<WireExplainEntry>,
    matched_files: usize,
    excluded_files: BTreeMap<String, usize>,
    omitted_exports: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_query: Option<WireFileExplain>,
}

impl From<&ExplainReport> for WireExplainReport {
    fn from(r: &ExplainReport) -> Self {
        Self {
            project_root: r.project_root.clone(),
            tsconfig: r.tsconfig.clone(),
            tsconfig_extends: r.tsconfig_extends.clone(),
            settings: r.settings.iter().map(WireExplainSetting::from).collect(),
            entries: r.entries.iter().map(WireExplainEntry::from).collect(),
            matched_files: r.matched_files,
            excluded_files: r.excluded_files.clone(),
            omitted_exports: r.omitted_exports.clone(),
            file_query: r.file_query.as_ref().map(WireFileExplain::from),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireExplainWorkspaceReport {
    workspace_root: String,
    projects: Vec<WireExplainReport>,
    diagnostics: Vec<WireDiagnostic>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireErrorEnvelope<'a> {
    error: WireError<'a>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireError<'a> {
    code: &'a str,
    message: String,
    help: &'a str,
}

fn to_pretty_json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string_pretty(value)
        .map_err(|err| FileIoError::new(FileIoOp::Write, "<json>", std::io::Error::other(err.to_string())).into())
}

/// Renders a fatal [`FirkinError`] in the requested [`RenderFormat`].
pub fn render_error(err: &FirkinError, format: RenderFormat) -> Result<String> {
    match format {
        RenderFormat::Json => to_pretty_json(&WireErrorEnvelope {
            error: WireError { code: err.code(), message: err.to_string(), help: err.help_text() },
        }),
        RenderFormat::Toon => {
            let resp = AgentResponse::new("error")
                .section(Section::kv(
                    "error",
                    vec![
                        KvItem::new("code", KvValue::Text(err.code().to_owned())),
                        KvItem::new("message", KvValue::Text(err.to_string())),
                    ],
                ))
                .as_error()
                .hint(err.help_text());
            Ok(resp.render(MichiFormat::Text))
        }
        RenderFormat::Text => Ok(format!("error: {err}\nhelp: {}\n", err.help_text())),
    }
}

/// Renders results of a `generate` run.
pub fn render_generate(
    base_dir: &Utf8Path,
    entries: &[EntryGenerateResult],
    project_diagnostics: &[Diagnostic],
    stats: &RunStats,
    opts: RenderOptions,
) -> Result<String> {
    let report = GenerateReport::from_results(base_dir, entries, project_diagnostics, stats, opts.verbose);

    match opts.format {
        RenderFormat::Json => to_pretty_json(&WireGenerateReport::from(&report)),
        RenderFormat::Toon => {
            let window = ListWindow::new(report.entries.clone(), opts.limit);
            let rows = window
                .outcome
                .kept
                .iter()
                .map(|e| {
                    vec![
                        ToonValue::from(e.file.as_str()),
                        ToonValue::from(if e.changed { "wrote" } else { "unchanged" }),
                        ToonValue::Int(i64::try_from(e.export_count).unwrap_or(i64::MAX)),
                    ]
                })
                .collect();
            let total_skipped: usize = report.skipped_files.values().sum();
            let mut resp = AgentResponse::new("barrels")
                .truncated_section(
                    Section::toon("barrels", vec!["file".to_owned(), "status".to_owned(), "exports".to_owned()], rows),
                    &window.outcome,
                    window.limit_guidance(),
                )
                .section(Section::kv(
                    "summary",
                    vec![
                        KvItem::new("written", KvValue::Int(i64::try_from(report.written).unwrap_or(i64::MAX))),
                        KvItem::new("unchanged", KvValue::Int(i64::try_from(report.unchanged).unwrap_or(i64::MAX))),
                        KvItem::new("skipped", KvValue::Int(i64::try_from(total_skipped).unwrap_or(i64::MAX))),
                        KvItem::new(
                            "omittedExports",
                            KvValue::Int(
                                i64::try_from(report.omitted_exports.values().sum::<usize>()).unwrap_or(i64::MAX),
                            ),
                        ),
                    ],
                ));

            if !report.diagnostics.is_empty() {
                resp = append_toon_diagnostics(resp, &report.diagnostics, opts.limit);
            }
            if report.has_error {
                resp = resp.as_error();
            }
            Ok(resp.render(MichiFormat::Text))
        }
        RenderFormat::Text => Ok(render_generate_text(&report, opts)),
    }
}

fn render_generate_text(report: &GenerateReport, opts: RenderOptions) -> String {
    let mut out = String::new();
    if !opts.quiet {
        if report.entries.is_empty() {
            push_line(&mut out, "summary: 0 written, 0 unchanged, 0 files skipped");
        } else {
            let window = ListWindow::new(report.entries.clone(), opts.limit);
            for entry in &window.outcome.kept {
                let verb = if entry.changed { "wrote" } else { "unchanged" };
                push_line(&mut out, &format!("{verb} {} ({} exports)", entry.file, entry.export_count));
            }
            render_text_truncation_hint(&mut out, &window, "barrels", opts.quiet);

            let total_skipped: usize = report.skipped_files.values().sum();
            let skipped = if total_skipped > 0 {
                format!("{total_skipped} files skipped ({})", count_breakdown(&report.skipped_files))
            } else {
                "0 files skipped".to_owned()
            };
            let total_omitted: usize = report.omitted_exports.values().sum();
            let omitted = if total_omitted > 0 {
                format!(", {total_omitted} exports left out ({})", count_breakdown(&report.omitted_exports))
            } else {
                String::new()
            };
            push_line(
                &mut out,
                &format!("summary: {} written, {} unchanged, {skipped}{omitted}", report.written, report.unchanged),
            );
        }
    }
    render_text_diagnostics(&mut out, &report.diagnostics, opts.limit, opts.quiet);
    if let Some(first_warn) = report.diagnostics.iter().find(|d| d.level == DiagnosticLevel::Warn && d.file.is_some())
        && let Some(file) = &first_warn.file
        && !opts.quiet
    {
        push_line(&mut out, &format!("help: firkin explain {file}"));
    }
    if opts.verbose && !opts.quiet {
        push_line(
            &mut out,
            &format!(
                "stats: scanned={}, parsed={}, cache_hits={}, resolvers={}",
                report.stats.files_scanned,
                report.stats.files_parsed,
                report.stats.cache_hits,
                report.stats.resolvers_created
            ),
        );
    }
    out
}

/// Renders results of a `verify` run.
pub fn render_verify(
    base_dir: &Utf8Path,
    entries: &[EntryVerifyResult],
    project_diagnostics: &[Diagnostic],
    stats: &RunStats,
    opts: RenderOptions,
) -> Result<String> {
    let report = VerifyReport::from_results(base_dir, entries, project_diagnostics, stats, opts.verbose);

    match opts.format {
        RenderFormat::Json => to_pretty_json(&WireVerifyReport::from(&report)),
        RenderFormat::Toon => {
            let mut sorted_entries = report.entries.clone();
            if sorted_entries.len() > opts.limit {
                sorted_entries.sort_by_key(|entry| entry.in_sync);
            }
            let window = ListWindow::new(sorted_entries, opts.limit);
            let rows = window
                .outcome
                .kept
                .iter()
                .map(|e| {
                    vec![
                        ToonValue::from(e.file.as_str()),
                        ToonValue::from(if e.in_sync { "ok" } else { "stale" }),
                        ToonValue::Int(i64::try_from(e.missing_exports.len()).unwrap_or(i64::MAX)),
                        ToonValue::Int(i64::try_from(e.extra_exports.len()).unwrap_or(i64::MAX)),
                    ]
                })
                .collect();
            let ok_count = report.entries.len().saturating_sub(report.stale);
            let mut resp = AgentResponse::new("verify")
                .truncated_section(
                    Section::toon(
                        "verify",
                        vec!["file".to_owned(), "status".to_owned(), "missing".to_owned(), "extra".to_owned()],
                        rows,
                    ),
                    &window.outcome,
                    window.limit_guidance(),
                )
                .section(Section::kv(
                    "summary",
                    vec![
                        KvItem::new("inSync", KvValue::Bool(report.in_sync)),
                        KvItem::new("stale", KvValue::Int(i64::try_from(report.stale).unwrap_or(i64::MAX))),
                        KvItem::new("ok", KvValue::Int(i64::try_from(ok_count).unwrap_or(i64::MAX))),
                    ],
                ));
            if !report.diagnostics.is_empty() {
                resp = append_toon_diagnostics(resp, &report.diagnostics, opts.limit);
            }
            if report.stale > 0 || report.has_error {
                resp = resp.as_error();
            }
            if report.stale > 0 {
                resp = resp.hint("firkin generate to update");
            }
            Ok(resp.render(MichiFormat::Text))
        }
        RenderFormat::Text => {
            let mut out = String::new();
            if report.entries.is_empty() && !opts.quiet {
                push_line(&mut out, "summary: 0 barrels checked, 0 stale");
            }
            let mut displayed: Vec<&VerifyEntryReport> =
                report.entries.iter().filter(|entry| !entry.in_sync || !opts.quiet).collect();
            if displayed.len() > opts.limit {
                displayed.sort_by_key(|entry| entry.in_sync);
            }
            let window = ListWindow::new(displayed, opts.limit);
            for entry in &window.outcome.kept {
                if entry.in_sync {
                    push_line(&mut out, &format!("ok {}", entry.file));
                } else {
                    push_line(&mut out, &format!("stale {}", entry.file));
                    for missing in &entry.missing_exports {
                        push_line(&mut out, &format!("  + {missing}"));
                    }
                    for extra in &entry.extra_exports {
                        push_line(&mut out, &format!("  - {extra}"));
                    }
                    if entry.missing_exports.is_empty() && entry.extra_exports.is_empty() && !entry.diff.is_empty() {
                        for line in entry.diff.lines().take(20) {
                            push_line(&mut out, &format!("  {line}"));
                        }
                    }
                }
            }
            let hidden_stale = report.stale.saturating_sub(window.outcome.kept.iter().filter(|e| !e.in_sync).count());
            render_text_truncation_hint(&mut out, &window, "barrels", opts.quiet && hidden_stale == 0);
            render_text_diagnostics(&mut out, &report.diagnostics, opts.limit, opts.quiet);
            if report.stale > 0 && !opts.quiet {
                push_line(&mut out, "help: firkin generate to update");
            }
            Ok(out)
        }
    }
}

/// Renders an `explain` report for a project and optional specific file query.
pub fn render_explain(plan: &ProjectPlan, query_path: Option<&Utf8Path>, opts: RenderOptions) -> Result<String> {
    let report = ExplainReport::from_plan(plan, query_path, opts.verbose);

    match opts.format {
        RenderFormat::Json => to_pretty_json(&WireExplainReport::from(&report)),
        RenderFormat::Toon => {
            let total_excluded: usize = report.excluded_files.values().sum();
            let mut project_kv =
                vec![KvItem::new("tsconfig", KvValue::Text(report.tsconfig.as_deref().unwrap_or("none").to_owned()))];
            if !report.tsconfig_extends.is_empty() {
                project_kv.push(KvItem::new("tsconfigExtends", KvValue::Text(report.tsconfig_extends.join(", "))));
            }
            project_kv.push(KvItem::new(
                "matchedFiles",
                KvValue::Int(i64::try_from(report.matched_files).unwrap_or(i64::MAX)),
            ));
            project_kv
                .push(KvItem::new("excludedFiles", KvValue::Int(i64::try_from(total_excluded).unwrap_or(i64::MAX))));

            let rows = report
                .settings
                .iter()
                .map(|s| {
                    vec![
                        ToonValue::from(s.setting.as_str()),
                        ToonValue::from(s.value.as_str()),
                        ToonValue::from(s.source.as_str()),
                    ]
                })
                .collect();
            let mut resp = AgentResponse::new("explain").section(Section::kv("project", project_kv)).section(
                Section::toon("settings", vec!["setting".to_owned(), "value".to_owned(), "source".to_owned()], rows),
            );
            if !report.entries.is_empty() {
                let entry_window = ListWindow::new(report.entries.clone(), opts.limit);
                let entry_rows = entry_window
                    .outcome
                    .kept
                    .iter()
                    .map(|e| {
                        vec![
                            ToonValue::from(e.name.as_str()),
                            ToonValue::from(e.output.as_str()),
                            ToonValue::from(e.depth.to_string()),
                            ToonValue::Bool(e.skipped),
                        ]
                    })
                    .collect();
                resp = resp.truncated_section(
                    Section::toon(
                        "entries",
                        vec!["name".to_owned(), "output".to_owned(), "depth".to_owned(), "skipped".to_owned()],
                        entry_rows,
                    ),
                    &entry_window.outcome,
                    entry_window.limit_guidance(),
                );
            }
            if !report.omitted_exports.is_empty() {
                let omitted_kv: Vec<KvItem> = report
                    .omitted_exports
                    .iter()
                    .map(|(reason, count)| {
                        KvItem::new(reason.clone(), KvValue::Int(i64::try_from(*count).unwrap_or(i64::MAX)))
                    })
                    .collect();
                resp = resp.section(Section::kv("omittedExports", omitted_kv));
            }
            if !report.excluded_files.is_empty() {
                let excluded_kv: Vec<KvItem> = report
                    .excluded_files
                    .iter()
                    .map(|(reason, count)| {
                        KvItem::new(reason.clone(), KvValue::Int(i64::try_from(*count).unwrap_or(i64::MAX)))
                    })
                    .collect();
                resp = resp.section(Section::kv("excluded", excluded_kv));
            }
            if let Some(fq) = &report.file_query {
                let mut kv = vec![
                    KvItem::new("path", KvValue::Text(fq.path.clone())),
                    KvItem::new("included", KvValue::Bool(fq.included)),
                ];
                if let Some(entry) = &fq.entry {
                    kv.push(KvItem::new("entry", KvValue::Text(entry.clone())));
                }
                if let Some(barrel) = &fq.barrel {
                    kv.push(KvItem::new("barrel", KvValue::Text(barrel.clone())));
                }
                if let Some(reason) = &fq.excluded_by {
                    kv.push(KvItem::new("excludedBy", KvValue::Text(reason.clone())));
                }
                if let Some(detail) = &fq.detail {
                    kv.push(KvItem::new("detail", KvValue::Text(detail.clone())));
                }
                resp = resp.section(Section::kv("file", kv));
                if !fq.file_diagnostics.is_empty() {
                    resp = append_toon_diagnostics(resp, &fq.file_diagnostics, opts.limit);
                }
            }
            Ok(resp.render(MichiFormat::Text))
        }
        RenderFormat::Text => {
            if opts.quiet {
                Ok(String::new())
            } else {
                Ok(render_explain_text(&report, opts.limit))
            }
        }
    }
}

/// Renders an `explain` report across every discovered project in a workspace.
pub fn render_explain_workspace(
    workspace_root: &Utf8Path,
    plans: &[ProjectPlan],
    diagnostics: &[Diagnostic],
    opts: RenderOptions,
) -> Result<String> {
    let mut sorted_diags = diagnostics.to_vec();
    Diagnostic::sort_deterministic(&mut sorted_diags);
    sorted_diags.dedup();
    let has_error = sorted_diags.iter().any(|d| d.level == DiagnosticLevel::Error);
    let visible_diags = project_diagnostics_list(&sorted_diags, workspace_root, opts.verbose);

    match opts.format {
        RenderFormat::Json => {
            let report = WireExplainWorkspaceReport {
                workspace_root: workspace_root.to_string(),
                projects: plans
                    .iter()
                    .map(|plan| WireExplainReport::from(&ExplainReport::from_plan(plan, None, opts.verbose)))
                    .collect(),
                diagnostics: visible_diags.iter().map(WireDiagnostic::from).collect(),
            };
            to_pretty_json(&report)
        }
        RenderFormat::Toon => {
            let window = ListWindow::new(plans.to_vec(), opts.limit);
            let rows = window
                .outcome
                .kept
                .iter()
                .map(|plan| {
                    let report = ExplainReport::from_plan(plan, None, opts.verbose);
                    let excluded: usize = report.excluded_files.values().sum();
                    vec![
                        ToonValue::from(rel_display(&plan.project_root, workspace_root)),
                        ToonValue::from(report.tsconfig.as_deref().unwrap_or("none")),
                        ToonValue::Int(i64::try_from(report.entries.len()).unwrap_or(i64::MAX)),
                        ToonValue::Int(i64::try_from(report.matched_files).unwrap_or(i64::MAX)),
                        ToonValue::Int(i64::try_from(excluded).unwrap_or(i64::MAX)),
                    ]
                })
                .collect();
            let mut resp = AgentResponse::new("explain").truncated_section(
                Section::toon(
                    "projects",
                    vec![
                        "project".to_owned(),
                        "tsconfig".to_owned(),
                        "entries".to_owned(),
                        "matched".to_owned(),
                        "excluded".to_owned(),
                    ],
                    rows,
                ),
                &window.outcome,
                window.limit_guidance(),
            );
            if !visible_diags.is_empty() {
                resp = append_toon_diagnostics(resp, &visible_diags, opts.limit);
            }
            if has_error {
                resp = resp.as_error();
            }
            Ok(resp.render(MichiFormat::Text))
        }
        RenderFormat::Text => {
            let mut out = String::new();
            if !opts.quiet {
                if plans.is_empty() {
                    push_line(&mut out, "workspace: 0 projects discovered");
                } else {
                    let window = ListWindow::new(plans.to_vec(), opts.limit);
                    for (idx, plan) in window.outcome.kept.iter().enumerate() {
                        if idx > 0 {
                            out.push('\n');
                        }
                        push_line(&mut out, &format!("project: {}", rel_display(&plan.project_root, workspace_root)));
                        let report = ExplainReport::from_plan(plan, None, opts.verbose);
                        out.push_str(&render_explain_text(&report, opts.limit));
                    }
                    render_text_truncation_hint(&mut out, &window, "projects", opts.quiet);
                }
            }
            render_text_diagnostics(&mut out, &visible_diags, opts.limit, opts.quiet);
            Ok(out)
        }
    }
}

fn append_toon_diagnostics(resp: AgentResponse, visible_diags: &[ReportDiagnostic], limit: usize) -> AgentResponse {
    let window = ListWindow::new(visible_diags.to_vec(), limit);
    let diag_rows = window
        .outcome
        .kept
        .iter()
        .map(|d| {
            vec![
                ToonValue::from(d.level.to_string()),
                ToonValue::from(d.code.as_str()),
                ToonValue::from(d.file.as_deref().unwrap_or("")),
                ToonValue::from(d.message.as_str()),
            ]
        })
        .collect();
    resp.truncated_section(
        Section::toon(
            "diagnostics",
            vec!["level".to_owned(), "code".to_owned(), "file".to_owned(), "message".to_owned()],
            diag_rows,
        ),
        &window.outcome,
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
    for diag in &window.outcome.kept {
        match &diag.file {
            Some(file) => push_line(out, &format!("{} {file}: {}", diag.level, diag.message)),
            None => push_line(out, &format!("{} {}", diag.level, diag.message)),
        }
    }
    let hidden_errors =
        total_errors.saturating_sub(window.outcome.kept.iter().filter(|d| d.level == DiagnosticLevel::Error).count());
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

fn render_explain_text(report: &ExplainReport, limit: usize) -> String {
    let mut out = String::new();
    if let Some(fq) = &report.file_query {
        push_line(&mut out, &format!("file: {}", fq.path));
        if fq.included {
            push_line(
                &mut out,
                &format!(
                    "status: included in entry `{}` -> {}",
                    fq.entry.as_deref().unwrap_or("index"),
                    fq.barrel.as_deref().unwrap_or("")
                ),
            );
        } else {
            push_line(
                &mut out,
                &format!("status: excluded ({})", fq.excluded_by.as_deref().unwrap_or("outside all entry territories")),
            );
            if let Some(detail) = &fq.detail {
                push_line(&mut out, &format!("detail: {detail}"));
            }
        }
        render_text_diagnostics(&mut out, &fq.file_diagnostics, limit, false);
        return out;
    }

    match &report.tsconfig {
        Some(ts) => {
            if report.tsconfig_extends.is_empty() {
                push_line(&mut out, &format!("tsconfig: {ts}"));
            } else {
                push_line(&mut out, &format!("tsconfig: {ts} (extends {})", report.tsconfig_extends.join(", ")));
            }
        }
        None => push_line(&mut out, "tsconfig: none"),
    }
    for s in &report.settings {
        push_line(&mut out, &format!("{}: {} ({})", s.setting, s.value, s.source));
    }
    let entry_desc: Vec<String> = report
        .entries
        .iter()
        .map(|e| {
            let depth_suffix = match e.depth {
                DepthMode::Recursive => String::new(),
                DepthMode::Shallow | DepthMode::DirectoryModules => format!(" ({})", e.depth),
            };
            let skip_suffix = if e.skipped { " [skipped]" } else { "" };
            format!("{}={}{depth_suffix}{skip_suffix}", e.name, e.output)
        })
        .collect();
    push_line(&mut out, &format!("entries: {} ({})", entry_desc.join(", "), report.entries_source));
    let total_excluded: usize = report.excluded_files.values().sum();
    if total_excluded == 0 {
        push_line(&mut out, &format!("files: {} matched, 0 excluded", report.matched_files));
    } else {
        push_line(
            &mut out,
            &format!(
                "files: {} matched, {} excluded ({})",
                report.matched_files,
                total_excluded,
                count_breakdown(&report.excluded_files)
            ),
        );
    }
    let total_omitted: usize = report.omitted_exports.values().sum();
    if total_omitted > 0 {
        push_line(
            &mut out,
            &format!("exports: {total_omitted} left out ({})", count_breakdown(&report.omitted_exports)),
        );
    }
    out
}

fn count_breakdown(counts: &BTreeMap<String, usize>) -> String {
    counts.iter().map(|(reason, count)| format!("{reason} {count}")).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests;
