//! Parallel TypeScript module analysis using OXC with a content-verified parse cache.
//!
//! Each file is parsed in a thread-local OXC [`Allocator`] that is reset after every file so no arena-borrowed
//! lifetime escapes this module. All returned data is fully owned and deterministically ordered.

use camino::{Utf8Path, Utf8PathBuf};
use oxc_allocator::Allocator;
use oxc_ast::ast::Statement;
use oxc_resolver::Resolver;
use rayon::prelude::{IntoParallelRefIterator, ParallelIterator};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::types::{CyclePolicy, Diagnostic, ExportItem, ExportKind, ExportOrigin, FileExports, RelativePath};

mod cache;
mod facts;
mod graph;
mod memo;
mod node;
mod parse;
mod resolve;

pub use self::cache::ParseCache;
use self::facts::{declared_export, export_declaration_spans};
use self::graph::{analyze_one_file, emit_star_cycle_diagnostics};
use self::memo::RunMemo;
use self::parse::{OriginRef, local_origin, parse_module, record_export_entry, sorted_export_items};
use self::resolve::{normalize_path, normalize_scanned, source_type_for_path};

/// Shared services and policy settings for parallel file analysis.
#[derive(Debug)]
pub struct AnalyzeContext<'a> {
    /// Process-lifetime parse cache shared across entries and runs.
    pub cache: &'a ParseCache,
    /// Optional module resolver configured with the project's `tsconfig.json`.
    pub resolver: Option<&'a Resolver>,
    /// Optional canonical `tsconfig.json` path identifying the active resolver configuration.
    pub tsconfig_key: Option<&'a Utf8Path>,
    /// Whether exports preceded by an `@internal` `JSDoc` block comment are omitted.
    pub strip_internal: bool,
    /// Reporting severity for barrel-induced cycle diagnostics.
    pub cycle_policy: CyclePolicy,
    /// Output path of the entry's own barrel, distinguishing self-imports from peer-barrel imports.
    pub own_barrel: Option<&'a Utf8Path>,
    /// Output paths of the entry's own barrel and peer barrels for self-import and zombie-export protection.
    pub barrel_targets: &'a [Utf8PathBuf],
    /// Project root directory used to format relative paths in diagnostics.
    pub project_root: &'a Utf8Path,
}

/// Deterministic result of analyzing a batch of TypeScript source files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyzeOutput {
    /// Analyzed per-file exports sorted by relative path.
    pub files: Vec<FileExports>,
    /// Deduplicated diagnostics sorted by file, code, and message.
    pub diagnostics: Vec<Diagnostic>,
}

/// Parsed summary of an existing barrel file on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingBarrel {
    /// Exported symbol names and kinds sorted by name.
    pub exports: Vec<ExportItem>,
    /// Number of unnamed `export * from` statements, whose names `exports` cannot list.
    star_exports: usize,
    /// `true` when the file parses cleanly and contains only re-export statements (`export { ... } from`, `export *`, or empty `export {};`).
    pub is_pure_barrel: bool,
}

impl ExistingBarrel {
    /// Number of exports, counting each unnamed `export * from` statement as one.
    #[must_use]
    pub(crate) const fn export_statement_count(&self) -> usize {
        self.exports.len() + self.star_exports
    }
}

/// Pre-normalized shared context derived once before Rayon fan-out.
struct SharedEnv<'a> {
    ctx: &'a AnalyzeContext<'a>,
    norm_root: Utf8PathBuf,
    /// Normalized paths of the files being analyzed, spelled as the scanner found them on disk.
    norm_files: FxHashSet<Utf8PathBuf>,
    norm_own_barrel: Option<Utf8PathBuf>,
    norm_barrels: FxHashSet<Utf8PathBuf>,
    memo: RunMemo,
}

/// Per-file parallel worker outcome before deterministic aggregation.
struct PerFileOutcome {
    norm_path: Utf8PathBuf,
    file_exports: FileExports,
    /// The diagnostics of this file's walk that no other file's outcome in the pass carries.
    diagnostics: Vec<Diagnostic>,
    star_cycles: Vec<Vec<Utf8PathBuf>>,
}

/// Analyzes TypeScript source files in parallel and returns deterministically ordered exports and diagnostics.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::analyzer::{AnalyzeContext, ParseCache, analyze_files};
/// # use firkin::types::CyclePolicy;
/// let cache = ParseCache::new();
/// let ctx = AnalyzeContext {
///     cache: &cache,
///     resolver: None,
///     tsconfig_key: None,
///     strip_internal: false,
///     cycle_policy: CyclePolicy::Warn,
///     own_barrel: None,
///     barrel_targets: &[],
///     project_root: Utf8Path::new("."),
/// };
/// let out = analyze_files(&[], &ctx);
/// assert!(out.files.is_empty());
/// assert!(out.diagnostics.is_empty());
/// ```
pub fn analyze_files(files: &[(RelativePath, Utf8PathBuf)], ctx: &AnalyzeContext<'_>) -> AnalyzeOutput {
    let norm_own_barrel = ctx.own_barrel.map(normalize_path);
    let mut norm_barrels: FxHashSet<Utf8PathBuf> = ctx.barrel_targets.iter().map(|p| normalize_path(p)).collect();
    if let Some(own) = &norm_own_barrel {
        norm_barrels.insert(own.clone());
    }
    let norm_root = normalize_path(ctx.project_root);
    let norm_files = files.iter().map(|(_, abs)| normalize_scanned(abs, &norm_root)).collect();
    let env = SharedEnv { ctx, norm_root, norm_files, norm_own_barrel, norm_barrels, memo: RunMemo::default() };

    let mut per_file: Vec<PerFileOutcome> = files
        .par_iter()
        .map_init(Allocator::default, |allocator, (rel_path, abs_path)| {
            analyze_one_file(allocator, rel_path, abs_path, &env)
        })
        .collect();

    per_file.sort_by(|a, b| a.file_exports.rel_path.cmp(&b.file_exports.rel_path));
    resolve_origin_chains(&mut per_file);

    let mut out_files = Vec::with_capacity(per_file.len());
    let mut diagnostics = Vec::new();
    let mut seen_cycles: FxHashSet<Vec<Utf8PathBuf>> = FxHashSet::default();

    for outcome in per_file {
        out_files.push(outcome.file_exports);
        diagnostics.extend(outcome.diagnostics);
        emit_star_cycle_diagnostics(
            outcome.star_cycles,
            ctx.cycle_policy,
            &env.norm_root,
            &mut seen_cycles,
            &mut diagnostics,
        );
    }

    Diagnostic::sort_deterministic(&mut diagnostics);
    diagnostics.dedup();
    AnalyzeOutput { files: out_files, diagnostics }
}

/// Follows each export's origin through the other analyzed files until it reaches the declaring binding, and makes
/// the export type-only when the declaration or any file on the way exports it as a type.
///
/// A file only knows the next hop of a named re-export (`export { a } from "./b"`), so `b.ts`'s own record of `a`
/// supplies the following hop. Chains are bounded by the number of known bindings, which also breaks re-export loops.
/// A re-export written without `type` says nothing about the binding's kind, so the kind comes from along the chain;
/// a chain that leaves the analyzed files keeps the kind the last analyzed file gave it.
fn resolve_origin_chains(per_file: &mut [PerFileOutcome]) {
    let mut next_hop: FxHashMap<ExportOrigin, ExportOrigin> = FxHashMap::default();
    // Keyed by the name a file exports the binding under, and by the binding a file declares, which may differ.
    let mut exported_kind: FxHashMap<ExportOrigin, ExportKind> = FxHashMap::default();
    let mut declared_kind: FxHashMap<ExportOrigin, ExportKind> = FxHashMap::default();
    for outcome in per_file.iter() {
        for item in &outcome.file_exports.exports {
            let key = ExportOrigin { module: outcome.norm_path.clone(), name: item.name.clone() };
            if let Some(origin) = &item.origin {
                if origin.module == outcome.norm_path {
                    declared_kind
                        .entry(origin.clone())
                        .and_modify(|kind| *kind = kind.merge(item.kind))
                        .or_insert(item.kind);
                }
                if &key != origin {
                    next_hop.insert(key.clone(), origin.clone());
                }
            }
            exported_kind.insert(key, item.kind);
        }
    }
    if next_hop.is_empty() {
        return;
    }
    for outcome in per_file.iter_mut() {
        for item in &mut outcome.file_exports.exports {
            let Some(mut origin) = item.origin.take() else {
                continue;
            };
            let mut is_type = item.kind == ExportKind::Type;
            let mut hops = 0usize;
            while let Some(next) = next_hop.get(&origin)
                && hops < next_hop.len()
            {
                is_type |= exported_kind.get(&origin) == Some(&ExportKind::Type);
                origin = next.clone();
                hops += 1;
            }
            is_type |= declared_kind.get(&origin).or_else(|| exported_kind.get(&origin)) == Some(&ExportKind::Type);
            if is_type {
                item.kind = ExportKind::Type;
            }
            item.origin = Some(origin);
        }
    }
}

/// Parses barrel source text with OXC and classifies its exports and pure-barrel status.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::analyzer::inspect_barrel_source;
/// let barrel = inspect_barrel_source(
///     "export { Button } from \"./button\";\n",
///     Utf8Path::new("index.ts"),
/// );
/// assert!(barrel.is_pure_barrel);
/// assert_eq!(barrel.exports.len(), 1);
/// assert_eq!(barrel.exports[0].name, "Button");
/// ```
pub fn inspect_barrel_source(source: &str, file_hint: &Utf8Path) -> ExistingBarrel {
    let allocator = Allocator::default();
    let source_type = source_type_for_path(file_hint);
    let ret = parse_module(&allocator, source, source_type);
    // Without a module record the file cannot be shown to be a pure barrel, so it is never overwritten.
    let Some(module_record) = &ret.module_record else {
        return ExistingBarrel { exports: Vec::new(), star_exports: 0, is_pure_barrel: false };
    };

    let mut exports_map: FxHashMap<String, ExportKind> = FxHashMap::default();
    for entry in &module_record.local_export_entries {
        record_export_entry(&mut exports_map, &entry.export_name, entry.is_type);
    }
    for entry in &module_record.indirect_export_entries {
        record_export_entry(&mut exports_map, &entry.export_name, entry.is_type);
    }

    let is_pure_barrel = ret.diagnostics.is_empty()
        && !ret.fatal_error
        && ret.program.directives.is_empty()
        && ret.program.body.iter().all(|stmt| match stmt {
            Statement::ExportFromDeclaration(_) | Statement::ExportAllDeclaration(_) => true,
            Statement::ExportNamedDeclaration(decl) => decl.specifiers.is_empty(),
            _ => false,
        });

    let star_exports = module_record.star_export_entries.len();
    ExistingBarrel { exports: sorted_export_items(exports_map), star_exports, is_pure_barrel }
}

/// Returns `true` when `source` declares at least one export of its own instead of only re-exporting.
///
/// Such a file is an implementation module. A file that fails to parse also counts, so it is never mistaken for a
/// barrel that may be regenerated.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::analyzer::declares_own_exports;
/// let path = Utf8Path::new("hash.ts");
/// assert!(declares_own_exports("export function hash() {}\n", path));
/// assert!(!declares_own_exports("export { hash } from \"./hash/impl\";\n", path));
/// assert!(!declares_own_exports("import { a } from \"./a\";\nexport { a };\n", path));
/// ```
#[must_use]
pub fn declares_own_exports(source: &str, file_hint: &Utf8Path) -> bool {
    let allocator = Allocator::default();
    let ret = parse_module(&allocator, source, source_type_for_path(file_hint));
    let Some(module_record) = &ret.module_record else {
        return true;
    };
    if ret.fatal_error || !ret.diagnostics.is_empty() {
        return true;
    }
    let declarations = export_declaration_spans(&ret.program.body);
    module_record.local_export_entries.iter().any(|entry| {
        match local_origin(module_record, &entry.local_name, &entry.export_name) {
            OriginRef::Local(_) => true,
            OriginRef::Module { .. } | OriginRef::Unknown => false,
        }
    }) || module_record.indirect_export_entries.iter().any(|entry| declared_export(&declarations, entry).is_some())
}

/// Reads and parses an existing barrel file from disk.
///
/// # Examples
/// ```no_run
/// # use camino::Utf8Path;
/// # use firkin::analyzer::inspect_existing_barrel;
/// let barrel = inspect_existing_barrel(Utf8Path::new("src/index.ts"))?;
/// assert!(barrel.is_pure_barrel);
/// # Ok::<(), firkin::FirkinError>(())
/// ```
#[cfg(any(test, feature = "internals"))]
pub fn inspect_existing_barrel(path: &Utf8Path) -> crate::error::Result<ExistingBarrel> {
    let snap = crate::file_io::read_snapshot(path)?;
    Ok(inspect_barrel_source(&snap.content, path))
}

#[cfg(test)]
mod tests;
