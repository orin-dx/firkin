//! Program-level semantic facts: overload counts, local declarations and namespace instantiation.

use oxc_ast::ast::{
    ArrayPatternElement, BindingPattern, Comment, Declaration, ExportDefaultDeclarationKind, FunctionType, Statement,
    TSNamespaceDeclaration, TSNamespaceDeclarationBody,
};
use oxc_span::Span;
use oxc_syntax::module_record::ExportEntry;
use rustc_hash::{FxHashMap, FxHashSet};

use super::parse::is_statement_internal;

/// Precomputed AST annotations used to refine `oxc_parser`'s module record for `@internal`
/// stripping, uninstantiated namespaces, and `CommonJS` `export =` assignments.
pub(super) struct ProgramSemantics {
    pub(super) internal_impl_spans: FxHashSet<u32>,
    pub(super) internal_locals: FxHashSet<String>,
    pub(super) export_named_spans: FxHashSet<u32>,
    pub(super) export_declaration_spans: Vec<(Span, bool)>,
    pub(super) export_default_ident_spans: FxHashSet<u32>,
    pub(super) uninstantiated_namespace_spans: FxHashSet<u32>,
    pub(super) uninstantiated_local_namespaces: FxHashSet<String>,
    pub(super) has_export_assignment: bool,
}

#[derive(Default)]
struct OverloadStats {
    overloads: usize,
    internal_overloads: usize,
    impl_spans: Vec<u32>,
    impl_internal: usize,
}

#[derive(Default)]
struct LocalDeclStats {
    total_non_fn: usize,
    internal_non_fn: usize,
    fn_stats: OverloadStats,
    has_runtime_decl: bool,
    has_uninstantiated_ns: bool,
}

pub(super) fn analyze_program_semantics(
    source: &str,
    body: &[Statement<'_>],
    comments: &[Comment],
    strip_internal: bool,
    internal_cache: &mut FxHashMap<u32, bool>,
) -> ProgramSemantics {
    let mut exported_fn_overloads: FxHashMap<String, OverloadStats> = FxHashMap::default();
    let mut local_decls: FxHashMap<String, LocalDeclStats> = FxHashMap::default();
    let mut export_named_spans: FxHashSet<u32> = FxHashSet::default();
    let mut export_default_ident_spans: FxHashSet<u32> = FxHashSet::default();
    let mut uninstantiated_namespace_spans: FxHashSet<u32> = FxHashSet::default();
    let mut has_export_assignment = false;

    for stmt in body {
        match stmt {
            Statement::TSExportAssignment(_) => {
                has_export_assignment = true;
            }
            Statement::ExportNamedDeclaration(decl) => {
                export_named_spans.insert(decl.span.start);
            }
            Statement::ExportDefaultDeclaration(decl) => {
                if matches!(decl.declaration, ExportDefaultDeclarationKind::Identifier(_)) {
                    export_default_ident_spans.insert(decl.span.start);
                }
            }
            Statement::ExportDeclaration(decl) => {
                let is_internal =
                    strip_internal && is_statement_internal(source, comments, decl.span.start, internal_cache);
                match &decl.declaration {
                    Declaration::FunctionDeclaration(func) => {
                        if let Some(id) = &func.id {
                            let stats = exported_fn_overloads.entry(id.name.as_str().to_owned()).or_default();
                            if func.r#type == FunctionType::TSDeclareFunction {
                                stats.overloads += 1;
                                if is_internal {
                                    stats.internal_overloads += 1;
                                }
                            } else {
                                stats.impl_spans.push(decl.span.start);
                                if is_internal {
                                    stats.impl_internal += 1;
                                }
                            }
                        }
                    }
                    Declaration::TSNamespaceDeclaration(ns) if is_uninstantiated_namespace(ns) => {
                        uninstantiated_namespace_spans.insert(decl.span.start);
                    }
                    _ => {}
                }
            }
            other => {
                record_local_declaration(other, source, comments, strip_internal, internal_cache, &mut local_decls);
            }
        }
    }

    let mut internal_impl_spans: FxHashSet<u32> = FxHashSet::default();
    for stats in exported_fn_overloads.values() {
        if stats.overloads > 0 && stats.overloads == stats.internal_overloads {
            for &span in &stats.impl_spans {
                internal_impl_spans.insert(span);
            }
        }
    }

    let mut internal_locals: FxHashSet<String> = FxHashSet::default();
    let mut uninstantiated_local_namespaces: FxHashSet<String> = FxHashSet::default();
    for (name, stats) in local_decls {
        let (fn_total, fn_internal) = if stats.fn_stats.overloads > 0 {
            (stats.fn_stats.overloads, stats.fn_stats.internal_overloads)
        } else {
            (stats.fn_stats.impl_spans.len(), stats.fn_stats.impl_internal)
        };
        let total = stats.total_non_fn + fn_total;
        let internal = stats.internal_non_fn + fn_internal;
        if strip_internal && total > 0 && total == internal {
            internal_locals.insert(name.clone());
        }
        if stats.has_uninstantiated_ns && !stats.has_runtime_decl {
            uninstantiated_local_namespaces.insert(name);
        }
    }

    ProgramSemantics {
        internal_impl_spans,
        internal_locals,
        export_named_spans,
        export_declaration_spans: export_declaration_spans(body),
        export_default_ident_spans,
        uninstantiated_namespace_spans,
        uninstantiated_local_namespaces,
        has_export_assignment,
    }
}

fn record_local_declaration(
    stmt: &Statement<'_>,
    source: &str,
    comments: &[Comment],
    strip_internal: bool,
    internal_cache: &mut FxHashMap<u32, bool>,
    local_decls: &mut FxHashMap<String, LocalDeclStats>,
) {
    match stmt {
        Statement::VariableDeclaration(var) => {
            let is_internal = strip_internal && is_statement_internal(source, comments, var.span.start, internal_cache);
            let mut names = Vec::new();
            for declarator in &var.declarations {
                collect_binding_names(&declarator.id, &mut names);
            }
            for name in names {
                let entry = local_decls.entry(name).or_default();
                entry.total_non_fn += 1;
                if is_internal {
                    entry.internal_non_fn += 1;
                }
                entry.has_runtime_decl = true;
            }
        }
        Statement::FunctionDeclaration(func) => {
            if let Some(id) = &func.id {
                let is_internal =
                    strip_internal && is_statement_internal(source, comments, func.span.start, internal_cache);
                let entry = local_decls.entry(id.name.as_str().to_owned()).or_default();
                entry.has_runtime_decl = true;
                if func.r#type == FunctionType::TSDeclareFunction {
                    entry.fn_stats.overloads += 1;
                    if is_internal {
                        entry.fn_stats.internal_overloads += 1;
                    }
                } else {
                    entry.fn_stats.impl_spans.push(func.span.start);
                    if is_internal {
                        entry.fn_stats.impl_internal += 1;
                    }
                }
            }
        }
        Statement::ClassDeclaration(cls) => {
            if let Some(id) = &cls.id {
                record_simple_local(
                    local_decls,
                    id.name.as_str(),
                    cls.span.start,
                    true,
                    source,
                    comments,
                    strip_internal,
                    internal_cache,
                );
            }
        }
        Statement::TSEnumDeclaration(en) => {
            record_simple_local(
                local_decls,
                en.id.name.as_str(),
                en.span.start,
                true,
                source,
                comments,
                strip_internal,
                internal_cache,
            );
        }
        Statement::TSTypeAliasDeclaration(ty) => {
            record_simple_local(
                local_decls,
                ty.id.name.as_str(),
                ty.span.start,
                false,
                source,
                comments,
                strip_internal,
                internal_cache,
            );
        }
        Statement::TSInterfaceDeclaration(iface) => {
            record_simple_local(
                local_decls,
                iface.id.name.as_str(),
                iface.span.start,
                false,
                source,
                comments,
                strip_internal,
                internal_cache,
            );
        }
        Statement::TSNamespaceDeclaration(ns) => {
            let is_internal = strip_internal && is_statement_internal(source, comments, ns.span.start, internal_cache);
            let entry = local_decls.entry(ns.id.name.as_str().to_owned()).or_default();
            entry.total_non_fn += 1;
            if is_internal {
                entry.internal_non_fn += 1;
            }
            if is_uninstantiated_namespace(ns) {
                entry.has_uninstantiated_ns = true;
            } else {
                entry.has_runtime_decl = true;
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn record_simple_local(
    local_decls: &mut FxHashMap<String, LocalDeclStats>,
    name: &str,
    span_start: u32,
    is_runtime: bool,
    source: &str,
    comments: &[Comment],
    strip_internal: bool,
    internal_cache: &mut FxHashMap<u32, bool>,
) {
    let is_internal = strip_internal && is_statement_internal(source, comments, span_start, internal_cache);
    let entry = local_decls.entry(name.to_owned()).or_default();
    entry.total_non_fn += 1;
    if is_internal {
        entry.internal_non_fn += 1;
    }
    if is_runtime {
        entry.has_runtime_decl = true;
    }
}

fn collect_binding_names(pattern: &BindingPattern<'_>, out: &mut Vec<String>) {
    match pattern {
        BindingPattern::BindingIdentifier(id) => out.push(id.name.as_str().to_owned()),
        BindingPattern::ObjectPattern(obj) => {
            for prop in &obj.properties {
                collect_binding_names(&prop.value, out);
            }
            if let Some(rest) = &obj.rest {
                collect_binding_names(&rest.argument, out);
            }
        }
        BindingPattern::ArrayPattern(arr) => {
            for elem in arr.elements.iter().filter_map(ArrayPatternElement::as_binding_pattern) {
                collect_binding_names(elem, out);
            }
            if let Some(rest) = &arr.rest {
                collect_binding_names(&rest.argument, out);
            }
        }
        BindingPattern::AssignmentPattern(assign) => {
            collect_binding_names(&assign.left, out);
        }
    }
}

fn is_uninstantiated_namespace(ns: &TSNamespaceDeclaration<'_>) -> bool {
    match &ns.body {
        TSNamespaceDeclarationBody::TSNamespaceDeclaration(inner) => is_uninstantiated_namespace(inner),
        TSNamespaceDeclarationBody::TSModuleBlock(block) => block.body.iter().all(is_non_instantiated_namespace_stmt),
    }
}

fn is_non_instantiated_namespace_stmt(stmt: &Statement<'_>) -> bool {
    match stmt {
        // tsc instantiates a namespace for any statement it does not list, a stray `;` included.
        Statement::TSTypeAliasDeclaration(_)
        | Statement::TSInterfaceDeclaration(_)
        | Statement::TSExternalModuleDeclaration(_)
        | Statement::TSGlobalDeclaration(_) => true,
        Statement::TSNamespaceDeclaration(ns) => is_uninstantiated_namespace(ns),
        Statement::ImportDeclaration(import) => import.import_kind.is_type(),
        Statement::TSImportEqualsDeclaration(import) => import.import_kind.is_type(),
        Statement::ExportNamedDeclaration(decl) => decl.export_kind.is_type() || decl.specifiers.is_empty(),
        Statement::ExportFromDeclaration(decl) => decl.export_kind.is_type(),
        Statement::ExportAllDeclaration(decl) => decl.export_kind.is_type(),
        Statement::ExportDeclaration(decl) => match &decl.declaration {
            Declaration::TSTypeAliasDeclaration(_)
            | Declaration::TSInterfaceDeclaration(_)
            | Declaration::TSExternalModuleDeclaration(_)
            | Declaration::TSGlobalDeclaration(_) => true,
            Declaration::TSNamespaceDeclaration(ns) => is_uninstantiated_namespace(ns),
            Declaration::TSImportEqualsDeclaration(import) => import.import_kind.is_type(),
            Declaration::VariableDeclaration(_)
            | Declaration::FunctionDeclaration(_)
            | Declaration::ClassDeclaration(_)
            | Declaration::TSEnumDeclaration(_) => false,
        },
        _ => false,
    }
}

/// Spans of `export <declaration>` statements, each with whether it declares only a type.
///
/// The module record lists a declared export as an indirect re-export of the import when an import shares its name,
/// as in `import type { Foo } from "./types"; export const Foo: Foo = ...`; these spans tell such a declaration apart.
pub(super) fn export_declaration_spans(body: &[Statement<'_>]) -> Vec<(Span, bool)> {
    body.iter()
        .filter_map(|stmt| match stmt {
            Statement::ExportDeclaration(decl) => Some((decl.span, is_non_instantiated_namespace_stmt(stmt))),
            _ => None,
        })
        .collect()
}

/// For an indirect export entry that comes from an `export <declaration>` statement rather than a re-export, that
/// statement's span and whether it declares only a type.
pub(super) fn declared_export(declarations: &[(Span, bool)], entry: &ExportEntry<'_>) -> Option<(Span, bool)> {
    declarations.iter().find(|(decl, _)| decl.start <= entry.span.start && entry.span.end <= decl.end).copied()
}
