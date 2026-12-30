//! Rendering of `verify` reports in text, JSON and TOON.

use camino::Utf8Path;
use michi::kv::{KvItem, KvValue};
use michi::toon::Value as ToonValue;
use michi::{AgentResponse, OutputFormat as MichiFormat, Section};

use super::wire::{WireVerifyReport, to_pretty_json};
use super::{
    ListWindow, RenderFormat, RenderOptions, append_toon_diagnostics, push_line, render_text_diagnostics,
    render_text_truncation_hint,
};
use crate::error::Result;
use crate::report::{VerifyEntryReport, VerifyReport};
use crate::types::{Diagnostic, EntryVerifyResult, RunStats};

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
