//! Parallel TypeScript module analysis using OXC with a content-verified parse cache.
//!
//! Each file is parsed in a thread-local OXC [`Allocator`] that is reset after every file so no arena-borrowed
//! lifetime escapes this module. All returned data is fully owned and deterministically ordered.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use oxc_allocator::Allocator;
use oxc_ast::ast::{
    ArrayPatternElement, BindingPattern, Comment, Declaration, ExportDefaultDeclarationKind, FunctionType, Statement,
    TSNamespaceDeclaration, TSNamespaceDeclarationBody,
};
use oxc_parser::{ParseOptions, Parser, ParserReturn};
use oxc_resolver::Resolver;
use oxc_span::{SourceType, Span};
use oxc_syntax::module_record::{
    ExportEntry, ExportExportName, ExportImportName, ExportLocalName, ImportImportName, ModuleRecord, RequestedModule,
};
use rayon::prelude::{IntoParallelRefIterator, ParallelIterator};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::error::Result;
use crate::file_io::{
    ContentHash, FileSnapshot, FileStamp, canonicalize_best_effort, into_utf8_path, normalize_lexical, read_snapshot,
    read_stamp,
};
use crate::types::{
    CyclePolicy, Diagnostic, DiagnosticLevel, ExportItem, ExportKind, ExportOrigin, FileExports, RelativePath,
};

/// Recorded module specifier import or re-export used for barrel self-import detection.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct RecordedImport {
    specifier: String,
    is_type_only: bool,
}

/// Kind and declaring binding of one export while a file's `export *` chain is walked.
#[derive(Debug, Clone)]
struct Binding {
    kind: ExportKind,
    origin: Option<ExportOrigin>,
}

type BindingMap = FxHashMap<String, Binding>;

/// Owned, cacheable analysis result for a single root file and its transitive `export *` chain.
#[derive(Debug)]
struct CachedAnalysis {
    exports: Vec<ExportItem>,
    internal_omitted: usize,
    imports: Vec<(Utf8PathBuf, RecordedImport)>,
    deps: Vec<(Utf8PathBuf, FileStamp, ContentHash)>,
    dir_deps: Vec<(Utf8PathBuf, FileStamp, ContentHash)>,
    diagnostics: Vec<Diagnostic>,
    star_cycles: Vec<Vec<Utf8PathBuf>>,
}

type ParseCacheKey = (Utf8PathBuf, bool, Option<Utf8PathBuf>);

/// Thread-safe parse cache keyed by normalized file path, `@internal` stripping mode, and tsconfig path.
///
/// Entries record the root file, every transitively visited `export *` target together with their
/// [`FileStamp`] and [`ContentHash`], and parent directory stamps for resolved star targets so
/// newly created shadowing files invalidate cached resolutions.
#[derive(Debug)]
pub struct ParseCache {
    entries: RwLock<FxHashMap<ParseCacheKey, Arc<CachedAnalysis>>>,
    files_parsed: AtomicUsize,
    cache_hits: AtomicUsize,
}

impl Default for ParseCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ParseCache {
    /// Creates an empty [`ParseCache`].
    ///
    /// # Examples
    /// ```
    /// # use firkin::analyzer::ParseCache;
    /// let cache = ParseCache::new();
    /// assert_eq!(cache.stats(), (0, 0));
    /// ```
    pub fn new() -> Self {
        Self {
            entries: RwLock::new(FxHashMap::default()),
            files_parsed: AtomicUsize::new(0),
            cache_hits: AtomicUsize::new(0),
        }
    }

    /// Removes all cached analysis entries.
    ///
    /// # Examples
    /// ```
    /// # use firkin::analyzer::ParseCache;
    /// let cache = ParseCache::new();
    /// cache.clear();
    /// ```
    pub fn clear(&self) {
        let mut guard = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        guard.clear();
    }

    /// Removes cached analysis entries associated with `tsconfig_key`.
    ///
    /// # Examples
    /// ```
    /// # use camino::Utf8Path;
    /// # use firkin::analyzer::ParseCache;
    /// let cache = ParseCache::new();
    /// cache.invalidate_for_tsconfig(Utf8Path::new("/project/tsconfig.json"));
    /// ```
    pub fn invalidate_for_tsconfig(&self, tsconfig_key: &Utf8Path) {
        let mut guard = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        guard.retain(|(_, _, key_ts), _| key_ts.as_deref() != Some(tsconfig_key));
    }

    /// Returns `(files_parsed, cache_hits)` recorded by this cache.
    ///
    /// # Examples
    /// ```
    /// # use firkin::analyzer::ParseCache;
    /// let cache = ParseCache::new();
    /// assert_eq!(cache.stats(), (0, 0));
    /// ```
    pub fn stats(&self) -> (usize, usize) {
        (self.files_parsed.load(Ordering::Relaxed), self.cache_hits.load(Ordering::Relaxed))
    }

    fn lookup(&self, key: &ParseCacheKey) -> Option<Arc<CachedAnalysis>> {
        // Clone the Arc and drop the read lock before touching the filesystem.
        let candidate = {
            let guard = self.entries.read().unwrap_or_else(PoisonError::into_inner);
            guard.get(key).cloned()
        }?;

        for (dir_path, saved_dir_stamp, saved_dir_hash) in &candidate.dir_deps {
            let Ok(current_stamp) = read_stamp(dir_path) else {
                return None;
            };
            if current_stamp == *saved_dir_stamp {
                continue;
            }
            let Ok(current_hash) = hash_dir_entries(dir_path) else {
                return None;
            };
            if current_hash != *saved_dir_hash {
                return None;
            }
        }

        for (dep_path, saved_stamp, saved_hash) in &candidate.deps {
            let Ok(current_stamp) = read_stamp(dep_path) else {
                return None;
            };
            if current_stamp == *saved_stamp {
                continue;
            }
            let Ok(snap) = read_snapshot(dep_path) else {
                return None;
            };
            if snap.hash != *saved_hash {
                return None;
            }
        }

        self.cache_hits.fetch_add(1, Ordering::Relaxed);
        Some(candidate)
    }

    fn insert(&self, key: ParseCacheKey, analysis: Arc<CachedAnalysis>) {
        // Unbounded by design: there is one entry per analyzed file, and a cap would make every pass over a project
        // larger than the cap re-parse files it evicted.
        let mut guard = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        guard.insert(key, analysis);
    }

    fn record_parse(&self) {
        self.files_parsed.fetch_add(1, Ordering::Relaxed);
    }
}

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
    /// `true` when the file parses cleanly and contains only re-export statements (`export { ... } from`, `export *`, or empty `export {};`).
    pub is_pure_barrel: bool,
}

/// Pre-normalized shared context derived once before Rayon fan-out.
struct SharedEnv<'a> {
    ctx: &'a AnalyzeContext<'a>,
    norm_root: Utf8PathBuf,
    norm_own_barrel: Option<Utf8PathBuf>,
    norm_barrels: FxHashSet<Utf8PathBuf>,
}

/// Per-file parallel worker outcome before deterministic aggregation.
struct PerFileOutcome {
    norm_path: Utf8PathBuf,
    file_exports: FileExports,
    diagnostics: Vec<Diagnostic>,
    star_cycles: Vec<Vec<Utf8PathBuf>>,
}

/// Owned representation of a single parsed file's module record.
struct SingleFileParse {
    exports: FxHashMap<String, ParsedExport>,
    internal_omitted: usize,
    star_exports: Vec<StarExport>,
    imports: Vec<RecordedImport>,
    parse_errors: Vec<String>,
    has_export_assignment: bool,
}

/// One export as written in a single file, before its re-export target is resolved.
struct ParsedExport {
    kind: ExportKind,
    origin: OriginRef,
}

/// Where a single file says an export's binding lives.
enum OriginRef {
    /// Declared in this file under the given local name.
    Local(String),
    /// Re-exported or imported from `specifier`, where it is named `name` (`*` for a namespace).
    Module { specifier: String, name: String },
    /// No binding a barrel could compare (for example `import source`).
    Unknown,
}

/// Owned `export *` / `export type *` specifier extracted from a module record.
struct StarExport {
    specifier: String,
    is_type: bool,
}

/// Classification of a star re-export target lookup.
enum StarResolution {
    Resolved(Utf8PathBuf),
    ExternalPackage,
    UnresolvedBare,
    MissingTarget { tried: Option<Utf8PathBuf> },
}

/// Mutable recursion state while following transitive `export *` declarations.
struct StarWalkState<'a> {
    allocator: &'a mut Allocator,
    ctx: &'a AnalyzeContext<'a>,
    norm_root: &'a Utf8Path,
    norm_own_barrel: Option<&'a Utf8Path>,
    stack: Vec<Utf8PathBuf>,
    visited: FxHashMap<Utf8PathBuf, BindingMap>,
    root_internal_omitted: usize,
    deps: FxHashMap<Utf8PathBuf, (FileStamp, ContentHash)>,
    dir_deps: FxHashMap<Utf8PathBuf, (FileStamp, ContentHash)>,
    imports: Vec<(Utf8PathBuf, RecordedImport)>,
    diagnostics: Vec<Diagnostic>,
    star_cycles: Vec<Vec<Utf8PathBuf>>,
    skip_cache: bool,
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
    let env = SharedEnv { ctx, norm_root: normalize_path(ctx.project_root), norm_own_barrel, norm_barrels };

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

/// Follows each export's origin through the other analyzed files until it reaches the declaring binding.
///
/// A file only knows the next hop of a named re-export (`export { a } from "./b"`), so `b.ts`'s own record of `a`
/// supplies the following hop. Chains are bounded by the number of known bindings, which also breaks re-export loops.
fn resolve_origin_chains(per_file: &mut [PerFileOutcome]) {
    let mut next_hop: FxHashMap<ExportOrigin, ExportOrigin> = FxHashMap::default();
    for outcome in per_file.iter() {
        for item in &outcome.file_exports.exports {
            if let Some(origin) = &item.origin {
                let key = ExportOrigin { module: outcome.norm_path.clone(), name: item.name.clone() };
                if &key != origin {
                    next_hop.insert(key, origin.clone());
                }
            }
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
            let mut hops = 0usize;
            while let Some(next) = next_hop.get(&origin)
                && hops < next_hop.len()
            {
                origin = next.clone();
                hops += 1;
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
        return ExistingBarrel { exports: Vec::new(), is_pure_barrel: false };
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

    ExistingBarrel { exports: sorted_export_items(exports_map), is_pure_barrel }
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

/// Spans of `export <declaration>` statements, each with whether it declares only a type.
///
/// The module record lists a declared export as an indirect re-export of the import when an import shares its name,
/// as in `import type { Foo } from "./types"; export const Foo: Foo = ...`; these spans tell such a declaration apart.
fn export_declaration_spans(body: &[Statement<'_>]) -> Vec<(Span, bool)> {
    body.iter()
        .filter_map(|stmt| match stmt {
            Statement::ExportDeclaration(decl) => Some((decl.span, is_non_instantiated_namespace_stmt(stmt))),
            _ => None,
        })
        .collect()
}

/// For an indirect export entry that comes from an `export <declaration>` statement rather than a re-export, that
/// statement's span and whether it declares only a type.
fn declared_export(declarations: &[(Span, bool)], entry: &ExportEntry<'_>) -> Option<(Span, bool)> {
    declarations.iter().find(|(decl, _)| decl.start <= entry.span.start && entry.span.end <= decl.end).copied()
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
pub fn inspect_existing_barrel(path: &Utf8Path) -> Result<ExistingBarrel> {
    let snap = read_snapshot(path)?;
    Ok(inspect_barrel_source(&snap.content, path))
}

fn analyze_one_file(
    allocator: &mut Allocator,
    rel_path: &RelativePath,
    abs_path: &Utf8Path,
    env: &SharedEnv<'_>,
) -> PerFileOutcome {
    // Avoid a `realpath` syscall per file when already anchored beneath the canonical project root.
    let norm_path = if abs_path.is_absolute() && abs_path.starts_with(&env.norm_root) {
        normalize_lexical(abs_path)
    } else {
        normalize_path(abs_path)
    };
    let cache_key = (norm_path.clone(), env.ctx.strip_internal, env.ctx.tsconfig_key.map(Utf8Path::to_path_buf));

    let cached = if let Some(hit) = env.ctx.cache.lookup(&cache_key) {
        hit
    } else {
        let snap = match read_snapshot(&norm_path) {
            Ok(snap) => snap,
            Err(err) => {
                let file_rel = format_rel_path(&norm_path, &env.norm_root);
                let diag = Diagnostic::new(
                    DiagnosticLevel::Error,
                    "io.read-error",
                    format!("failed to read source file: {err}"),
                    Some(file_rel),
                );
                return PerFileOutcome {
                    norm_path,
                    file_exports: FileExports {
                        rel_path: rel_path.clone(),
                        abs_path: abs_path.to_owned(),
                        exports: Vec::new(),
                        internal_omitted: 0,
                    },
                    diagnostics: vec![diag],
                    star_cycles: Vec::new(),
                };
            }
        };

        let mut walk = StarWalkState {
            allocator,
            ctx: env.ctx,
            norm_root: &env.norm_root,
            norm_own_barrel: env.norm_own_barrel.as_deref(),
            stack: Vec::new(),
            visited: FxHashMap::default(),
            root_internal_omitted: 0,
            deps: FxHashMap::default(),
            dir_deps: FxHashMap::default(),
            imports: Vec::new(),
            diagnostics: Vec::new(),
            star_cycles: Vec::new(),
            skip_cache: false,
        };
        let (exports_map, _hit_cycle) = walk.walk_loaded(&norm_path, &snap);

        let mut deps: Vec<(Utf8PathBuf, FileStamp, ContentHash)> =
            walk.deps.into_iter().map(|(p, (stamp, hash))| (p, stamp, hash)).collect();
        deps.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));

        let mut dir_deps: Vec<(Utf8PathBuf, FileStamp, ContentHash)> =
            walk.dir_deps.into_iter().map(|(p, (stamp, hash))| (p, stamp, hash)).collect();
        dir_deps.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));

        let mut imports = walk.imports;
        imports.sort();
        imports.dedup();

        let analysis = Arc::new(CachedAnalysis {
            exports: sorted_bindings(exports_map),
            internal_omitted: walk.root_internal_omitted,
            imports,
            deps,
            dir_deps,
            diagnostics: walk.diagnostics,
            star_cycles: walk.star_cycles,
        });
        if !walk.skip_cache {
            env.ctx.cache.insert(cache_key, Arc::clone(&analysis));
        }
        analysis
    };

    let mut diagnostics = cached.diagnostics.clone();
    check_barrel_self_imports(&cached.imports, env, &mut diagnostics);

    PerFileOutcome {
        norm_path,
        file_exports: FileExports {
            rel_path: rel_path.clone(),
            abs_path: abs_path.to_owned(),
            exports: cached.exports.clone(),
            internal_omitted: cached.internal_omitted,
        },
        diagnostics,
        star_cycles: cached.star_cycles.clone(),
    }
}

impl StarWalkState<'_> {
    fn walk_loaded(&mut self, path: &Utf8Path, snap: &FileSnapshot) -> (BindingMap, bool) {
        self.deps.entry(path.to_owned()).or_insert((snap.stamp, snap.hash));
        self.ctx.cache.record_parse();

        let parsed = parse_single_file(self.allocator, path, &snap.content, self.ctx.strip_internal);
        if !parsed.parse_errors.is_empty() {
            let joined = parsed.parse_errors.join("; ");
            let file_rel = format_rel_path(path, self.norm_root);
            self.diagnostics.push(Diagnostic::new(
                DiagnosticLevel::Error,
                "parse.syntax-error",
                format!("parse error: {joined}; fix the syntax error so exports can be analyzed"),
                Some(file_rel),
            ));
            return (FxHashMap::default(), false);
        }

        if parsed.has_export_assignment {
            let file_rel = format_rel_path(path, self.norm_root);
            self.diagnostics.push(Diagnostic::new(
                DiagnosticLevel::Warn,
                "export.unsupported-assignment",
                "CommonJS `export =` assignment cannot be re-exported as an ES named export; use ES `export` declarations or exclude this file",
                Some(file_rel),
            ));
        }

        for import in parsed.imports {
            self.imports.push((path.to_owned(), import));
        }

        if self.stack.is_empty() {
            self.root_internal_omitted = parsed.internal_omitted;
        }

        let mut exports = self.bind_parsed_exports(path, parsed.exports);
        let mut hit_cycle = false;
        self.stack.push(path.to_owned());

        for star in parsed.star_exports {
            if self.follow_star_export(path, &star, &mut exports) {
                hit_cycle = true;
            }
        }

        self.stack.pop();
        if !hit_cycle {
            self.visited.insert(path.to_owned(), exports.clone());
        }
        (exports, hit_cycle)
    }

    /// Turns one file's exports into bindings, resolving each re-export or import target to a file.
    fn bind_parsed_exports(&mut self, path: &Utf8Path, parsed: FxHashMap<String, ParsedExport>) -> BindingMap {
        let mut targets: FxHashMap<String, Option<Utf8PathBuf>> = FxHashMap::default();
        let mut bindings = BindingMap::default();
        for (export_name, ParsedExport { kind, origin }) in parsed {
            let origin = match origin {
                OriginRef::Local(local) => Some(ExportOrigin { module: path.to_owned(), name: local }),
                OriginRef::Module { specifier, name } => {
                    let target = if let Some(resolved) = targets.get(&specifier) {
                        resolved.clone()
                    } else {
                        let resolved = self.resolve_origin_module(path, &specifier);
                        targets.insert(specifier, resolved.clone());
                        resolved
                    };
                    target.map(|module| ExportOrigin { module, name })
                }
                OriginRef::Unknown => None,
            };
            bindings.insert(export_name, Binding { kind, origin });
        }
        bindings
    }

    /// Resolves a named re-export or import target without the retrying and diagnostics `export *` needs, since an
    /// unresolved origin only means the export cannot be matched with another one.
    fn resolve_origin_module(&mut self, from_file: &Utf8Path, specifier: &str) -> Option<Utf8PathBuf> {
        let resolved = if let Some(resolver) = self.ctx.resolver
            && let Ok(res) = resolver.resolve_file(from_file.as_std_path(), specifier)
            && let Ok(utf8) = into_utf8_path(res.into_path_buf())
        {
            Some(normalize_path(&utf8))
        } else if is_relative_specifier(specifier) {
            resolve_relative_fallback(from_file, specifier)
        } else {
            None
        };
        let target = resolved?;
        if target.starts_with(self.norm_root) && !is_in_node_modules(&target, self.norm_root) {
            self.record_star_dir_stamps(from_file, &target);
        }
        Some(target)
    }

    fn record_star_dir_stamps(&mut self, from_file: &Utf8Path, target: &Utf8Path) {
        if let Some(dir) = from_file.parent() {
            self.record_dir_stamp(dir);
        }
        if let Some(parent) = target.parent() {
            self.record_dir_stamp(parent);
            // When resolving to `foo/index.ts`, creating a sibling `foo.ts` modifies `foo`'s parent directory.
            if target.file_stem() == Some("index")
                && let Some(grandparent) = parent.parent()
            {
                self.record_dir_stamp(grandparent);
            }
        }
    }

    fn record_dir_stamp(&mut self, dir: &Utf8Path) {
        if self.dir_deps.contains_key(dir) {
            return;
        }
        if let (Ok(stamp), Ok(hash)) = (read_stamp(dir), hash_dir_entries(dir)) {
            self.dir_deps.insert(dir.to_owned(), (stamp, hash));
        }
    }

    /// Follows a single `export *` target, returning `true` when it hit an active recursion cycle.
    fn follow_star_export(&mut self, from_file: &Utf8Path, star: &StarExport, exports: &mut BindingMap) -> bool {
        self.follow_star_target(from_file, star, exports, true)
    }

    fn follow_star_target(
        &mut self,
        from_file: &Utf8Path,
        star: &StarExport,
        exports: &mut BindingMap,
        retry_stale_resolution: bool,
    ) -> bool {
        let target = match resolve_star_target(from_file, &star.specifier, self.ctx.resolver, self.norm_root) {
            StarResolution::Resolved(target) => target,
            StarResolution::ExternalPackage => {
                self.push_unresolved_bare_diag(from_file, &star.specifier);
                return false;
            }
            StarResolution::UnresolvedBare => {
                // Could be a `paths`-aliased target not yet created on disk; skip caching so creation is observed.
                self.skip_cache = true;
                self.push_unresolved_bare_diag(from_file, &star.specifier);
                return false;
            }
            StarResolution::MissingTarget { tried } => {
                self.push_missing_target_diag(from_file, &star.specifier, tried.as_deref());
                return false;
            }
        };

        // Never follow `export *` into this entry's own barrel: it would re-import the entry's deleted exports in a
        // zombie-export feedback loop. A peer entry's barrel is an ordinary module and is followed.
        if self.is_own_barrel(&target) {
            return false;
        }

        self.record_star_dir_stamps(from_file, &target);

        if let Some(cycle_start) = self.stack.iter().position(|entry| entry == &target) {
            let mut chain = self.stack[cycle_start..].to_vec();
            chain.push(target);
            self.star_cycles.push(chain);
            return true;
        }

        if let Some(memoized) = self.visited.get(&target) {
            merge_star_child_exports(exports, memoized, star.is_type);
            return false;
        }

        let Ok(target_snap) = read_snapshot(&target) else {
            // In a persistent Session, `oxc_resolver`'s internal FsCache may still point at a deleted file
            // (e.g. `helpers.ts` replaced by `helpers/index.ts`); clear and retry resolution once.
            if retry_stale_resolution && let Some(resolver) = self.ctx.resolver {
                resolver.clear_cache();
                return self.follow_star_target(from_file, star, exports, false);
            }
            self.push_missing_target_diag(from_file, &star.specifier, Some(&target));
            return false;
        };

        let (child_exports, hit_cycle) = self.walk_loaded(&target, &target_snap);
        merge_star_child_exports(exports, &child_exports, star.is_type);
        hit_cycle
    }

    fn is_own_barrel(&self, target: &Utf8Path) -> bool {
        self.norm_own_barrel == Some(target)
    }

    fn push_unresolved_bare_diag(&mut self, from_file: &Utf8Path, specifier: &str) {
        let file_rel = format_rel_path(from_file, self.norm_root);
        self.diagnostics.push(
            Diagnostic::new(
                DiagnosticLevel::Warn,
                "star.unresolved",
                format!(
                    "cannot enumerate exports from bare specifier `{specifier}` in `export *`; replace with explicit named re-exports"
                ),
                Some(file_rel),
            )
            .with_field("specifier", specifier),
        );
    }

    fn push_missing_target_diag(&mut self, from_file: &Utf8Path, specifier: &str, tried: Option<&Utf8Path>) {
        self.skip_cache = true;
        let file_rel = format_rel_path(from_file, self.norm_root);
        let (message, tried_field) = match tried {
            Some(tried_path) => {
                let tried_rel = format_rel_path(tried_path, self.norm_root);
                (
                    format!(
                        "missing target for `export * from \"{specifier}\"` (tried {tried_rel}); verify the path or remove the re-export"
                    ),
                    Some(tried_rel),
                )
            }
            None => (
                format!("missing target for `export * from \"{specifier}\"`; verify the path or remove the re-export"),
                None,
            ),
        };
        let mut diag = Diagnostic::new(DiagnosticLevel::Warn, "star.missing-target", message, Some(file_rel))
            .with_field("specifier", specifier);
        if let Some(tried_rel) = tried_field {
            diag = diag.with_field("tried", tried_rel.as_str());
        }
        self.diagnostics.push(diag);
    }
}

fn merge_star_child_exports(exports: &mut BindingMap, child_exports: &BindingMap, is_type: bool) {
    for (name, child) in child_exports {
        // ECMA-262 specifies that `export *` never forwards `default`.
        if name == "default" {
            continue;
        }
        let kind = if is_type { ExportKind::Type } else { child.kind };
        exports
            .entry(name.clone())
            .and_modify(|existing| existing.kind = existing.kind.merge(kind))
            .or_insert_with(|| Binding { kind, origin: child.origin.clone() });
    }
}

/// Precomputed AST annotations used to refine `oxc_parser`'s module record for `@internal`
/// stripping, uninstantiated namespaces, and `CommonJS` `export =` assignments.
struct ProgramSemantics {
    internal_impl_spans: FxHashSet<u32>,
    internal_locals: FxHashSet<String>,
    export_named_spans: FxHashSet<u32>,
    export_declaration_spans: Vec<(Span, bool)>,
    export_default_ident_spans: FxHashSet<u32>,
    uninstantiated_namespace_spans: FxHashSet<u32>,
    uninstantiated_local_namespaces: FxHashSet<String>,
    has_export_assignment: bool,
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

fn analyze_program_semantics(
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

/// Parses a single source buffer in `allocator`, extracts fully owned data, and resets `allocator`.
fn parse_single_file(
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
            let mut exports: FxHashMap<String, ParsedExport> = FxHashMap::default();
            let mut internal_names: FxHashSet<String> = FxHashSet::default();
            let mut internal_stars = 0usize;

            for entry in &module_record.local_export_entries {
                if strip_internal {
                    let internal = is_statement_internal(
                        source,
                        comments,
                        entry.statement_span.start,
                        &mut internal_cache,
                    ) || semantics.internal_impl_spans.contains(&entry.statement_span.start)
                        || ((semantics.export_named_spans.contains(&entry.statement_span.start)
                            || semantics.export_default_ident_spans.contains(&entry.statement_span.start))
                            && matches!(
                                &entry.local_name,
                                ExportLocalName::Name(local) if semantics.internal_locals.contains(local.name.as_str())
                            ));
                    if internal {
                        if let Some(name) = export_entry_name(&entry.export_name) {
                            internal_names.insert(name.to_owned());
                        }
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
                let origin = local_origin(module_record, &entry.local_name, &entry.export_name);
                record_parsed_export(&mut exports, &entry.export_name, entry.is_type || is_uninstantiated_ns, origin);
            }

            for entry in &module_record.indirect_export_entries {
                let declared = declared_export(&semantics.export_declaration_spans, entry);
                // A declared export's own statement carries its `@internal` tag, not the import it shadows.
                let statement_start = declared.map_or(entry.statement_span.start, |(span, _)| span.start);
                if strip_internal && is_statement_internal(source, comments, statement_start, &mut internal_cache) {
                    if let Some(name) = export_entry_name(&entry.export_name) {
                        internal_names.insert(name.to_owned());
                    }
                    continue;
                }
                let declared_is_type = declared.map(|(_, is_type)| is_type);
                let origin = match (&entry.module_request, &entry.import_name) {
                    _ if declared_is_type.is_some() => export_entry_name(&entry.export_name)
                        .map_or(OriginRef::Unknown, |name| OriginRef::Local(name.to_owned())),
                    (Some(request), ExportImportName::Name(imported)) => OriginRef::Module {
                        specifier: request.name.as_str().to_owned(),
                        name: imported.name.as_str().to_owned(),
                    },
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
                };
                let is_type = declared_is_type.unwrap_or(entry.is_type);
                record_parsed_export(&mut exports, &entry.export_name, is_type, origin);
            }

            let mut star_exports = Vec::new();
            for entry in &module_record.star_export_entries {
                if strip_internal
                    && is_statement_internal(source, comments, entry.statement_span.start, &mut internal_cache)
                {
                    internal_stars += 1;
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
            let internal_omitted =
                internal_names.iter().filter(|name| !exports.contains_key(name.as_str())).count() + internal_stars;

            SingleFileParse {
                exports,
                internal_omitted,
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
                internal_omitted: 0,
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
fn parse_module<'a>(allocator: &'a Allocator, source: &'a str, source_type: SourceType) -> ParserReturn<'a> {
    let options = ParseOptions { enable_ident_hashes: false, build_module_record: true, ..ParseOptions::default() };
    Parser::new(allocator, source, source_type).with_options(options).parse()
}

fn export_entry_name<'a>(export_name: &'a ExportExportName<'_>) -> Option<&'a str> {
    match export_name {
        ExportExportName::Name(n) => Some(n.name.as_str()),
        ExportExportName::Default(_) => Some("default"),
        ExportExportName::Null => None,
    }
}

fn record_export_entry(exports: &mut FxHashMap<String, ExportKind>, export_name: &ExportExportName<'_>, is_type: bool) {
    let Some(name) = export_entry_name(export_name) else {
        return;
    };
    let kind = if is_type { ExportKind::Type } else { ExportKind::Value };
    exports.entry(name.to_owned()).and_modify(|existing| *existing = existing.merge(kind)).or_insert(kind);
}

fn record_parsed_export(
    exports: &mut FxHashMap<String, ParsedExport>,
    export_name: &ExportExportName<'_>,
    is_type: bool,
    origin: OriginRef,
) {
    let Some(name) = export_entry_name(export_name) else {
        return;
    };
    let kind = if is_type { ExportKind::Type } else { ExportKind::Value };
    exports
        .entry(name.to_owned())
        .and_modify(|existing| existing.kind = existing.kind.merge(kind))
        .or_insert(ParsedExport { kind, origin });
}

/// Names the binding a local export refers to, looking through `import { a } from "./x"; export { a }`.
fn local_origin(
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

fn sorted_export_items(exports: FxHashMap<String, ExportKind>) -> Vec<ExportItem> {
    let mut items: Vec<ExportItem> =
        exports.into_iter().map(|(name, kind)| ExportItem { name, kind, origin: None }).collect();
    items.sort_by(|a, b| a.name.cmp(&b.name));
    items
}

fn sorted_bindings(exports: BindingMap) -> Vec<ExportItem> {
    let mut items: Vec<ExportItem> =
        exports.into_iter().map(|(name, Binding { kind, origin })| ExportItem { name, kind, origin }).collect();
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

fn is_statement_internal(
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

fn emit_star_cycle_diagnostics(
    cycles: Vec<Vec<Utf8PathBuf>>,
    policy: CyclePolicy,
    norm_root: &Utf8Path,
    seen_cycles: &mut FxHashSet<Vec<Utf8PathBuf>>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let level = match policy {
        CyclePolicy::Warn => DiagnosticLevel::Warn,
        CyclePolicy::Error => DiagnosticLevel::Error,
        CyclePolicy::Off => return,
    };

    for chain in cycles {
        let Some((_, ring)) = chain.split_last() else {
            continue;
        };
        if ring.is_empty() {
            continue;
        }

        let mut rel_ring: Vec<Utf8PathBuf> = ring.iter().map(|p| format_rel_path(p, norm_root)).collect();
        let min_idx = rel_ring.iter().enumerate().min_by(|(_, a), (_, b)| a.cmp(b)).map_or(0, |(idx, _)| idx);
        rel_ring.rotate_left(min_idx);

        let mut key = rel_ring.clone();
        key.sort();
        key.dedup();
        if !seen_cycles.insert(key) {
            continue;
        }

        let Some(first) = rel_ring.first().cloned() else {
            continue;
        };
        rel_ring.push(first.clone());
        let chain_str = rel_ring.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(" -> ");
        diagnostics.push(
            Diagnostic::new(
                level,
                "cycle.export-star",
                format!("export * cycle: {chain_str}; no exports are collected beyond the cycle cut point"),
                Some(first),
            )
            .with_field("chain", chain_str),
        );
    }
}

fn check_barrel_self_imports(
    imports: &[(Utf8PathBuf, RecordedImport)],
    env: &SharedEnv<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let runtime_level = match env.ctx.cycle_policy {
        CyclePolicy::Warn => DiagnosticLevel::Warn,
        CyclePolicy::Error => DiagnosticLevel::Error,
        CyclePolicy::Off => return,
    };
    if env.norm_barrels.is_empty() {
        return;
    }

    for (file_path, import) in imports {
        let Some(barrel_path) =
            resolve_barrel_target(file_path, &import.specifier, env.ctx.resolver, &env.norm_barrels)
        else {
            continue;
        };

        let file_rel = format_rel_path(file_path, &env.norm_root);
        let barrel_rel = format_rel_path(&barrel_path, &env.norm_root);
        let is_own_barrel = env.norm_own_barrel.as_ref().is_none_or(|own| own == &barrel_path);

        // Type-only imports are erased at emit and cannot create a runtime cycle; runtime imports of any barrel,
        // own or peer, report at the configured severity.
        let level = if import.is_type_only { DiagnosticLevel::Info } else { runtime_level };
        let spec = &import.specifier;
        let (code, message) = match (is_own_barrel, import.is_type_only) {
            (true, true) => (
                "cycle.barrel-self-import",
                format!(
                    "type-only import of barrel {barrel_rel} (specifier `{spec}`); erased at emit, prefer importing the source module directly"
                ),
            ),
            (true, false) => (
                "cycle.barrel-self-import",
                format!(
                    "imports barrel {barrel_rel} (specifier `{spec}`); import the source module directly to avoid circular initialization"
                ),
            ),
            (false, true) => (
                "cycle.peer-barrel-import",
                format!("type-only import of peer barrel {barrel_rel} (specifier `{spec}`); erased at emit"),
            ),
            (false, false) => (
                "cycle.peer-barrel-import",
                format!(
                    "imports peer barrel {barrel_rel} (specifier `{spec}`); import the source module directly to avoid circular initialization"
                ),
            ),
        };

        let mut diag = Diagnostic::new(level, code, message, Some(file_rel.clone()))
            .with_field("file", file_rel.as_str())
            .with_field("barrel", barrel_rel.as_str())
            .with_field("specifier", import.specifier.as_str());
        if import.is_type_only {
            diag = diag.with_field("type_only", "true");
        }
        diagnostics.push(diag);
    }
}

fn resolve_star_target(
    from_file: &Utf8Path,
    specifier: &str,
    resolver: Option<&Resolver>,
    norm_root: &Utf8Path,
) -> StarResolution {
    let is_relative = is_relative_specifier(specifier);

    if let Some(resolver) = resolver {
        let lookup = resolver.resolve_file(from_file.as_std_path(), specifier).or_else(|_| {
            // In a persistent Session, `oxc_resolver`'s internal FsCache may hold a negative lookup
            // from before the target file was created; clear and retry once on miss.
            resolver.clear_cache();
            resolver.resolve_file(from_file.as_std_path(), specifier)
        });
        if let Ok(res) = lookup {
            let Ok(utf8) = into_utf8_path(res.into_path_buf()) else {
                return StarResolution::UnresolvedBare;
            };
            let norm = normalize_path(&utf8);
            // Enforce `follow = "never"` for cross-package `export *`: bare specifiers resolving
            // outside `norm_root` or inside `node_modules` are never followed.
            if !is_relative && (is_in_node_modules(&norm, norm_root) || !norm.starts_with(norm_root)) {
                return StarResolution::ExternalPackage;
            }
            return StarResolution::Resolved(norm);
        }
    }

    if is_relative {
        if let Some(found) = resolve_relative_fallback(from_file, specifier) {
            return StarResolution::Resolved(found);
        }
        let cleaned_spec = strip_query_fragment(specifier);
        let tried = from_file.parent().map(|dir| normalize_path(&dir.join(cleaned_spec)));
        return StarResolution::MissingTarget { tried };
    }

    StarResolution::UnresolvedBare
}

fn resolve_barrel_target(
    from_file: &Utf8Path,
    specifier: &str,
    resolver: Option<&Resolver>,
    norm_barrels: &FxHashSet<Utf8PathBuf>,
) -> Option<Utf8PathBuf> {
    if let Some(resolver) = resolver {
        let lookup = resolver.resolve_file(from_file.as_std_path(), specifier).or_else(|_| {
            resolver.clear_cache();
            resolver.resolve_file(from_file.as_std_path(), specifier)
        });
        if let Ok(res) = lookup
            && let Ok(utf8) = into_utf8_path(res.into_path_buf())
        {
            let norm = normalize_path(&utf8);
            return norm_barrels.contains(&norm).then_some(norm);
        }
    }

    if is_relative_specifier(specifier) {
        if let Some(found) = resolve_relative_fallback(from_file, specifier) {
            return norm_barrels.contains(&found).then_some(found);
        }
        // Check virtual candidates so barrel self-imports are caught even before the barrel exists on disk.
        for candidate in relative_candidate_paths(from_file, specifier) {
            let norm = normalize_path(&candidate);
            if norm_barrels.contains(&norm) {
                return Some(norm);
            }
        }
    }

    None
}

fn resolve_relative_fallback(from_file: &Utf8Path, specifier: &str) -> Option<Utf8PathBuf> {
    for candidate in relative_candidate_paths(from_file, specifier) {
        if candidate.is_file() {
            return Some(normalize_path(&candidate));
        }
    }
    None
}

fn relative_candidate_paths(from_file: &Utf8Path, specifier: &str) -> Vec<Utf8PathBuf> {
    let Some(parent) = from_file.parent() else {
        return Vec::new();
    };
    let cleaned = strip_query_fragment(specifier);
    let base = normalize_lexical(&parent.join(cleaned));
    let base_str = base.as_str();

    let mut candidates = Vec::new();
    if let Some(ext) = base.extension() {
        let stem_len = base_str.len().saturating_sub(ext.len() + 1);
        if let Some(stem) = base_str.get(..stem_len) {
            match ext {
                "js" => {
                    candidates.push(Utf8PathBuf::from(format!("{stem}.ts")));
                    candidates.push(Utf8PathBuf::from(format!("{stem}.tsx")));
                    candidates.push(Utf8PathBuf::from(format!("{stem}.d.ts")));
                    candidates.push(base);
                    return candidates;
                }
                "jsx" => {
                    candidates.push(Utf8PathBuf::from(format!("{stem}.tsx")));
                    candidates.push(Utf8PathBuf::from(format!("{stem}.ts")));
                    candidates.push(base);
                    return candidates;
                }
                "mjs" => {
                    candidates.push(Utf8PathBuf::from(format!("{stem}.mts")));
                    candidates.push(Utf8PathBuf::from(format!("{stem}.d.mts")));
                    candidates.push(base);
                    return candidates;
                }
                "cjs" => {
                    candidates.push(Utf8PathBuf::from(format!("{stem}.cts")));
                    candidates.push(Utf8PathBuf::from(format!("{stem}.d.cts")));
                    candidates.push(base);
                    return candidates;
                }
                _ => {}
            }
        }
    }

    candidates.push(base.clone());
    for ext in ["ts", "tsx", "mts", "cts", "d.ts"] {
        candidates.push(Utf8PathBuf::from(format!("{base_str}.{ext}")));
    }
    for index in ["index.ts", "index.tsx", "index.mts", "index.cts"] {
        candidates.push(base.join(index));
    }
    candidates
}

fn is_relative_specifier(specifier: &str) -> bool {
    specifier == "."
        || specifier == ".."
        || specifier.starts_with("./")
        || specifier.starts_with("../")
        || specifier.starts_with('/')
}

fn strip_query_fragment(specifier: &str) -> &str {
    let without_query = specifier.split_once('?').map_or(specifier, |(head, _)| head);
    without_query.split_once('#').map_or(without_query, |(head, _)| head)
}

fn is_in_node_modules(path: &Utf8Path, norm_root: &Utf8Path) -> bool {
    let inspect = path.strip_prefix(norm_root).unwrap_or(path);
    inspect.components().any(|comp| matches!(comp, Utf8Component::Normal("node_modules")))
}

fn source_type_for_path(path: &Utf8Path) -> SourceType {
    SourceType::from_path(path.as_std_path()).unwrap_or_else(|_err| SourceType::ts())
}

fn normalize_path(path: &Utf8Path) -> Utf8PathBuf {
    canonicalize_best_effort(path)
}

fn hash_dir_entries(dir: &Utf8Path) -> std::io::Result<ContentHash> {
    let mut names: Vec<Vec<u8>> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        names.push(entry.file_name().into_encoded_bytes());
    }
    names.sort();
    let mut hasher = blake3::Hasher::new();
    for name in &names {
        hasher.update(name);
        hasher.update(&[0]);
    }
    Ok(ContentHash::of(hasher.finalize().as_bytes()))
}

fn format_rel_path(path: &Utf8Path, norm_root: &Utf8Path) -> Utf8PathBuf {
    path.strip_prefix(norm_root).unwrap_or(path).to_owned()
}

#[cfg(test)]
mod tests;
