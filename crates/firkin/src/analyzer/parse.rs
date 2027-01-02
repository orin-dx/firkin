//! Single-file OXC parse into an owned module record: exports, star exports, imports and `@internal` detection.

use camino::Utf8Path;
use oxc_allocator::Allocator;
use oxc_ast::ast::Comment;
use oxc_parser::{ParseOptions, Parser, ParserReturn};
use oxc_span::SourceType;
use oxc_syntax::module_record::{
    ExportEntry, ExportExportName, ExportImportName, ExportLocalName, ImportImportName, ModuleRecord, RequestedModule,
};
use rustc_hash::{FxHashMap, FxHashSet};

use super::binding::{Binding, BindingMap};
use super::facts::{analyze_program_semantics, declared_export};
use super::resolve::source_type_for_path;
use super::side_effects::top_level_effect;
use crate::types::{ExportItem, ExportKind, LoadEffect};

/// Recorded module specifier import or re-export used for barrel self-import detection.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct RecordedImport {
    pub(super) specifier: String,
    pub(super) is_type_only: bool,
}

/// One file's module facts: what it exports, re-exports and imports, independent of any entry's policy.
///
/// Every export is kept, with whether an `@internal` tag precedes it; [`Self::published`] applies the policy.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SingleFileParse {
    /// Named exports in module-record order: local exports first, then indirect ones.
    pub(super) exports: Vec<FactExport>,
    pub(super) star_exports: Vec<StarExport>,
    pub(super) imports: Vec<RecordedImport>,
    pub(super) parse_errors: Vec<String>,
    pub(super) has_export_assignment: bool,
    /// The strongest effect a top-level statement may have at load; possible for a file that did not parse.
    pub(super) load_effect: Option<LoadEffect>,
}

/// One export as written in a single file, before its re-export target is resolved.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct FactExport {
    pub(super) name: String,
    pub(super) kind: ExportKind,
    pub(super) origin: OriginRef,
    /// Whether an `@internal` tag marks this export.
    pub(super) internal: bool,
}

/// Where a single file says an export's binding lives.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum OriginRef {
    /// Declared in this file under the given local name.
    Local(String),
    /// Re-exported or imported from `specifier`, where it is named `name` (`*` for a namespace).
    Module { specifier: String, name: String },
    /// No binding a barrel could compare (for example `import source`).
    Unknown,
}

/// A file's exports after the `@internal` policy, merged by name, and how many tagged exports the policy left out.
pub(super) struct Published<'a> {
    pub(super) exports: FxHashMap<&'a str, (ExportKind, &'a OriginRef)>,
    pub(super) internal_omitted: usize,
}

impl SingleFileParse {
    /// Applies `@internal` stripping to this file's own exports. A name is omitted only when every export of it is
    /// tagged; an `@internal` `export *` counts as one omitted export.
    pub(super) fn published(&self, strip_internal: bool) -> Published<'_> {
        let mut exports: FxHashMap<&str, (ExportKind, &OriginRef)> = FxHashMap::default();
        let mut internal_names: FxHashSet<&str> = FxHashSet::default();
        for export in &self.exports {
            if strip_internal && export.internal {
                internal_names.insert(&export.name);
                continue;
            }
            exports
                .entry(&export.name)
                .and_modify(|existing| existing.0 = existing.0.merge(export.kind))
                .or_insert((export.kind, &export.origin));
        }
        let internal_stars =
            if strip_internal { self.star_exports.iter().filter(|star| star.internal).count() } else { 0 };
        let internal_omitted =
            internal_names.iter().filter(|name| !exports.contains_key(*name)).count() + internal_stars;
        Published { exports, internal_omitted }
    }
}

/// Owned `export *` / `export type *` specifier extracted from a module record.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StarExport {
    pub(super) specifier: String,
    pub(super) is_type: bool,
    /// Whether an `@internal` tag marks the statement.
    pub(super) internal: bool,
}

/// Parses a single source buffer in `allocator`, extracts fully owned facts, and resets `allocator`.
pub(super) fn parse_single_file(allocator: &mut Allocator, path: &Utf8Path, source: &str) -> SingleFileParse {
    let parsed = {
        let source_type = source_type_for_path(path);
        let ret = parse_module(allocator, source, source_type);

        if let (true, Some(module_record)) = (ret.diagnostics.is_empty(), &ret.module_record) {
            let mut internal_cache: FxHashMap<u32, bool> = FxHashMap::default();
            let comments = &ret.program.comments;
            // Facts record every tag; whether a tag strips its export is the entry's policy, applied later.
            let semantics = analyze_program_semantics(source, &ret.program.body, comments, &mut internal_cache);
            let mut exports: Vec<FactExport> = Vec::new();

            for entry in &module_record.local_export_entries {
                let internal = is_statement_internal(source, comments, entry.statement_span.start, &mut internal_cache)
                    || semantics.internal_impl_spans.contains(&entry.statement_span.start)
                    || ((semantics.export_named_spans.contains(&entry.statement_span.start)
                        || semantics.export_default_ident_spans.contains(&entry.statement_span.start))
                        && matches!(
                            &entry.local_name,
                            ExportLocalName::Name(local) if semantics.internal_locals.contains(local.name.as_str())
                        ));
                let is_uninstantiated_ns = semantics
                    .uninstantiated_namespace_spans
                    .contains(&entry.statement_span.start)
                    || (semantics.export_named_spans.contains(&entry.statement_span.start)
                        && matches!(
                            &entry.local_name,
                            ExportLocalName::Name(local) if semantics.uninstantiated_local_namespaces.contains(local.name.as_str())
                        ));
                let origin = local_origin(module_record, &entry.local_name, &entry.export_name);
                push_fact_export(
                    &mut exports,
                    &entry.export_name,
                    entry.is_type || is_uninstantiated_ns,
                    origin,
                    internal,
                );
            }

            for entry in &module_record.indirect_export_entries {
                let declared = declared_export(&semantics.export_declaration_spans, entry);
                // A declared export's own statement carries its `@internal` tag, not the import it shadows.
                let statement_start = declared.map_or(entry.statement_span.start, |(span, _)| span.start);
                let internal = is_statement_internal(source, comments, statement_start, &mut internal_cache);
                let declared_is_type = declared.map(|(_, is_type)| is_type);
                let origin = indirect_origin(entry, declared_is_type.is_some());
                let is_type = declared_is_type.unwrap_or(entry.is_type);
                push_fact_export(&mut exports, &entry.export_name, is_type, origin, internal);
            }

            let mut star_exports = Vec::new();
            for entry in &module_record.star_export_entries {
                let internal = is_statement_internal(source, comments, entry.statement_span.start, &mut internal_cache);
                if let Some(module_request) = &entry.module_request {
                    star_exports.push(StarExport {
                        specifier: module_request.name.as_str().to_owned(),
                        is_type: entry.is_type,
                        internal,
                    });
                }
            }

            SingleFileParse {
                exports,
                star_exports,
                imports: extract_recorded_imports(module_record),
                parse_errors: Vec::new(),
                has_export_assignment: semantics.has_export_assignment,
                load_effect: top_level_effect(&ret.program.body),
            }
        } else {
            let mut parse_errors: Vec<String> = ret.diagnostics.iter().map(ToString::to_string).collect();
            if ret.module_record.is_none() {
                parse_errors.push("parser returned no module record".to_owned());
            }
            SingleFileParse {
                exports: Vec::new(),
                star_exports: Vec::new(),
                imports: Vec::new(),
                parse_errors,
                has_export_assignment: false,
                load_effect: Some(LoadEffect::Possible),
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

pub(super) fn export_entry_name<'a>(export_name: &'a ExportExportName<'_>) -> Option<&'a str> {
    match export_name {
        ExportExportName::Name(n) => Some(n.name.as_str()),
        ExportExportName::Default(_) => Some("default"),
        ExportExportName::Null => None,
    }
}

pub(super) fn record_export_entry(
    exports: &mut FxHashMap<String, ExportKind>,
    export_name: &ExportExportName<'_>,
    is_type: bool,
) {
    let Some(name) = export_entry_name(export_name) else {
        return;
    };
    let kind = if is_type { ExportKind::Type } else { ExportKind::Value };
    exports.entry(name.to_owned()).and_modify(|existing| *existing = existing.merge(kind)).or_insert(kind);
}

fn push_fact_export(
    exports: &mut Vec<FactExport>,
    export_name: &ExportExportName<'_>,
    is_type: bool,
    origin: OriginRef,
    internal: bool,
) {
    let Some(name) = export_entry_name(export_name) else {
        return;
    };
    let kind = if is_type { ExportKind::Type } else { ExportKind::Value };
    exports.push(FactExport { name: name.to_owned(), kind, origin, internal });
}

/// Names the binding an indirect export refers to; a `declared` one is the file's own declaration under its name.
fn indirect_origin(entry: &ExportEntry<'_>, declared: bool) -> OriginRef {
    match (&entry.module_request, &entry.import_name) {
        _ if declared => {
            export_entry_name(&entry.export_name).map_or(OriginRef::Unknown, |name| OriginRef::Local(name.to_owned()))
        }
        (Some(request), ExportImportName::Name(imported)) => {
            OriginRef::Module { specifier: request.name.as_str().to_owned(), name: imported.name.as_str().to_owned() }
        }
        (Some(request), ExportImportName::All) => {
            OriginRef::Module { specifier: request.name.as_str().to_owned(), name: "*".to_owned() }
        }
        (
            Some(_) | None,
            ExportImportName::AllButDefault
            | ExportImportName::Null
            | ExportImportName::Source(_)
            | ExportImportName::Name(_)
            | ExportImportName::All,
        ) => OriginRef::Unknown,
    }
}

/// Names the binding a local export refers to, looking through `import { a } from "./x"; export { a }`.
pub(super) fn local_origin(
    module_record: &ModuleRecord<'_>,
    local_name: &ExportLocalName<'_>,
    export_name: &ExportExportName<'_>,
) -> OriginRef {
    let local = match local_name {
        ExportLocalName::Name(name) | ExportLocalName::Default(name) => name.name.as_str(),
        ExportLocalName::Null => {
            return export_entry_name(export_name).map_or(OriginRef::Unknown, |name| OriginRef::Local(name.to_owned()));
        }
    };
    let Some(import) = module_record.import_entries.iter().find(|import| import.local_name.name.as_str() == local)
    else {
        return OriginRef::Local(local.to_owned());
    };
    let imported = match &import.import_name {
        ImportImportName::Name(name) => name.name.as_str(),
        ImportImportName::Default(_) => "default",
        ImportImportName::NamespaceObject => "*",
        ImportImportName::Source(_) => return OriginRef::Unknown,
    };
    OriginRef::Module { specifier: import.module_request.name.as_str().to_owned(), name: imported.to_owned() }
}

pub(super) fn sorted_export_items(exports: FxHashMap<String, ExportKind>) -> Vec<ExportItem> {
    let mut items: Vec<ExportItem> =
        exports.into_iter().map(|(name, kind)| ExportItem { name, kind, origin: None }).collect();
    items.sort_by(|a, b| a.name.cmp(&b.name));
    items
}

pub(super) fn sorted_bindings(exports: BindingMap) -> Vec<ExportItem> {
    let mut items: Vec<ExportItem> =
        exports.into_iter().map(|(name, Binding { kind, origin, .. })| ExportItem { name, kind, origin }).collect();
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
