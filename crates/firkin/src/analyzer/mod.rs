//! Parallel TypeScript module analysis using OXC with a content-verified parse cache.
//!
//! Each file is parsed in a thread-local OXC [`Allocator`] that is reset after every file so no arena-borrowed
//! lifetime escapes this module. All returned data is fully owned and deterministically ordered.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use oxc_allocator::Allocator;
use oxc_ast::ast::{Comment, Statement};
use oxc_parser::{ParseOptions, Parser};
use oxc_resolver::Resolver;
use oxc_span::SourceType;
use oxc_syntax::module_record::{ExportExportName, ModuleRecord, RequestedModule};
use rayon::prelude::{IntoParallelRefIterator, ParallelIterator};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::error::Result;
use crate::file_io::{
    ContentHash, FileSnapshot, FileStamp, canonicalize_utf8, into_utf8_path, read_snapshot, read_stamp,
};
use crate::types::{CyclePolicy, Diagnostic, DiagnosticLevel, ExportItem, ExportKind, FileExports, RelativePath};

/// Recorded module specifier import or re-export used for barrel self-import detection.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedImport {
    specifier: String,
    is_type_only: bool,
}

/// Owned, cacheable analysis result for a single root file and its transitive `export *` chain.
#[derive(Debug)]
struct CachedAnalysis {
    exports: Vec<ExportItem>,
    imports: Vec<RecordedImport>,
    deps: Vec<(Utf8PathBuf, FileStamp, ContentHash)>,
    diagnostics: Vec<Diagnostic>,
    star_cycles: Vec<Vec<Utf8PathBuf>>,
}

/// Thread-safe parse cache keyed by normalized file path and `@internal` stripping mode.
///
/// Entries record the root file and every transitively visited `export *` target together with their
/// [`FileStamp`] and [`ContentHash`]. Lookups validate dependencies outside the read lock, taking a
/// fast `stat` path when timestamps and sizes match and falling back to BLAKE3 hashing when they differ.
#[derive(Debug)]
pub struct ParseCache {
    entries: RwLock<FxHashMap<(Utf8PathBuf, bool), Arc<CachedAnalysis>>>,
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

    fn lookup(&self, key: &(Utf8PathBuf, bool)) -> Option<Arc<CachedAnalysis>> {
        // Clone the Arc and drop the read lock before touching the filesystem.
        let candidate = {
            let guard = self.entries.read().unwrap_or_else(PoisonError::into_inner);
            guard.get(key).cloned()
        }?;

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

    fn insert(&self, key: (Utf8PathBuf, bool), analysis: Arc<CachedAnalysis>) {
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
    /// Whether exports preceded by an `@internal` block comment are omitted.
    pub strip_internal: bool,
    /// Reporting severity for barrel-induced cycle diagnostics.
    pub cycle_policy: CyclePolicy,
    /// Output paths of the entry's own barrel and peer barrels for self-import detection.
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
    /// `true` when the file parses cleanly and contains only re-export statements (`export { ... } from` or `export *`).
    pub is_pure_barrel: bool,
}

/// Pre-normalized shared context derived once before Rayon fan-out.
struct SharedEnv<'a> {
    ctx: &'a AnalyzeContext<'a>,
    norm_root: Utf8PathBuf,
    norm_barrels: FxHashSet<Utf8PathBuf>,
}

/// Per-file parallel worker outcome before deterministic aggregation.
struct PerFileOutcome {
    file_exports: FileExports,
    diagnostics: Vec<Diagnostic>,
    star_cycles: Vec<Vec<Utf8PathBuf>>,
}

/// Owned representation of a single parsed file's module record.
struct SingleFileParse {
    exports: FxHashMap<String, ExportKind>,
    star_exports: Vec<StarExport>,
    imports: Vec<RecordedImport>,
    parse_errors: Vec<String>,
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
    stack: Vec<Utf8PathBuf>,
    deps: FxHashMap<Utf8PathBuf, (FileStamp, ContentHash)>,
    diagnostics: Vec<Diagnostic>,
    star_cycles: Vec<Vec<Utf8PathBuf>>,
    has_missing_target: bool,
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
///     strip_internal: false,
///     cycle_policy: CyclePolicy::Warn,
///     barrel_targets: &[],
///     project_root: Utf8Path::new("."),
/// };
/// let out = analyze_files(&[], &ctx);
/// assert!(out.files.is_empty());
/// assert!(out.diagnostics.is_empty());
/// ```
pub fn analyze_files(files: &[(RelativePath, Utf8PathBuf)], ctx: &AnalyzeContext<'_>) -> AnalyzeOutput {
    let env = SharedEnv {
        ctx,
        norm_root: normalize_path(ctx.project_root),
        norm_barrels: ctx.barrel_targets.iter().map(|p| normalize_path(p)).collect(),
    };

    let mut per_file: Vec<PerFileOutcome> = files
        .par_iter()
        .map_init(Allocator::default, |allocator, (rel_path, abs_path)| {
            analyze_one_file(allocator, rel_path, abs_path, &env)
        })
        .collect();

    per_file.sort_by(|a, b| a.file_exports.rel_path.cmp(&b.file_exports.rel_path));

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
    AnalyzeOutput { files: out_files, diagnostics }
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
    let parse_opts = ParseOptions { enable_ident_hashes: false, ..ParseOptions::default() };
    let ret = Parser::new(&allocator, source, source_type).with_options(parse_opts).parse();

    let mut exports_map: FxHashMap<String, ExportKind> = FxHashMap::default();
    for entry in &ret.module_record.local_export_entries {
        record_export_entry(&mut exports_map, &entry.export_name, entry.is_type);
    }
    for entry in &ret.module_record.indirect_export_entries {
        record_export_entry(&mut exports_map, &entry.export_name, entry.is_type);
    }

    let is_pure_barrel = ret.diagnostics.is_empty()
        && !ret.fatal_error
        && ret.program.directives.is_empty()
        && ret
            .program
            .body
            .iter()
            .all(|stmt| matches!(stmt, Statement::ExportFromDeclaration(_) | Statement::ExportAllDeclaration(_)));

    ExistingBarrel { exports: sorted_export_items(exports_map), is_pure_barrel }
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
        lexical_normalize(abs_path)
    } else {
        normalize_path(abs_path)
    };
    let cache_key = (norm_path.clone(), env.ctx.strip_internal);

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
                    file_exports: FileExports {
                        rel_path: rel_path.clone(),
                        abs_path: abs_path.to_owned(),
                        exports: Vec::new(),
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
            stack: Vec::new(),
            deps: FxHashMap::default(),
            diagnostics: Vec::new(),
            star_cycles: Vec::new(),
            has_missing_target: false,
        };
        let (exports_map, imports) = walk.walk_loaded(&norm_path, &snap, true);

        let mut deps: Vec<(Utf8PathBuf, FileStamp, ContentHash)> =
            walk.deps.into_iter().map(|(p, (stamp, hash))| (p, stamp, hash)).collect();
        deps.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));

        let analysis = Arc::new(CachedAnalysis {
            exports: sorted_export_items(exports_map),
            imports,
            deps,
            diagnostics: walk.diagnostics,
            star_cycles: walk.star_cycles,
        });
        if !walk.has_missing_target {
            env.ctx.cache.insert(cache_key, Arc::clone(&analysis));
        }
        analysis
    };

    let mut diagnostics = cached.diagnostics.clone();
    check_barrel_self_imports(&norm_path, &cached.imports, env, &mut diagnostics);

    PerFileOutcome {
        file_exports: FileExports {
            rel_path: rel_path.clone(),
            abs_path: abs_path.to_owned(),
            exports: cached.exports.clone(),
        },
        diagnostics,
        star_cycles: cached.star_cycles.clone(),
    }
}

impl StarWalkState<'_> {
    fn walk_loaded(
        &mut self,
        path: &Utf8Path,
        snap: &FileSnapshot,
        is_root: bool,
    ) -> (FxHashMap<String, ExportKind>, Vec<RecordedImport>) {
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
            return (FxHashMap::default(), Vec::new());
        }

        let mut exports = parsed.exports;
        self.stack.push(path.to_owned());

        for star in parsed.star_exports {
            self.follow_star_export(path, &star, &mut exports);
        }

        self.stack.pop();
        let imports = if is_root { parsed.imports } else { Vec::new() };
        (exports, imports)
    }

    fn follow_star_export(
        &mut self,
        from_file: &Utf8Path,
        star: &StarExport,
        exports: &mut FxHashMap<String, ExportKind>,
    ) {
        let target = match resolve_star_target(from_file, &star.specifier, self.ctx.resolver, self.norm_root) {
            StarResolution::Resolved(target) => target,
            StarResolution::ExternalPackage => {
                self.push_unresolved_bare_diag(from_file, &star.specifier);
                return;
            }
            StarResolution::UnresolvedBare => {
                // Could be a `paths`-aliased target not yet created on disk; skip caching so creation is observed.
                self.has_missing_target = true;
                self.push_unresolved_bare_diag(from_file, &star.specifier);
                return;
            }
            StarResolution::MissingTarget { tried } => {
                self.push_missing_target_diag(from_file, &star.specifier, tried.as_deref());
                return;
            }
        };

        if let Some(cycle_start) = self.stack.iter().position(|entry| entry == &target) {
            let mut chain = self.stack[cycle_start..].to_vec();
            chain.push(target);
            self.star_cycles.push(chain);
            return;
        }

        let (target, target_snap) = match read_snapshot(&target) {
            Ok(snap) => (target, snap),
            Err(_err) => {
                // In a persistent Session, `oxc_resolver`'s internal FsCache may still point at a deleted file
                // (e.g. `helpers.ts` replaced by `helpers/index.ts`); clear and retry resolution once.
                if let Some(resolver) = self.ctx.resolver {
                    resolver.clear_cache();
                    if let StarResolution::Resolved(retried) =
                        resolve_star_target(from_file, &star.specifier, Some(resolver), self.norm_root)
                        && let Ok(snap) = read_snapshot(&retried)
                    {
                        if let Some(cycle_start) = self.stack.iter().position(|entry| entry == &retried) {
                            let mut chain = self.stack[cycle_start..].to_vec();
                            chain.push(retried);
                            self.star_cycles.push(chain);
                            return;
                        }
                        (retried, snap)
                    } else {
                        self.push_missing_target_diag(from_file, &star.specifier, Some(&target));
                        return;
                    }
                } else {
                    self.push_missing_target_diag(from_file, &star.specifier, Some(&target));
                    return;
                }
            }
        };

        let (child_exports, _child_imports) = self.walk_loaded(&target, &target_snap, false);
        for (name, kind) in child_exports {
            // ECMA-262 specifies that `export *` never forwards `default`.
            if name == "default" {
                continue;
            }
            let effective_kind = if star.is_type { ExportKind::Type } else { kind };
            exports
                .entry(name)
                .and_modify(|existing| *existing = existing.merge(effective_kind))
                .or_insert(effective_kind);
        }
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
        self.has_missing_target = true;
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

/// Parses a single source buffer in `allocator`, extracts fully owned data, and resets `allocator`.
fn parse_single_file(
    allocator: &mut Allocator,
    path: &Utf8Path,
    source: &str,
    strip_internal: bool,
) -> SingleFileParse {
    let parsed = {
        let source_type = source_type_for_path(path);
        let parse_opts = ParseOptions { enable_ident_hashes: false, ..ParseOptions::default() };
        let ret = Parser::new(allocator, source, source_type).with_options(parse_opts).parse();

        if ret.diagnostics.is_empty() {
            let mut internal_cache: FxHashMap<u32, bool> = FxHashMap::default();
            let comments = &ret.program.comments;
            let mut exports: FxHashMap<String, ExportKind> = FxHashMap::default();

            for entry in &ret.module_record.local_export_entries {
                if strip_internal
                    && is_statement_internal(source, comments, entry.statement_span.start, &mut internal_cache)
                {
                    continue;
                }
                record_export_entry(&mut exports, &entry.export_name, entry.is_type);
            }

            for entry in &ret.module_record.indirect_export_entries {
                if strip_internal
                    && is_statement_internal(source, comments, entry.statement_span.start, &mut internal_cache)
                {
                    continue;
                }
                record_export_entry(&mut exports, &entry.export_name, entry.is_type);
            }

            let mut star_exports = Vec::new();
            for entry in &ret.module_record.star_export_entries {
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

            let imports = extract_recorded_imports(&ret.module_record);

            SingleFileParse { exports, star_exports, imports, parse_errors: Vec::new() }
        } else {
            let parse_errors = ret.diagnostics.iter().map(ToString::to_string).collect();
            SingleFileParse {
                exports: FxHashMap::default(),
                star_exports: Vec::new(),
                imports: Vec::new(),
                parse_errors,
            }
        }
    };

    allocator.reset();
    parsed
}

fn record_export_entry(exports: &mut FxHashMap<String, ExportKind>, export_name: &ExportExportName<'_>, is_type: bool) {
    let name = match export_name {
        ExportExportName::Name(n) => n.name.as_str(),
        ExportExportName::Default(_) => "default",
        ExportExportName::Null => return,
    };
    let kind = if is_type { ExportKind::Type } else { ExportKind::Value };
    exports.entry(name.to_owned()).and_modify(|existing| *existing = existing.merge(kind)).or_insert(kind);
}

fn sorted_export_items(exports: FxHashMap<String, ExportKind>) -> Vec<ExportItem> {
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
    let idx = comments.partition_point(|c| c.span.end <= stmt_start);
    let Some(comment) = comments[..idx].iter().rev().find(|c| c.is_block()) else {
        return false;
    };

    let Ok(comment_start) = usize::try_from(comment.span.start) else {
        return false;
    };
    let Ok(comment_end) = usize::try_from(comment.span.end) else {
        return false;
    };
    let Ok(stmt_offset) = usize::try_from(stmt_start) else {
        return false;
    };

    let Some(gap) = source.get(comment_end..stmt_offset) else {
        return false;
    };
    if !gap_is_adjacent_whitespace(gap) {
        return false;
    }

    let Some(comment_text) = source.get(comment_start..comment_end) else {
        return false;
    };
    contains_internal_tag(comment_text)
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

fn contains_internal_tag(text: &str) -> bool {
    const TAG: &str = "@internal";
    let mut offset = 0;
    while let Some(rel) = text[offset..].find(TAG) {
        let start = offset + rel;
        let end = start + TAG.len();
        let before_ok = text[..start].chars().next_back().is_none_or(|c| !c.is_alphanumeric() && c != '_');
        let after_ok = text[end..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if before_ok && after_ok {
            return true;
        }
        offset = end;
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
    file_path: &Utf8Path,
    imports: &[RecordedImport],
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

    let file_rel = format_rel_path(file_path, &env.norm_root);

    for import in imports {
        let Some(barrel_path) =
            resolve_barrel_target(file_path, &import.specifier, env.ctx.resolver, &env.norm_barrels)
        else {
            continue;
        };

        let barrel_rel = format_rel_path(&barrel_path, &env.norm_root);
        let (level, message) = if import.is_type_only {
            (
                DiagnosticLevel::Info,
                format!(
                    "type-only import of barrel {barrel_rel} (specifier `{}`); erased at emit, prefer importing the source module directly",
                    import.specifier
                ),
            )
        } else {
            (
                runtime_level,
                format!(
                    "imports barrel {barrel_rel} (specifier `{}`); import the source module directly to avoid circular initialization",
                    import.specifier
                ),
            )
        };

        diagnostics.push(
            Diagnostic::new(level, "cycle.barrel-self-import", message, Some(file_rel.clone()))
                .with_field("file", file_rel.as_str())
                .with_field("barrel", barrel_rel.as_str())
                .with_field("specifier", import.specifier.as_str()),
        );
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
            if !is_relative && is_in_node_modules(&norm, norm_root) {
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
    if let Some(resolver) = resolver
        && let Ok(res) = resolver.resolve_file(from_file.as_std_path(), specifier)
        && let Ok(utf8) = into_utf8_path(res.into_path_buf())
    {
        let norm = normalize_path(&utf8);
        return norm_barrels.contains(&norm).then_some(norm);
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
    let base = lexical_normalize(&parent.join(cleaned));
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

fn lexical_normalize(path: &Utf8Path) -> Utf8PathBuf {
    let mut out = Utf8PathBuf::new();
    for comp in path.components() {
        match comp {
            Utf8Component::Prefix(prefix) => out.push(prefix.as_str()),
            Utf8Component::RootDir => out.push(comp.as_str()),
            Utf8Component::CurDir => {}
            Utf8Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Utf8Component::Normal(_))) {
                    out.pop();
                } else if !out.is_absolute() {
                    out.push("..");
                }
            }
            Utf8Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn normalize_path(path: &Utf8Path) -> Utf8PathBuf {
    let cleaned = lexical_normalize(path);
    if let Ok(canon) = canonicalize_utf8(&cleaned) {
        return canon;
    }

    let mut suffix = Vec::new();
    let mut cursor = cleaned.as_path();
    while let Some(name) = cursor.file_name() {
        suffix.push(name.to_owned());
        let Some(parent) = cursor.parent() else {
            break;
        };
        if let Ok(mut canon) = canonicalize_utf8(parent) {
            for part in suffix.iter().rev() {
                canon.push(part);
            }
            return canon;
        }
        cursor = parent;
    }

    cleaned
}

fn format_rel_path(path: &Utf8Path, norm_root: &Utf8Path) -> Utf8PathBuf {
    path.strip_prefix(norm_root).unwrap_or(path).to_owned()
}

#[cfg(test)]
mod tests;
