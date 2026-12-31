//! Per-file analysis that follows transitive `export *` chains, plus cycle and barrel self-import diagnostics.

use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use oxc_allocator::Allocator;
use rustc_hash::{FxHashMap, FxHashSet};

use super::cache::CachedAnalysis;
use super::parse::{
    Binding, BindingMap, OriginRef, ParsedExport, RecordedImport, StarExport, parse_single_file, sorted_bindings,
};
use super::resolve::{
    format_rel_path, hash_dir_entries, is_in_node_modules, is_relative_specifier, normalize_path,
    resolve_barrel_target, resolve_relative_fallback, resolve_star_target,
};
use super::{AnalyzeContext, PerFileOutcome, SharedEnv};
use crate::file_io::{
    ContentHash, FileSnapshot, FileStamp, into_utf8_path, normalize_lexical, read_snapshot, read_stamp,
};
use crate::types::{CyclePolicy, Diagnostic, DiagnosticLevel, ExportKind, ExportOrigin, FileExports, RelativePath};

/// Classification of a star re-export target lookup.
pub(super) enum StarResolution {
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
