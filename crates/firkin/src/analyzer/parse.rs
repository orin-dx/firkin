//! Single-file OXC parse into an owned module record: exports, star exports, imports and `@internal` detection.

use camino::Utf8Path;
use oxc_allocator::Allocator;
use oxc_ast::ast::Comment;
use oxc_parser::{ParseOptions, Parser, ParserReturn};
use oxc_span::SourceType;
use oxc_syntax::module_record::{ExportExportName, ExportLocalName, ModuleRecord, RequestedModule};
use rustc_hash::FxHashMap;

use super::facts::analyze_program_semantics;
use super::resolve::source_type_for_path;
use crate::types::{ExportItem, ExportKind};

/// Recorded module specifier import or re-export used for barrel self-import detection.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct RecordedImport {
    pub(super) specifier: String,
    pub(super) is_type_only: bool,
}

/// Owned representation of a single parsed file's module record.
pub(super) struct SingleFileParse {
    pub(super) exports: FxHashMap<String, ExportKind>,
    pub(super) star_exports: Vec<StarExport>,
    pub(super) imports: Vec<RecordedImport>,
    pub(super) parse_errors: Vec<String>,
    pub(super) has_export_assignment: bool,
}

/// Owned `export *` / `export type *` specifier extracted from a module record.
pub(super) struct StarExport {
    pub(super) specifier: String,
    pub(super) is_type: bool,
}

/// Parses a single source buffer in `allocator`, extracts fully owned data, and resets `allocator`.
pub(super) fn parse_single_file(
    allocator: &mut Allocator,
    path: &Utf8Path,
    source: &str,
    strip_internal: bool,
) -> SingleFileParse {
    let parsed = {
        let source_type = source_type_for_path(path);
        let ret = parse_module(allocator, source, source_type);

        if let (true, Some(module_record)) = (ret.diagnostics.is_empty(), &ret.module_record) {
            let mut internal_cache: FxHashMap<u32, bool> = FxHashMap::default();
            let comments = &ret.program.comments;
            let semantics =
                analyze_program_semantics(source, &ret.program.body, comments, strip_internal, &mut internal_cache);
            let mut exports: FxHashMap<String, ExportKind> = FxHashMap::default();

            for entry in &module_record.local_export_entries {
                if strip_internal {
                    if is_statement_internal(source, comments, entry.statement_span.start, &mut internal_cache)
                        || semantics.internal_impl_spans.contains(&entry.statement_span.start)
                    {
                        continue;
                    }
                    if (semantics.export_named_spans.contains(&entry.statement_span.start)
                        || semantics.export_default_ident_spans.contains(&entry.statement_span.start))
                        && let ExportLocalName::Name(local) = &entry.local_name
                        && semantics.internal_locals.contains(local.name.as_str())
                    {
                        continue;
                    }
                }
                let is_uninstantiated_ns = semantics
                    .uninstantiated_namespace_spans
                    .contains(&entry.statement_span.start)
                    || (semantics.export_named_spans.contains(&entry.statement_span.start)
                        && matches!(
                            &entry.local_name,
                            ExportLocalName::Name(local) if semantics.uninstantiated_local_namespaces.contains(local.name.as_str())
                        ));
                record_export_entry(&mut exports, &entry.export_name, entry.is_type || is_uninstantiated_ns);
            }

            for entry in &module_record.indirect_export_entries {
                if strip_internal
                    && is_statement_internal(source, comments, entry.statement_span.start, &mut internal_cache)
                {
                    continue;
                }
                record_export_entry(&mut exports, &entry.export_name, entry.is_type);
            }

            let mut star_exports = Vec::new();
            for entry in &module_record.star_export_entries {
                if strip_internal
                    && is_statement_internal(source, comments, entry.statement_span.start, &mut internal_cache)
                {
                    continue;
                }
                if let Some(module_request) = &entry.module_request {
                    star_exports.push(StarExport {
                        specifier: module_request.name.as_str().to_owned(),
                        is_type: entry.is_type,
                    });
                }
            }

            let imports = extract_recorded_imports(module_record);

            SingleFileParse {
                exports,
                star_exports,
                imports,
                parse_errors: Vec::new(),
                has_export_assignment: semantics.has_export_assignment,
            }
        } else {
            let mut parse_errors: Vec<String> = ret.diagnostics.iter().map(ToString::to_string).collect();
            if ret.module_record.is_none() {
                parse_errors.push("parser returned no module record".to_owned());
            }
            SingleFileParse {
                exports: FxHashMap::default(),
                star_exports: Vec::new(),
                imports: Vec::new(),
                parse_errors,
                has_export_assignment: false,
            }
        }
    };

    allocator.reset();
    parsed
}

/// Parses a module with the import/export record built; every export and import below is read from that record.
pub(super) fn parse_module<'a>(allocator: &'a Allocator, source: &'a str, source_type: SourceType) -> ParserReturn<'a> {
    let options = ParseOptions { enable_ident_hashes: false, build_module_record: true, ..ParseOptions::default() };
    Parser::new(allocator, source, source_type).with_options(options).parse()
}

pub(super) fn record_export_entry(
    exports: &mut FxHashMap<String, ExportKind>,
    export_name: &ExportExportName<'_>,
    is_type: bool,
) {
    let name = match export_name {
        ExportExportName::Name(n) => n.name.as_str(),
        ExportExportName::Default(_) => "default",
        ExportExportName::Null => return,
    };
    let kind = if is_type { ExportKind::Type } else { ExportKind::Value };
    exports.entry(name.to_owned()).and_modify(|existing| *existing = existing.merge(kind)).or_insert(kind);
}

pub(super) fn sorted_export_items(exports: FxHashMap<String, ExportKind>) -> Vec<ExportItem> {
    let mut items: Vec<ExportItem> = exports.into_iter().map(|(name, kind)| ExportItem { name, kind }).collect();
    items.sort_by(|a, b| a.name.cmp(&b.name));
    items
}

fn extract_recorded_imports(module_record: &ModuleRecord<'_>) -> Vec<RecordedImport> {
    let mut imports = Vec::with_capacity(module_record.requested_modules.len());

    for (specifier, requests) in &module_record.requested_modules {
        let is_type_only = !requests.is_empty() && requests.iter().all(|req| is_request_type_only(module_record, req));
        imports.push(RecordedImport { specifier: specifier.as_str().to_owned(), is_type_only });
    }

    imports.sort_by(|a, b| a.specifier.cmp(&b.specifier));
    imports
}

fn is_request_type_only(module_record: &ModuleRecord<'_>, req: &RequestedModule) -> bool {
    if req.is_type {
        return true;
    }

    if req.is_import {
        let mut saw_entry = false;
        for entry in &module_record.import_entries {
            if entry.statement_span == req.statement_span {
                saw_entry = true;
                if !entry.is_type {
                    return false;
                }
            }
        }
        return saw_entry;
    }

    let mut saw_entry = false;
    for entry in module_record.indirect_export_entries.iter().chain(module_record.star_export_entries.iter()) {
        if entry.statement_span == req.statement_span {
            saw_entry = true;
            if !entry.is_type {
                return false;
            }
        }
    }
    saw_entry
}

pub(super) fn is_statement_internal(
    source: &str,
    comments: &[Comment],
    stmt_start: u32,
    cache: &mut FxHashMap<u32, bool>,
) -> bool {
    if let Some(&cached) = cache.get(&stmt_start) {
        return cached;
    }

    let result = compute_statement_internal(source, comments, stmt_start);
    cache.insert(stmt_start, result);
    result
}

fn compute_statement_internal(source: &str, comments: &[Comment], stmt_start: u32) -> bool {
    let Ok(mut next_boundary) = usize::try_from(stmt_start) else {
        return false;
    };
    let idx = comments.partition_point(|c| c.span.end <= stmt_start);

    // Walk backward across contiguous leading comments (allowing intervening `//` and `/* ... */`
    // comments such as lint directives) and accept any JSDoc `/** ... */` with `@internal` in tag position.
    for comment in comments[..idx].iter().rev() {
        let Ok(comment_start) = usize::try_from(comment.span.start) else {
            return false;
        };
        let Ok(comment_end) = usize::try_from(comment.span.end) else {
            return false;
        };
        let Some(gap) = source.get(comment_end..next_boundary) else {
            return false;
        };
        if !gap_is_adjacent_whitespace(gap) {
            break;
        }
        if comment.is_block()
            && let Some(comment_text) = source.get(comment_start..comment_end)
            && is_jsdoc_internal_tag(comment_text)
        {
            return true;
        }
        next_boundary = comment_start;
    }

    false
}

fn gap_is_adjacent_whitespace(gap: &str) -> bool {
    let mut newline_count = 0usize;
    for ch in gap.chars() {
        if !ch.is_whitespace() {
            return false;
        }
        if ch == '\n' {
            newline_count += 1;
            if newline_count > 2 {
                return false;
            }
        }
    }
    true
}

/// Returns `true` when `comment_text` is a `JSDoc` `/** ... */` comment containing `@internal`
/// in tag position (at the start of the body or the start of a line after optional `*`).
fn is_jsdoc_internal_tag(comment_text: &str) -> bool {
    if comment_text.len() < 5 || !comment_text.starts_with("/**") || !comment_text.ends_with("*/") {
        return false;
    }
    let body = &comment_text[3..comment_text.len() - 2];
    for line in body.lines() {
        let trimmed = line.trim_start().trim_start_matches('*').trim_start();
        if let Some(rest) = trimmed.strip_prefix("@internal")
            && rest.chars().next().is_none_or(|c| c.is_whitespace() || c == '*')
        {
            return true;
        }
    }
    false
}
