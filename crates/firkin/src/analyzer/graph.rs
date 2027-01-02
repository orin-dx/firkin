//! Per-file analysis that follows export edges to each export's binding, plus cycle and barrel self-import diagnostics.
//!
//! The walk follows `export *` targets and the files named re-exports name, so every export resolves to the file that
//! declares it. It applies the entry's policy to each file's cached facts: it drops `@internal` exports and `export *`
//! declarations when stripping is on, and never follows an export edge into the entry's own barrel, counting the
//! skipped `export *`. It keeps the current path on an explicit stack, so chain depth is bounded by memory, never by
//! the thread stack. A target still on the path is a cycle and is cut there; only an `export *` cycle is reported,
//! since modules may legally re-export each other's names. A finished file's result is shared through the pass's memo
//! whenever no cut below it reached a file above it, so each file's exports are computed once per pass.

use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use oxc_allocator::Allocator;
use oxc_span::SourceType;
use rustc_hash::{FxHashMap, FxHashSet};

use super::binding::{Binding, BindingMap, ExportTable, ResolvedExports};
use super::diagnose::{ambiguous_star_diagnostic, barrel_import_diagnostics};
use super::memo::FileFacts;
use super::node::{StarItem, StarNode};
use super::parse::{OriginRef, StarExport, sorted_bindings};
use super::resolve::{
    format_rel_path, is_declaration_file, is_in_node_modules, is_relative_specifier, normalize_resolved,
    normalize_scanned, relative_target_path, resolve_planned_barrel, resolve_relative_fallback, resolve_star_target,
};
use super::{PerFileOutcome, SharedEnv};
use crate::file_io::into_utf8_path;
use crate::types::{
    Diagnostic, DiagnosticCode, DiagnosticLevel, ExportKind, ExportOrigin, FileExports, FollowPolicy, RelativePath,
};

/// Classification of a star re-export target lookup.
pub(super) enum StarResolution {
    Resolved(Utf8PathBuf),
    ExternalPackage,
    /// A bare specifier resolved, after symlinks, outside the project and every `node_modules` directory.
    WorkspacePackage(Utf8PathBuf),
    UnresolvedBare,
    MissingTarget {
        tried: Option<Utf8PathBuf>,
    },
}

pub(super) fn analyze_one_file(
    allocator: &mut Allocator,
    rel_path: &RelativePath,
    abs_path: &Utf8Path,
    env: &SharedEnv<'_>,
) -> PerFileOutcome {
    let norm_path = normalize_scanned(abs_path, &env.norm_root);

    let node = if let Some(node) = env.memo.node(&norm_path) {
        node
    } else {
        match env.memo.facts(&norm_path, allocator, env.ctx) {
            Ok(facts) => StarWalk::new(allocator, env).run(norm_path.clone(), facts),
            Err(err) => {
                let file_rel = format_rel_path(&norm_path, &env.norm_root);
                let diag = Diagnostic::new(
                    DiagnosticLevel::Error,
                    DiagnosticCode::IoReadError,
                    format!("failed to read source file: {err}"),
                    Some(file_rel),
                );
                return PerFileOutcome {
                    file_exports: FileExports {
                        rel_path: rel_path.clone(),
                        abs_path: abs_path.to_owned(),
                        module: norm_path,
                        exports: Vec::new(),
                        internal_omitted: 0,
                        own_barrel_skipped: 0,
                        star_cycle_skipped: 0,
                    },
                    diagnostics: vec![diag],
                    star_cycles: Vec::new(),
                    cycle_bound: FxHashSet::default(),
                };
            }
        }
    };

    let (mut diagnostics, import_files) = node.unreported(&env.memo);
    for file in import_files {
        diagnostics.extend(barrel_import_diagnostics(&file.path, &file.imports, env));
    }

    let cycle_bound = node
        .bindings
        .exports
        .iter()
        .filter(|(_, binding)| binding.through_cycle)
        .map(|(name, _)| name.clone())
        .collect();
    PerFileOutcome {
        file_exports: FileExports {
            rel_path: rel_path.clone(),
            abs_path: abs_path.to_owned(),
            module: norm_path,
            exports: sorted_bindings(node.bindings.exports.clone()),
            internal_omitted: node.internal_omitted,
            own_barrel_skipped: node.own_barrel_skipped,
            star_cycle_skipped: 0,
        },
        diagnostics,
        star_cycles: node.star_cycles(),
        cycle_bound,
    }
}

/// The export edge that led the walk to a file.
#[derive(Clone, Copy)]
enum Edge {
    /// `export *`, or `export type *` when `type_only`.
    Star { type_only: bool },
    /// A named re-export, followed only to resolve its binding.
    Named,
}

/// One file on the walk's current path, accumulating its result.
struct Frame {
    path: Utf8PathBuf,
    facts: Arc<FileFacts>,
    /// Position on the path; the root is 0.
    depth: usize,
    edge: Edge,
    next_star: usize,
    /// Files this file's named re-exports name, sorted; `next_named` is the next one to follow.
    named_targets: Vec<Utf8PathBuf>,
    next_named: usize,
    /// Shallowest path position a cycle cut at or below this file led to.
    low: usize,
    table: ExportTable,
    internal_omitted: usize,
    own_barrel_skipped: usize,
    items: Vec<StarItem>,
    cyclic: bool,
}

impl Frame {
    fn open(path: Utf8PathBuf, facts: Arc<FileFacts>, depth: usize, edge: Edge, norm_root: &Utf8Path) -> Self {
        let mut items = Vec::new();
        let parse = &facts.parse;
        if parse.parse_errors.is_empty() {
            if parse.has_export_assignment {
                items.push(StarItem::Diagnostic(Diagnostic::new(
                    DiagnosticLevel::Warn,
                    DiagnosticCode::ExportUnsupportedAssignment,
                    "CommonJS `export =` assignment cannot be re-exported as an ES named export; use ES `export` declarations or exclude this file",
                    Some(format_rel_path(&path, norm_root)),
                )));
            }
        } else {
            let joined = parse.parse_errors.join("; ");
            items.push(StarItem::Diagnostic(Diagnostic::new(
                DiagnosticLevel::Error,
                DiagnosticCode::ParseSyntaxError,
                format!("parse error: {joined}; fix the syntax error so exports can be analyzed"),
                Some(format_rel_path(&path, norm_root)),
            )));
        }
        Self {
            path,
            facts,
            depth,
            edge,
            next_star: 0,
            named_targets: Vec::new(),
            next_named: 0,
            low: depth,
            table: ExportTable::default(),
            internal_omitted: 0,
            own_barrel_skipped: 0,
            items,
            cyclic: false,
        }
    }

    /// A file that failed to parse contributes its diagnostic only: no exports, imports or star targets.
    fn parsed(&self) -> bool {
        self.facts.parse.parse_errors.is_empty()
    }

    /// The next `export *` to follow; with `strip_internal`, tagged ones are passed over, as the policy counted them.
    fn next_star(&mut self, strip_internal: bool) -> Option<&StarExport> {
        if !self.parsed() {
            return None;
        }
        loop {
            let star = self.facts.parse.star_exports.get(self.next_star)?;
            self.next_star += 1;
            if !(strip_internal && star.internal) {
                return Some(star);
            }
        }
    }

    /// The next file a named re-export names that the walk has not yet followed from here.
    fn next_named(&mut self) -> Option<Utf8PathBuf> {
        let target = self.named_targets.get(self.next_named)?.clone();
        self.next_named += 1;
        Some(target)
    }

    /// Whether `target`'s result is already held, from an `export *` of it or an earlier named re-export.
    fn holds(&self, target: &Utf8Path) -> bool {
        self.items.iter().any(|item| match item {
            StarItem::Child(child) | StarItem::Named(child) => child.path == target,
            StarItem::Diagnostic(_) | StarItem::Cycle(_) => false,
        })
    }

    fn adopt(&mut self, child: Arc<StarNode>, edge: Edge, norm_root: &Utf8Path) {
        self.cyclic |= child.cyclic;
        match edge {
            Edge::Star { type_only } => {
                for conflict in self.table.merge_star(&child.bindings, type_only) {
                    let diag = ambiguous_star_diagnostic(&self.path, &conflict, norm_root);
                    self.items.push(StarItem::Diagnostic(diag));
                }
                self.items.push(StarItem::Child(child));
            }
            Edge::Named => self.items.push(StarItem::Named(child)),
        }
    }

    fn into_node(self) -> StarNode {
        let imports = if self.parsed() { self.facts.parse.imports.clone() } else { Vec::new() };
        let mut targets: FxHashMap<Utf8PathBuf, &ResolvedExports> = FxHashMap::default();
        for item in &self.items {
            match item {
                StarItem::Child(child) | StarItem::Named(child) => {
                    targets.insert(child.path.clone(), &child.bindings);
                }
                StarItem::Diagnostic(_) | StarItem::Cycle(_) => {}
            }
        }
        let bindings = self.table.finish(&targets);
        drop(targets);
        StarNode {
            path: self.path,
            bindings,
            internal_omitted: self.internal_omitted,
            own_barrel_skipped: self.own_barrel_skipped,
            imports,
            items: self.items,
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
    Descend { target: Utf8PathBuf, facts: Arc<FileFacts>, edge: Edge },
}

/// Iterative export-edge walk from one root file.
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
        let mut root = self.open(root_path, facts, Edge::Star { type_only: false });
        let mut frames: Vec<Frame> = Vec::new();
        loop {
            let top = frames.last_mut().unwrap_or(&mut root);
            let strip_internal = self.env.ctx.strip_internal;
            let step = if let Some((specifier, is_type)) =
                top.next_star(strip_internal).map(|star| (star.specifier.clone(), star.is_type))
            {
                self.follow(top, &specifier, is_type)
            } else if let Some(target) = top.next_named() {
                self.follow_named(top, target)
            } else {
                let Some(done) = frames.pop() else {
                    return self.close(root);
                };
                let (low, edge) = (done.low, done.edge);
                let node = self.close(done);
                let parent = frames.last_mut().unwrap_or(&mut root);
                parent.low = parent.low.min(low);
                parent.adopt(node, edge, &self.env.norm_root);
                continue;
            };
            if let Step::Descend { target, facts, edge } = step {
                frames.push(self.open(target, facts, edge));
            }
        }
    }

    fn open(&mut self, path: Utf8PathBuf, facts: Arc<FileFacts>, edge: Edge) -> Frame {
        let depth = self.path.len();
        self.on_path.insert(path.clone(), depth);
        self.path.push(path.clone());
        let mut frame = Frame::open(path, facts, depth, edge, &self.env.norm_root);
        if frame.parsed() {
            let facts = Arc::clone(&frame.facts);
            let published = facts.parse.published(self.env.ctx.strip_internal);
            frame.internal_omitted = published.internal_omitted;
            let (own, named_targets) = self.bind_parsed_exports(&frame, &published.exports);
            frame.table = ExportTable::new(own, self.env.norm_own_barrel.clone());
            frame.named_targets = named_targets;
        }
        frame
    }

    /// Turns one file's published exports into bindings whose origin is the next hop, resolving each re-export or
    /// import target to a file, and lists the targets the walk follows to resolve those hops: project files, and files a
    /// relative specifier names, as `export *` follows them.
    fn bind_parsed_exports(
        &self,
        frame: &Frame,
        published: &FxHashMap<&str, (ExportKind, &OriginRef)>,
    ) -> (BindingMap, Vec<Utf8PathBuf>) {
        let mut targets: FxHashMap<&str, Option<Utf8PathBuf>> = FxHashMap::default();
        let mut followed: Vec<Utf8PathBuf> = Vec::new();
        let mut bindings = BindingMap::default();
        for (export_name, (kind, origin)) in published {
            let origin = match origin {
                OriginRef::Local(local) => Some(ExportOrigin { module: frame.path.clone(), name: local.clone() }),
                OriginRef::Module { specifier, name } => {
                    let target = if let Some(resolved) = targets.get(specifier.as_str()) {
                        resolved.clone()
                    } else {
                        let resolved = self.resolve_origin_module(frame, specifier);
                        if let Some(module) = resolved.as_ref().filter(|module| self.walkable(specifier, module)) {
                            followed.push(module.clone());
                        }
                        targets.insert(specifier, resolved.clone());
                        resolved
                    };
                    target.map(|module| ExportOrigin { module, name: name.clone() })
                }
                OriginRef::Unknown => None,
            };
            bindings.insert((*export_name).to_owned(), Binding::new(*kind, origin));
        }
        followed.sort();
        followed.dedup();
        followed.retain(|module| module != &frame.path);
        (bindings, followed)
    }

    /// Whether a named re-export's target is followed: the rule `export *` uses, limited to files OXC parses.
    fn walkable(&self, specifier: &str, module: &Utf8Path) -> bool {
        let in_project = module.starts_with(&self.env.norm_root) && !is_in_node_modules(module, &self.env.norm_root);
        (is_relative_specifier(specifier) || in_project) && SourceType::from_path(module.as_std_path()).is_ok()
    }

    /// Resolves a named re-export or import target without the retrying and diagnostics `export *` needs, since an
    /// unresolved origin only means the export cannot be matched with another one.
    fn resolve_origin_module(&self, frame: &Frame, specifier: &str) -> Option<Utf8PathBuf> {
        if let Some(resolver) = self.env.ctx.resolver
            && let Ok(res) = resolver.resolve_file(frame.path.as_std_path(), specifier)
            && let Ok(utf8) = into_utf8_path(res.into_path_buf())
        {
            Some(normalize_resolved(&utf8, &self.env.norm_files))
        } else if is_relative_specifier(specifier) {
            let found =
                resolve_relative_fallback(&frame.path, specifier).or_else(|| self.planned_peer(&frame.path, specifier));
            if found.is_none()
                && let Some(named) = relative_target_path(&frame.path, specifier)
            {
                self.env.memo.note_missing(&named);
            }
            found
        } else {
            self.planned_peer(&frame.path, specifier)
        }
    }

    /// The own barrel or a peer barrel planned in this run that `specifier` names from `from`, when the file is not on
    /// disk yet, so a first run treats it as later runs will. A bare specifier naming another workspace member's barrel
    /// is that member's package, found only under `follow = "workspace"`.
    fn planned_peer(&self, from: &Utf8Path, specifier: &str) -> Option<Utf8PathBuf> {
        resolve_planned_barrel(
            from,
            specifier,
            self.env.ctx.resolver,
            self.env.norm_own_barrel.as_deref(),
            self.env.ctx.peer_plans,
        )
        .filter(|peer| {
            self.env.ctx.follow == FollowPolicy::Workspace
                || is_relative_specifier(specifier)
                || peer.starts_with(&self.env.norm_root)
        })
    }

    /// Takes a finished file off the path and publishes its result when no path-dependent cut shaped it.
    fn close(&mut self, frame: Frame) -> Arc<StarNode> {
        self.path.pop();
        self.on_path.remove(&frame.path);
        let node = Arc::new(frame.into_node());
        if node.shareable {
            self.env.memo.insert_node(&node);
        }
        node
    }

    /// Follows one `export *` from `from`, retrying resolution once when the resolver's cached answer names a file
    /// that no longer exists.
    fn follow(&mut self, from: &mut Frame, specifier: &str, is_type: bool) -> Step {
        let mut retry_stale_resolution = true;
        loop {
            let target = match resolve_star_target(
                &from.path,
                specifier,
                self.env.ctx.resolver,
                &self.env.norm_root,
                &self.env.norm_files,
            ) {
                StarResolution::Resolved(target) => target,
                StarResolution::WorkspacePackage(target) => {
                    if self.env.ctx.follow == FollowPolicy::Workspace && !is_declaration_file(&target) {
                        target
                    } else if let Some(peer) = self.planned_peer(&from.path, specifier) {
                        peer
                    } else {
                        self.push_unfollowed_workspace_diag(from, specifier, &target);
                        return Step::Done;
                    }
                }
                StarResolution::ExternalPackage | StarResolution::UnresolvedBare => {
                    if let Some(peer) = self.planned_peer(&from.path, specifier) {
                        peer
                    } else {
                        self.push_unresolved_bare_diag(from, specifier);
                        return Step::Done;
                    }
                }
                StarResolution::MissingTarget { tried } => {
                    if let Some(peer) = self.planned_peer(&from.path, specifier) {
                        peer
                    } else {
                        if let Some(tried) = &tried {
                            self.env.memo.note_missing(tried);
                        }
                        self.push_missing_target_diag(from, specifier, tried.as_deref());
                        return Step::Done;
                    }
                }
            };

            // Never follow `export *` into this entry's own barrel: it would re-import the entry's deleted exports in
            // a zombie-export feedback loop. A peer entry's barrel is an ordinary module and is followed.
            if self.env.norm_own_barrel.as_deref() == Some(target.as_path()) {
                from.own_barrel_skipped += 1;
                from.table.note_cut_star(true);
                return Step::Done;
            }

            if let Some(&start) = self.on_path.get(&target) {
                let mut chain = self.path[start..].to_vec();
                chain.push(target);
                from.items.push(StarItem::Cycle(chain));
                from.table.note_cut_star(false);
                from.low = from.low.min(start);
                from.cyclic = true;
                return Step::Done;
            }

            let edge = Edge::Star { type_only: is_type };
            if let Some(known) = self.known_result(&target) {
                from.adopt(known, edge, &self.env.norm_root);
                return Step::Done;
            }

            if let Ok(facts) = self.env.memo.facts(&target, self.allocator, self.env.ctx) {
                return Step::Descend { target, facts, edge };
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

    /// Follows one file a named re-export names. Nothing is reported on the way: a target that cannot be walked, or
    /// the entry's own barrel, leaves the re-export's next hop as its origin; a target on the path is cut there.
    fn follow_named(&mut self, from: &mut Frame, target: Utf8PathBuf) -> Step {
        if self.env.norm_own_barrel.as_deref() == Some(target.as_path()) || from.holds(&target) {
            return Step::Done;
        }
        if let Some(&start) = self.on_path.get(&target) {
            from.low = from.low.min(start);
            from.cyclic = true;
            return Step::Done;
        }
        if let Some(known) = self.known_result(&target) {
            from.adopt(known, Edge::Named, &self.env.norm_root);
            return Step::Done;
        }
        match self.env.memo.facts(&target, self.allocator, self.env.ctx) {
            Ok(facts) => Step::Descend { target, facts, edge: Edge::Named },
            Err(_) => Step::Done,
        }
    }

    /// A finished result for `target` from this pass, when it does not depend on the current path: a result with a
    /// cycle cut is reused only if its walk read no file on the path.
    fn known_result(&self, target: &Utf8Path) -> Option<Arc<StarNode>> {
        let node = self.env.memo.node(target)?;
        if node.cyclic && node.reaches_any(&self.on_path) {
            return None;
        }
        Some(node)
    }

    fn push_unresolved_bare_diag(&self, from: &mut Frame, specifier: &str) {
        let file_rel = format_rel_path(&from.path, &self.env.norm_root);
        from.items.push(StarItem::Diagnostic(
            Diagnostic::new(
                DiagnosticLevel::Warn,
                DiagnosticCode::StarUnresolved,
                match self.env.ctx.follow {
                    FollowPolicy::Never => format!(
                        "cannot enumerate exports from bare specifier `{specifier}` in `export *`; replace with explicit named re-exports"
                    ),
                    FollowPolicy::Workspace => format!(
                        "cannot resolve bare specifier `{specifier}` in `export *`; a workspace package is followed once its `exports` target exists on disk or through a tsconfig `paths` alias, so generate that package first or add an alias"
                    ),
                },
                Some(file_rel),
            )
            .with_field("specifier", specifier),
        ));
    }

    /// Reports an `export *` of another workspace package that is not followed: `follow = "never"`, or a target that is
    /// the package's build output rather than its source.
    fn push_unfollowed_workspace_diag(&self, from: &mut Frame, specifier: &str, target: &Utf8Path) {
        let file_rel = format_rel_path(&from.path, &self.env.norm_root);
        let message = match self.env.ctx.follow {
            FollowPolicy::Never => format!(
                "`export *` from workspace package `{specifier}` is not followed; set `follow = \"workspace\"` or replace it with explicit named re-exports"
            ),
            FollowPolicy::Workspace => format!(
                "`export * from \"{specifier}\"` resolves to declaration file `{target}`, the package's build output; point its `exports` `types` condition at source or add a tsconfig `paths` alias"
            ),
        };
        from.items.push(StarItem::Diagnostic(
            Diagnostic::new(DiagnosticLevel::Warn, DiagnosticCode::StarUnresolved, message, Some(file_rel))
                .with_field("specifier", specifier)
                .with_field("resolved", target.as_str()),
        ));
    }

    fn push_missing_target_diag(&self, from: &mut Frame, specifier: &str, tried: Option<&Utf8Path>) {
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
        let mut diag =
            Diagnostic::new(DiagnosticLevel::Warn, DiagnosticCode::StarMissingTarget, message, Some(file_rel))
                .with_field("specifier", specifier);
        if let Some(tried_rel) = tried_field {
            diag = diag.with_field("tried", tried_rel.as_str());
        }
        from.items.push(StarItem::Diagnostic(diag));
    }
}
