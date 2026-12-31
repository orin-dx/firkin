//! Rendering of `generate` reports in text, JSON and TOON.

use camino::Utf8Path;
use michi::kv::{KvItem, KvValue};
use michi::toon::Value as ToonValue;
use michi::{AgentResponse, OutputFormat as MichiFormat, Section};

use super::wire::{WireGenerateReport, to_pretty_json};
use super::{
    ListWindow, RenderFormat, RenderOptions, append_toon_diagnostics, count_breakdown, push_line,
    render_text_diagnostics, render_text_truncation_hint,
};
use crate::error::Result;
use crate::report::GenerateReport;
use crate::types::{Diagnostic, DiagnosticLevel, EntryGenerateResult, RunStats};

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
