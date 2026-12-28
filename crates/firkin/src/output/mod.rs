//! Wire types and output rendering for text, JSON, and TOON (`michi-core`) formats.
//!
//! Core result types deliberately do not derive `Serialize`; all wire serialization lives here.

use std::collections::BTreeMap;

use camino::Utf8Path;
use michi::kv::{KvItem, KvValue};
use michi::toon::Value as ToonValue;
use michi::{AgentResponse, OutputFormat as MichiFormat, Section, TruncationOutcome, truncate_by_count};
use serde::Serialize;

use crate::file_io::rel_display;
use crate::session::explain_file_decision;
use crate::types::{
    Diagnostic, DiagnosticLevel, EntryGenerateResult, EntryVerifyResult, ExcludeReason, ProjectPlan, RunStats,
};

/// Default maximum list rows rendered before truncating with a counted hint.
pub const DEFAULT_ROW_CAP: usize = 50;

/// User-facing output format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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
    pub fn parse(value: &str) -> crate::error::Result<Self> {
        match value {
            "text" => Ok(Self::Text),
            "json" => Ok(Self::Json),
            "toon" => Ok(Self::Toon),
            _ => Err(crate::error::FirkinError::InvalidConfigValue {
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
    /// Include `derived.*` info diagnostics and extra telemetry.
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

impl WireDiagnostic {
    fn from_core(d: &Diagnostic, base: &Utf8Path) -> Self {
        Self {
            level: d.level.to_string(),
            code: d.code.clone(),
            message: d.message.clone(),
            file: d.file.as_deref().map(|p| rel_display(p, base)),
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

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireGenerateReport {
    entries: Vec<WireGenerateEntry>,
    written: usize,
    unchanged: usize,
    skipped_files: BTreeMap<String, usize>,
    diagnostics: Vec<WireDiagnostic>,
    stats: WireStats,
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

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireVerifyReport {
    in_sync: bool,
    entries: Vec<WireVerifyEntry>,
    stale: usize,
    diagnostics: Vec<WireDiagnostic>,
    stats: WireStats,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    file_query: Option<WireFileExplain>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireExplainWorkspaceReport {
    workspace_root: String,
    projects: Vec<WireExplainReport>,
    diagnostics: Vec<WireDiagnostic>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireExplainEntry {
    name: String,
    output: String,
    depth: String,
    skipped: bool,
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
}

fn filter_diagnostics(diags: &[Diagnostic], verbose: bool) -> Vec<&Diagnostic> {
    diags.iter().filter(|d| verbose || !d.is_derived_info()).collect()
}

fn collect_excluded(entries: &[EntryGenerateResult]) -> BTreeMap<String, usize> {
    let mut map = BTreeMap::new();
    for entry in entries {
        for (reason, count) in &entry.excluded_counts {
            *map.entry(reason.to_string()).or_insert(0) += *count;
        }
    }
    map
}

/// Renders results of a `generate` run.
pub fn render_generate(
    base_dir: &Utf8Path,
    entries: &[EntryGenerateResult],
    project_diagnostics: &[Diagnostic],
    stats: &RunStats,
    opts: RenderOptions,
) -> String {
    let written = entries.iter().filter(|e| e.changed).count();
    let unchanged = entries.len().saturating_sub(written);
    let skipped_files = collect_excluded(entries);

    let mut all_diags: Vec<Diagnostic> = project_diagnostics.to_vec();
    for entry in entries {
        all_diags.extend(entry.diagnostics.iter().cloned());
    }
    Diagnostic::sort_deterministic(&mut all_diags);
    let visible_diags = filter_diagnostics(&all_diags, opts.verbose);

    match opts.format {
        RenderFormat::Json => {
            let report = WireGenerateReport {
                entries: entries
                    .iter()
                    .map(|e| WireGenerateEntry {
                        name: e.name.clone(),
                        file: rel_display(&e.file, base_dir),
                        changed: e.changed,
                        export_count: e.export_count,
                        diagnostics: filter_diagnostics(&e.diagnostics, opts.verbose)
                            .into_iter()
                            .map(|d| WireDiagnostic::from_core(d, base_dir))
                            .collect(),
                    })
                    .collect(),
                written,
                unchanged,
                skipped_files,
                diagnostics: visible_diags.into_iter().map(|d| WireDiagnostic::from_core(d, base_dir)).collect(),
                stats: WireStats::from(stats),
            };
            serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_owned())
        }
        RenderFormat::Toon => {
            let outcome = truncate_by_count(entries.to_vec(), opts.limit);
            let rows = outcome
                .kept
                .iter()
                .map(|e| {
                    vec![
                        ToonValue::from(rel_display(&e.file, base_dir)),
                        ToonValue::from(if e.changed { "wrote" } else { "unchanged" }),
                        ToonValue::Int(i64::try_from(e.export_count).unwrap_or(i64::MAX)),
                    ]
                })
                .collect();
            let mut resp = AgentResponse::new("barrels")
                .truncated_section(
                    Section::toon("barrels", vec!["file".to_owned(), "status".to_owned(), "exports".to_owned()], rows),
                    &outcome,
                    format!("pass --limit {}", outcome.total_before),
                )
                .section(Section::kv(
                    "summary",
                    vec![
                        KvItem::new("written", KvValue::Int(i64::try_from(written).unwrap_or(i64::MAX))),
                        KvItem::new("unchanged", KvValue::Int(i64::try_from(unchanged).unwrap_or(i64::MAX))),
                        KvItem::new(
                            "skipped",
                            KvValue::Int(i64::try_from(skipped_files.values().sum::<usize>()).unwrap_or(i64::MAX)),
                        ),
                    ],
                ));

            if !visible_diags.is_empty() {
                resp = append_toon_diagnostics(resp, base_dir, visible_diags, opts.limit);
            }

            if all_diags.iter().any(|d| d.level == DiagnosticLevel::Error) {
                resp = resp.as_error();
            }
            resp.render(MichiFormat::Text)
        }
        RenderFormat::Text => {
            render_generate_text(base_dir, entries, written, unchanged, &skipped_files, &visible_diags, stats, opts)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_generate_text(
    base_dir: &Utf8Path,
    entries: &[EntryGenerateResult],
    written: usize,
    unchanged: usize,
    skipped_files: &BTreeMap<String, usize>,
    visible_diags: &[&Diagnostic],
    stats: &RunStats,
    opts: RenderOptions,
) -> String {
    let mut out = String::new();
    if !opts.quiet {
        if entries.is_empty() {
            push_line(&mut out, "summary: 0 written, 0 unchanged, 0 files skipped");
        } else {
            let outcome = truncate_by_count(entries.to_vec(), opts.limit);
            for entry in &outcome.kept {
                let verb = if entry.changed { "wrote" } else { "unchanged" };
                push_line(
                    &mut out,
                    &format!("{verb} {} ({} exports)", rel_display(&entry.file, base_dir), entry.export_count),
                );
            }
            render_text_truncation_hint(&mut out, &outcome, "barrels", opts.quiet);
            let total_skipped: usize = skipped_files.values().sum();
            if total_skipped > 0 {
                push_line(
                    &mut out,
                    &format!("summary: {written} written, {unchanged} unchanged, {total_skipped} files skipped"),
                );
            }
        }
    }
    render_text_diagnostics(&mut out, base_dir, visible_diags, opts.limit, opts.quiet);
    if let Some(first_warn) = visible_diags.iter().find(|d| d.level == DiagnosticLevel::Warn && d.file.is_some())
        && let Some(file) = &first_warn.file
        && !opts.quiet
    {
        push_line(&mut out, &format!("help: firkin explain {}", rel_display(file, base_dir)));
    }
    if opts.verbose && !opts.quiet {
        push_line(
            &mut out,
            &format!(
                "stats: scanned={}, parsed={}, cache_hits={}, resolvers={}",
                stats.files_scanned, stats.files_parsed, stats.cache_hits, stats.resolvers_created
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
) -> String {
    let stale = entries.iter().filter(|e| !e.in_sync).count();
    let all_in_sync = stale == 0;

    let mut all_diags: Vec<Diagnostic> = project_diagnostics.to_vec();
    for entry in entries {
        all_diags.extend(entry.diagnostics.iter().cloned());
    }
    Diagnostic::sort_deterministic(&mut all_diags);
    let visible_diags = filter_diagnostics(&all_diags, opts.verbose);

    match opts.format {
        RenderFormat::Json => {
            let report = WireVerifyReport {
                in_sync: all_in_sync,
                entries: entries
                    .iter()
                    .map(|e| WireVerifyEntry {
                        name: e.name.clone(),
                        file: rel_display(&e.file, base_dir),
                        in_sync: e.in_sync,
                        diff: e.diff.clone(),
                        missing_exports: e.missing_exports.clone(),
                        extra_exports: e.extra_exports.clone(),
                        diagnostics: filter_diagnostics(&e.diagnostics, opts.verbose)
                            .into_iter()
                            .map(|d| WireDiagnostic::from_core(d, base_dir))
                            .collect(),
                    })
                    .collect(),
                stale,
                diagnostics: visible_diags.into_iter().map(|d| WireDiagnostic::from_core(d, base_dir)).collect(),
                stats: WireStats::from(stats),
            };
            serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_owned())
        }
        RenderFormat::Toon => {
            let mut sorted_entries: Vec<EntryVerifyResult> = entries.to_vec();
            if sorted_entries.len() > opts.limit {
                sorted_entries.sort_by_key(|entry| entry.in_sync);
            }
            let outcome = truncate_by_count(sorted_entries, opts.limit);
            let rows = outcome
                .kept
                .iter()
                .map(|e| {
                    vec![
                        ToonValue::from(rel_display(&e.file, base_dir)),
                        ToonValue::from(if e.in_sync { "ok" } else { "stale" }),
                        ToonValue::Int(i64::try_from(e.missing_exports.len()).unwrap_or(i64::MAX)),
                        ToonValue::Int(i64::try_from(e.extra_exports.len()).unwrap_or(i64::MAX)),
                    ]
                })
                .collect();
            let ok_count = entries.len().saturating_sub(stale);
            let mut resp = AgentResponse::new("verify")
                .truncated_section(
                    Section::toon(
                        "verify",
                        vec!["file".to_owned(), "status".to_owned(), "missing".to_owned(), "extra".to_owned()],
                        rows,
                    ),
                    &outcome,
                    format!("pass --limit {}", outcome.total_before),
                )
                .section(Section::kv(
                    "summary",
                    vec![
                        KvItem::new("inSync", KvValue::Bool(all_in_sync)),
                        KvItem::new("stale", KvValue::Int(i64::try_from(stale).unwrap_or(i64::MAX))),
                        KvItem::new("ok", KvValue::Int(i64::try_from(ok_count).unwrap_or(i64::MAX))),
                    ],
                ));
            if !visible_diags.is_empty() {
                resp = append_toon_diagnostics(resp, base_dir, visible_diags, opts.limit);
            }
            let has_error_diag = all_diags.iter().any(|d| d.level == DiagnosticLevel::Error);
            if stale > 0 || has_error_diag {
                resp = resp.as_error();
            }
            if stale > 0 {
                resp = resp.hint("firkin generate to update");
            }
            resp.render(MichiFormat::Text)
        }
        RenderFormat::Text => {
            let mut out = String::new();
            if entries.is_empty() && !opts.quiet {
                push_line(&mut out, "summary: 0 barrels checked, 0 stale");
            }
            let mut displayed: Vec<&EntryVerifyResult> =
                entries.iter().filter(|entry| !entry.in_sync || !opts.quiet).collect();
            if displayed.len() > opts.limit {
                displayed.sort_by_key(|entry| entry.in_sync);
            }
            let outcome = truncate_by_count(displayed, opts.limit);
            for entry in &outcome.kept {
                if entry.in_sync {
                    push_line(&mut out, &format!("ok {}", rel_display(&entry.file, base_dir)));
                } else {
                    push_line(&mut out, &format!("stale {}", rel_display(&entry.file, base_dir)));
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
            let hidden_stale = stale.saturating_sub(outcome.kept.iter().filter(|e| !e.in_sync).count());
            render_text_truncation_hint(&mut out, &outcome, "barrels", opts.quiet && hidden_stale == 0);
            render_text_diagnostics(&mut out, base_dir, &visible_diags, opts.limit, opts.quiet);
            if stale > 0 && !opts.quiet {
                push_line(&mut out, "help: firkin generate to update");
            }
            out
        }
    }
}

/// Renders an `explain` report for a project and optional specific file query.
pub fn render_explain(plan: &ProjectPlan, query_path: Option<&Utf8Path>, opts: RenderOptions) -> String {
    let report = build_explain_report(plan, query_path);

    match opts.format {
        RenderFormat::Json => serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_owned()),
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
                let entry_outcome = truncate_by_count(report.entries.clone(), opts.limit);
                let entry_rows = entry_outcome
                    .kept
                    .iter()
                    .map(|e| {
                        vec![
                            ToonValue::from(e.name.as_str()),
                            ToonValue::from(e.output.as_str()),
                            ToonValue::from(e.depth.as_str()),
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
                    &entry_outcome,
                    format!("pass --limit {}", entry_outcome.total_before),
                );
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
            }
            resp.render(MichiFormat::Text)
        }
        RenderFormat::Text => {
            if opts.quiet {
                String::new()
            } else {
                render_explain_text(&report, &plan.settings.entries.source)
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
) -> String {
    let mut all_diags = diagnostics.to_vec();
    Diagnostic::sort_deterministic(&mut all_diags);
    let visible_diags = filter_diagnostics(&all_diags, opts.verbose);

    match opts.format {
        RenderFormat::Json => {
            let report = WireExplainWorkspaceReport {
                workspace_root: workspace_root.to_string(),
                projects: plans.iter().map(|plan| build_explain_report(plan, None)).collect(),
                diagnostics: visible_diags.into_iter().map(|d| WireDiagnostic::from_core(d, workspace_root)).collect(),
            };
            serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_owned())
        }
        RenderFormat::Toon => {
            let outcome = truncate_by_count(plans.to_vec(), opts.limit);
            let rows = outcome
                .kept
                .iter()
                .map(|plan| {
                    let report = build_explain_report(plan, None);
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
                &outcome,
                format!("pass --limit {}", outcome.total_before),
            );
            if !visible_diags.is_empty() {
                resp = append_toon_diagnostics(resp, workspace_root, visible_diags, opts.limit);
            }
            if all_diags.iter().any(|d| d.level == DiagnosticLevel::Error) {
                resp = resp.as_error();
            }
            resp.render(MichiFormat::Text)
        }
        RenderFormat::Text => {
            let mut out = String::new();
            if !opts.quiet {
                if plans.is_empty() {
                    push_line(&mut out, "workspace: 0 projects discovered");
                } else {
                    let outcome = truncate_by_count(plans.to_vec(), opts.limit);
                    for (idx, plan) in outcome.kept.iter().enumerate() {
                        if idx > 0 {
                            out.push('\n');
                        }
                        push_line(&mut out, &format!("project: {}", rel_display(&plan.project_root, workspace_root)));
                        let report = build_explain_report(plan, None);
                        out.push_str(&render_explain_text(&report, &plan.settings.entries.source));
                    }
                    render_text_truncation_hint(&mut out, &outcome, "projects", opts.quiet);
                }
            }
            render_text_diagnostics(&mut out, workspace_root, &visible_diags, opts.limit, opts.quiet);
            out
        }
    }
}

fn build_explain_report(plan: &ProjectPlan, query_path: Option<&Utf8Path>) -> WireExplainReport {
    let base = &plan.project_root;
    let settings_list = vec![
        WireExplainSetting {
            setting: "type_format".to_owned(),
            value: plan.settings.type_format.value.to_string(),
            source: plan.settings.type_format.source.to_string(),
        },
        WireExplainSetting {
            setting: "strip_internal".to_owned(),
            value: plan.settings.strip_internal.value.to_string(),
            source: plan.settings.strip_internal.source.to_string(),
        },
        WireExplainSetting {
            setting: "specifier_extension".to_owned(),
            value: plan.settings.specifier_extension.value.to_string(),
            source: plan.settings.specifier_extension.source.to_string(),
        },
        WireExplainSetting {
            setting: "cycles".to_owned(),
            value: plan.settings.cycles.value.to_string(),
            source: plan.settings.cycles.source.to_string(),
        },
        WireExplainSetting {
            setting: "header".to_owned(),
            value: plan.settings.header.value.to_string(),
            source: plan.settings.header.source.to_string(),
        },
    ];

    let matched_files: usize = plan.entries.iter().map(|e| e.matched_files.len()).sum();
    let mut excluded_counts: BTreeMap<ExcludeReason, usize> = BTreeMap::new();
    for entry in &plan.entries {
        for (reason, count) in &entry.excluded_counts {
            *excluded_counts.entry(reason.clone()).or_insert(0) += *count;
        }
    }
    let excluded_map: BTreeMap<String, usize> = excluded_counts.iter().map(|(k, v)| (k.to_string(), *v)).collect();

    let file_query = query_path.map(|q| explain_single_file(plan, q));

    WireExplainReport {
        project_root: plan.project_root.to_string(),
        tsconfig: plan.settings.tsconfig_path.as_deref().map(|p| rel_display(p, base)),
        tsconfig_extends: plan.settings.tsconfig_extends.iter().map(|p| rel_display(p, base)).collect(),
        settings: settings_list,
        entries: plan
            .settings
            .entries
            .value
            .iter()
            .map(|e| WireExplainEntry {
                name: e.name.clone(),
                output: rel_display(&e.output_path, base),
                depth: e.depth.to_string(),
                skipped: e.skipped,
            })
            .collect(),
        matched_files,
        excluded_files: excluded_map,
        file_query,
    }
}

fn append_toon_diagnostics(
    resp: AgentResponse,
    base_dir: &Utf8Path,
    visible_diags: Vec<&Diagnostic>,
    limit: usize,
) -> AgentResponse {
    let diag_outcome = truncate_by_count(visible_diags, limit);
    let diag_rows = diag_outcome
        .kept
        .iter()
        .map(|d| {
            vec![
                ToonValue::from(d.level.to_string()),
                ToonValue::from(d.code.as_str()),
                ToonValue::from(d.file.as_deref().map_or_else(String::new, |p| rel_display(p, base_dir))),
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
        &diag_outcome,
        format!("pass --limit {}", diag_outcome.total_before),
    )
}

fn render_text_diagnostics(
    out: &mut String,
    base_dir: &Utf8Path,
    visible_diags: &[&Diagnostic],
    limit: usize,
    quiet: bool,
) {
    let mut filtered: Vec<&Diagnostic> =
        visible_diags.iter().copied().filter(|d| !quiet || d.level == DiagnosticLevel::Error).collect();
    if filtered.len() > limit {
        filtered.sort_by_key(|d| match d.level {
            DiagnosticLevel::Error => 0u8,
            DiagnosticLevel::Warn => 1u8,
            DiagnosticLevel::Info => 2u8,
        });
    }
    let total_errors = filtered.iter().filter(|d| d.level == DiagnosticLevel::Error).count();
    let outcome = truncate_by_count(filtered, limit);
    for diag in &outcome.kept {
        match &diag.file {
            Some(file) => {
                push_line(out, &format!("{} {}: {}", diag.level, rel_display(file, base_dir), diag.message));
            }
            None => push_line(out, &format!("{} {}", diag.level, diag.message)),
        }
    }
    let hidden_errors =
        total_errors.saturating_sub(outcome.kept.iter().filter(|d| d.level == DiagnosticLevel::Error).count());
    render_text_truncation_hint(out, &outcome, "diagnostics", quiet && hidden_errors == 0);
}

fn render_text_truncation_hint<T>(out: &mut String, outcome: &TruncationOutcome<T>, noun: &str, quiet: bool) {
    if outcome.truncated() && !quiet {
        push_line(
            out,
            &format!(
                "help: showing {} of {} {noun}; pass --limit {}",
                outcome.kept.len(),
                outcome.total_before,
                outcome.total_before
            ),
        );
    }
}

fn push_line(out: &mut String, line: &str) {
    out.push_str(line);
    out.push('\n');
}

fn render_explain_text(report: &WireExplainReport, entries_source: &crate::types::ValueSource) -> String {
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
    let entry_desc: Vec<String> =
        report
            .entries
            .iter()
            .map(|e| {
                if e.skipped {
                    format!("{}={} [skipped]", e.name, e.output)
                } else {
                    format!("{}={}", e.name, e.output)
                }
            })
            .collect();
    push_line(&mut out, &format!("entries: {} ({entries_source})", entry_desc.join(", ")));
    let total_excluded: usize = report.excluded_files.values().sum();
    let reasons: Vec<String> = report.excluded_files.iter().map(|(k, v)| format!("{k} {v}")).collect();
    if reasons.is_empty() {
        push_line(&mut out, &format!("files: {} matched, 0 excluded", report.matched_files));
    } else {
        push_line(
            &mut out,
            &format!("files: {} matched, {} excluded ({})", report.matched_files, total_excluded, reasons.join(", ")),
        );
    }
    out
}

fn explain_single_file(plan: &ProjectPlan, query: &Utf8Path) -> WireFileExplain {
    let (dec, barrel) = explain_file_decision(plan, query);
    let included = dec.entry.is_some();
    WireFileExplain {
        path: dec.path.to_string(),
        included,
        entry: dec.entry,
        barrel: barrel.map(|b| rel_display(&b, &plan.project_root)),
        excluded_by: if included {
            None
        } else {
            Some(dec.excluded_by.map_or_else(|| "outside all entry territories".to_owned(), |r| r.to_string()))
        },
        detail: dec.detail,
    }
}

#[cfg(test)]
mod tests;
