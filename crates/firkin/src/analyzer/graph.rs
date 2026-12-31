//! Per-file analysis that follows transitive `export *` chains, plus cycle and barrel self-import diagnostics.
//!
//! The walk keeps the current path on an explicit stack, so chain depth is bounded by memory, never by the thread
//! stack. A target still on the path is a cycle and is cut there. A finished file's result is shared through the
//! pass's memo and the parse cache whenever no cut below it reached a file above it, so each file's star exports are
//! computed once per pass.

use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use oxc_allocator::Allocator;
use rustc_hash::{FxHashMap, FxHashSet};

use super::cache::ParseCacheKey;
use super::memo::FileFacts;
use super::node::{StarItem, StarNode};
use super::parse::{Binding, BindingMap, OriginRef, ParsedExport, RecordedImport, StarExport, sorted_bindings};
use super::resolve::{
    format_rel_path, is_in_node_modules, is_relative_specifier, normalize_path, resolve_barrel_target,
    resolve_relative_fallback, resolve_star_target,
};
use super::{PerFileOutcome, SharedEnv};
use crate::file_io::{ContentHash, FileStamp, into_utf8_path, normalize_lexical};
use crate::types::{CyclePolicy, Diagnostic, DiagnosticLevel, ExportKind, ExportOrigin, FileExports, RelativePath};

/// Classification of a star re-export target lookup.
pub(super) enum StarResolution {
    Resolved(Utf8PathBuf),
    ExternalPackage,
    UnresolvedBare,
    MissingTarget { tried: Option<Utf8PathBuf> },
}

pub(super) fn analyze_one_file(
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

    let known = env
        .memo
        .node(&norm_path)
        .or_else(|| env.ctx.cache.lookup(&cache_key(env, &norm_path), env.norm_own_barrel.as_deref(), &env.memo));
    let node = if let Some(node) = known {
        // A hit is a root answered by an earlier pass's result, however this pass found it; counting by origin keeps
        // the count independent of thread timing.
        if node.pass != env.memo.pass {
            env.ctx.cache.record_hit();
        }
        node
    } else {
        match env.memo.facts(&norm_path, allocator, env.ctx) {
            Ok(facts) => StarWalk::new(allocator, env).run(norm_path.clone(), facts),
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
        }
    };

    let (mut diagnostics, import_files) = node.unreported(&env.memo);
    for file in import_files {
        diagnostics.extend(barrel_import_diagnostics(&file.path, &file.imports, env));
    }

    PerFileOutcome {
        norm_path,
        file_exports: FileExports {
            rel_path: rel_path.clone(),
            abs_path: abs_path.to_owned(),
            exports: sorted_bindings(node.exports.clone()),
            internal_omitted: node.internal_omitted,
        },
        diagnostics,
        star_cycles: node.star_cycles(),
    }
}

fn cache_key(env: &SharedEnv<'_>, path: &Utf8Path) -> ParseCacheKey {
    (path.to_owned(), env.ctx.strip_internal, env.ctx.tsconfig_key.map(Utf8Path::to_path_buf))
}

/// One file on the walk's current path, accumulating its result.
struct Frame {
    path: Utf8PathBuf,
    facts: Arc<FileFacts>,
    /// Position on the path; the root is 0.
    depth: usize,
    /// Whether the `export *` that led here was `export type *`.
    via_type: bool,
    next_star: usize,
    /// Shallowest path position a cycle cut at or below this file led to.
    low: usize,
    exports: BindingMap,
    items: Vec<StarItem>,
    dir_deps: FxHashMap<Utf8PathBuf, (FileStamp, ContentHash)>,
    skipped_barrel: Option<Utf8PathBuf>,
    cacheable: bool,
    cyclic: bool,
}

impl Frame {
    fn open(path: Utf8PathBuf, facts: Arc<FileFacts>, depth: usize, via_type: bool, norm_root: &Utf8Path) -> Self {
        let mut items = Vec::new();
        let parse = &facts.parse;
        if parse.parse_errors.is_empty() {
            if parse.has_export_assignment {
                items.push(StarItem::Diagnostic(Diagnostic::new(
                    DiagnosticLevel::Warn,
                    "export.unsupported-assignment",
                    "CommonJS `export =` assignment cannot be re-exported as an ES named export; use ES `export` declarations or exclude this file",
                    Some(format_rel_path(&path, norm_root)),
                )));
            }
        } else {
            let joined = parse.parse_errors.join("; ");
            items.push(StarItem::Diagnostic(Diagnostic::new(
                DiagnosticLevel::Error,
                "parse.syntax-error",
                format!("parse error: {joined}; fix the syntax error so exports can be analyzed"),
                Some(format_rel_path(&path, norm_root)),
            )));
        }
        Self {
            path,
            facts,
            depth,
            via_type,
            next_star: 0,
            low: depth,
            exports: BindingMap::default(),
            items,
            dir_deps: FxHashMap::default(),
            skipped_barrel: None,
            cacheable: true,
            cyclic: false,
        }
    }

    /// A file that failed to parse contributes its diagnostic only: no exports, imports or star targets.
    fn parsed(&self) -> bool {
        self.facts.parse.parse_errors.is_empty()
    }

    fn next_star(&mut self) -> Option<&StarExport> {
        if !self.parsed() {
            return None;
        }
        let star = self.facts.parse.star_exports.get(self.next_star)?;
        self.next_star += 1;
        Some(star)
    }

    fn adopt(&mut self, child: Arc<StarNode>, via_type: bool) {
        merge_star_child_exports(&mut self.exports, &child.exports, via_type);
        self.cacheable &= child.cacheable;
        self.cyclic |= child.cyclic;
        self.items.push(StarItem::Child(child));
    }

    fn into_node(self, pass: u64) -> StarNode {
        let imports = if self.parsed() { self.facts.parse.imports.clone() } else { Vec::new() };
        let mut dir_deps: Vec<(Utf8PathBuf, FileStamp, ContentHash)> =
            self.dir_deps.into_iter().map(|(dir, (stamp, hash))| (dir, stamp, hash)).collect();
        dir_deps.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));
        StarNode {
            stamp: self.facts.stamp,
            hash: self.facts.hash,
            path: self.path,
            pass,
            exports: self.exports,
            internal_omitted: self.facts.parse.internal_omitted,
            imports,
            dir_deps,
            items: self.items,
            skipped_barrel: self.skipped_barrel,
            cacheable: self.cacheable,
            cyclic: self.cyclic,
            shareable: self.low >= self.depth,
        }
    }
}

/// What following one `export *` asks of the walk.
enum Step {
    /// The target was handled in place: a diagnostic, a cycle cut, or a result already known.
    Done,
    /// The target must be walked next.
    Descend { target: Utf8PathBuf, facts: Arc<FileFacts>, via_type: bool },
}

/// Iterative `export *` walk from one root file.
struct StarWalk<'w, 'e> {
    allocator: &'w mut Allocator,
    env: &'w SharedEnv<'e>,
    /// Files on the current path, root first.
    path: Vec<Utf8PathBuf>,
    /// Position of each file on the current path.
    on_path: FxHashMap<Utf8PathBuf, usize>,
}

impl<'w, 'e> StarWalk<'w, 'e> {
    fn new(allocator: &'w mut Allocator, env: &'w SharedEnv<'e>) -> Self {
        Self { allocator, env, path: Vec::new(), on_path: FxHashMap::default() }
    }

    fn run(mut self, root_path: Utf8PathBuf, facts: Arc<FileFacts>) -> Arc<StarNode> {
        let mut root = self.open(root_path, facts, false);
        let mut frames: Vec<Frame> = Vec::new();
        loop {
            let top = frames.last_mut().unwrap_or(&mut root);
            if let Some(star) = top.next_star().map(|star| (star.specifier.clone(), star.is_type)) {
                if let Step::Descend { target, facts, via_type } = self.follow(top, &star.0, star.1) {
                    frames.push(self.open(target, facts, via_type));
                }
                continue;
            }
            let Some(done) = frames.pop() else {
                return self.close(root);
            };
            let (low, via_type) = (done.low, done.via_type);
            let node = self.close(done);
            let parent = frames.last_mut().unwrap_or(&mut root);
            parent.low = parent.low.min(low);
            parent.adopt(node, via_type);
        }
    }

    fn open(&mut self, path: Utf8PathBuf, facts: Arc<FileFacts>, via_type: bool) -> Frame {
        let depth = self.path.len();
        self.on_path.insert(path.clone(), depth);
        self.path.push(path.clone());
        let mut frame = Frame::open(path, facts, depth, via_type, &self.env.norm_root);
        if frame.parsed() {
            let facts = Arc::clone(&frame.facts);
            frame.exports = self.bind_parsed_exports(&mut frame, &facts.parse.exports);
        }
        frame
    }

    /// Turns one file's exports into bindings, resolving each re-export or import target to a file.
    fn bind_parsed_exports(&self, frame: &mut Frame, parsed: &FxHashMap<String, ParsedExport>) -> BindingMap {
        let mut targets: FxHashMap<&str, Option<Utf8PathBuf>> = FxHashMap::default();
        let mut bindings = BindingMap::default();
        for (export_name, ParsedExport { kind, origin }) in parsed {
            let origin = match origin {
                OriginRef::Local(local) => Some(ExportOrigin { module: frame.path.clone(), name: local.clone() }),
                OriginRef::Module { specifier, name } => {
                    let target = if let Some(resolved) = targets.get(specifier.as_str()) {
                        resolved.clone()
                    } else {
                        let resolved = self.resolve_origin_module(frame, specifier);
                        targets.insert(specifier, resolved.clone());
                        resolved
                    };
                    target.map(|module| ExportOrigin { module, name: name.clone() })
                }
                OriginRef::Unknown => None,
            };
            bindings.insert(export_name.clone(), Binding { kind: *kind, origin });
        }
        bindings
    }

    /// Resolves a named re-export or import target without the retrying and diagnostics `export *` needs, since an
    /// unresolved origin only means the export cannot be matched with another one.
    fn resolve_origin_module(&self, frame: &mut Frame, specifier: &str) -> Option<Utf8PathBuf> {
        let resolved = if let Some(resolver) = self.env.ctx.resolver
            && let Ok(res) = resolver.resolve_file(frame.path.as_std_path(), specifier)
            && let Ok(utf8) = into_utf8_path(res.into_path_buf())
        {
            Some(normalize_path(&utf8))
        } else if is_relative_specifier(specifier) {
            resolve_relative_fallback(&frame.path, specifier)
        } else {
            None
        };
        let target = resolved?;
        if target.starts_with(&self.env.norm_root) && !is_in_node_modules(&target, &self.env.norm_root) {
            self.record_star_dir_stamps(frame, &target);
        }
        Some(target)
    }

    /// Takes a finished file off the path and publishes its result when no path-dependent cut shaped it.
    fn close(&mut self, frame: Frame) -> Arc<StarNode> {
        self.path.pop();
        self.on_path.remove(&frame.path);
        let node = Arc::new(frame.into_node(self.env.memo.pass));
        if node.shareable {
            self.env.memo.insert_node(&node);
            if node.cacheable {
                self.env.ctx.cache.insert(cache_key(self.env, &node.path), Arc::clone(&node));
            }
        }
        node
    }

    /// Follows one `export *` from `from`, retrying resolution once when the resolver's cached answer names a file
    /// that no longer exists.
    fn follow(&mut self, from: &mut Frame, specifier: &str, is_type: bool) -> Step {
        let mut retry_stale_resolution = true;
        loop {
            let target = match resolve_star_target(&from.path, specifier, self.env.ctx.resolver, &self.env.norm_root) {
                StarResolution::Resolved(target) => target,
                StarResolution::ExternalPackage => {
                    self.push_unresolved_bare_diag(from, specifier);
                    return Step::Done;
                }
                StarResolution::UnresolvedBare => {
                    // Could be a `paths`-aliased target not yet created on disk; skip caching so creation is observed.
                    from.cacheable = false;
                    self.push_unresolved_bare_diag(from, specifier);
                    return Step::Done;
                }
                StarResolution::MissingTarget { tried } => {
                    self.push_missing_target_diag(from, specifier, tried.as_deref());
                    return Step::Done;
                }
            };

            // Never follow `export *` into this entry's own barrel: it would re-import the entry's deleted exports in
            // a zombie-export feedback loop. A peer entry's barrel is an ordinary module and is followed.
            if self.env.norm_own_barrel.as_deref() == Some(target.as_path()) {
                from.skipped_barrel = Some(target);
                return Step::Done;
            }

            self.record_star_dir_stamps(from, &target);

            if let Some(&start) = self.on_path.get(&target) {
                let mut chain = self.path[start..].to_vec();
                chain.push(target);
                from.items.push(StarItem::Cycle(chain));
                from.low = from.low.min(start);
                from.cyclic = true;
                return Step::Done;
            }

            if let Some(known) = self.known_result(&target) {
                from.adopt(known, is_type);
                return Step::Done;
            }

            if let Ok(facts) = self.env.memo.facts(&target, self.allocator, self.env.ctx) {
                return Step::Descend { target, facts, via_type: is_type };
            }
            // In a persistent Session, `oxc_resolver`'s internal FsCache may still point at a deleted file
            // (e.g. `helpers.ts` replaced by `helpers/index.ts`); clear and retry resolution once.
            if retry_stale_resolution && let Some(resolver) = self.env.ctx.resolver {
                resolver.clear_cache();
                retry_stale_resolution = false;
                continue;
            }
            self.push_missing_target_diag(from, specifier, Some(&target));
            return Step::Done;
        }
    }

    /// A finished result for `target` from this pass or the parse cache, when it does not depend on the current path:
    /// a result with a cycle cut is reused only if its walk read no file on the path.
    fn known_result(&self, target: &Utf8Path) -> Option<Arc<StarNode>> {
        let env = self.env;
        let node = env
            .memo
            .node(target)
            .or_else(|| env.ctx.cache.lookup(&cache_key(env, target), env.norm_own_barrel.as_deref(), &env.memo))?;
        if node.cyclic && node.reaches_any(&self.on_path) {
            return None;
        }
        Some(node)
    }

    fn record_star_dir_stamps(&self, from: &mut Frame, target: &Utf8Path) {
        if let Some(dir) = from.path.parent().map(Utf8Path::to_path_buf) {
            self.record_dir_stamp(from, &dir);
        }
        if let Some(parent) = target.parent() {
            self.record_dir_stamp(from, parent);
            // When resolving to `foo/index.ts`, creating a sibling `foo.ts` modifies `foo`'s parent directory.
            if target.file_stem() == Some("index")
                && let Some(grandparent) = parent.parent()
            {
                self.record_dir_stamp(from, grandparent);
            }
        }
    }

    fn record_dir_stamp(&self, from: &mut Frame, dir: &Utf8Path) {
        if from.dir_deps.contains_key(dir) {
            return;
        }
        if let Some(stamp) = self.env.memo.dir_stamp(dir) {
            from.dir_deps.insert(dir.to_owned(), stamp);
        }
    }

    fn push_unresolved_bare_diag(&self, from: &mut Frame, specifier: &str) {
        let file_rel = format_rel_path(&from.path, &self.env.norm_root);
        from.items.push(StarItem::Diagnostic(
            Diagnostic::new(
                DiagnosticLevel::Warn,
                "star.unresolved",
                format!(
                    "cannot enumerate exports from bare specifier `{specifier}` in `export *`; replace with explicit named re-exports"
                ),
                Some(file_rel),
            )
            .with_field("specifier", specifier),
        ));
    }

    fn push_missing_target_diag(&self, from: &mut Frame, specifier: &str, tried: Option<&Utf8Path>) {
        from.cacheable = false;
        let file_rel = format_rel_path(&from.path, &self.env.norm_root);
        let (message, tried_field) = match tried {
            Some(tried_path) => {
                let tried_rel = format_rel_path(tried_path, &self.env.norm_root);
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
        from.items.push(StarItem::Diagnostic(diag));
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

pub(super) fn emit_star_cycle_diagnostics(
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

/// Reports each of `file_path`'s imports that resolves to the entry's own barrel or a peer barrel.
fn barrel_import_diagnostics(file_path: &Utf8Path, imports: &[RecordedImport], env: &SharedEnv<'_>) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let runtime_level = match env.ctx.cycle_policy {
        CyclePolicy::Warn => DiagnosticLevel::Warn,
        CyclePolicy::Error => DiagnosticLevel::Error,
        CyclePolicy::Off => return diagnostics,
    };
    if env.norm_barrels.is_empty() {
        return diagnostics;
    }

    let mut imports = imports.to_vec();
    imports.sort();
    imports.dedup();
    for import in &imports {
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
    diagnostics
}
