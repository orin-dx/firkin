//! Rendering of `explain` reports for one project or a workspace in text, JSON and TOON.

use camino::Utf8Path;
use michi::kv::{KvItem, KvValue};
use michi::toon::Value as ToonValue;
use michi::{AgentResponse, OutputFormat as MichiFormat, Section};

use super::wire::{WireDiagnostic, WireExplainReport, WireExplainWorkspaceReport, to_pretty_json};
use super::{
    ListWindow, RenderFormat, RenderOptions, append_toon_diagnostics, count_breakdown, push_line,
    render_text_diagnostics, render_text_truncation_hint,
};
use crate::error::Result;
use crate::file_io::rel_display;
use crate::report::{ExplainReport, project_diagnostics_list};
use crate::types::{DepthMode, Diagnostic, DiagnosticLevel, ProjectPlan};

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
                resp = resp.section(Section::kv("omittedExports", count_kv(&report.omitted_exports)));
            }
            if !report.excluded_files.is_empty() {
                resp = resp.section(Section::kv("excluded", count_kv(&report.excluded_files)));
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

/// One `reason: count` item per entry, in key order.
fn count_kv(counts: &std::collections::BTreeMap<String, usize>) -> Vec<KvItem> {
    counts
        .iter()
        .map(|(reason, count)| KvItem::new(reason.clone(), KvValue::Int(i64::try_from(*count).unwrap_or(i64::MAX))))
        .collect()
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
