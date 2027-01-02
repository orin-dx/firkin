//! Module specifier resolution for star and barrel targets, and path normalization helpers.

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use oxc_resolver::{Resolution, Resolver};
use oxc_span::SourceType;
use rustc_hash::FxHashSet;

use super::graph::StarResolution;
use crate::file_io::{canonicalize_best_effort, into_utf8_path, normalize_lexical};

pub(super) fn resolve_star_target(
    from_file: &Utf8Path,
    specifier: &str,
    resolver: Option<&Resolver>,
    norm_root: &Utf8Path,
    norm_files: &FxHashSet<Utf8PathBuf>,
) -> StarResolution {
    let is_relative = is_relative_specifier(specifier);

    if let Some(resolver) = resolver
        && let Some(res) = resolve_with_retry(resolver, from_file, specifier)
    {
        let Ok(utf8) = into_utf8_path(res.into_path_buf()) else {
            return StarResolution::UnresolvedBare;
        };
        let norm = normalize_resolved(&utf8, norm_files);
        if !is_relative && is_in_node_modules(&norm, norm_root) {
            return StarResolution::ExternalPackage;
        }
        // Outside the project and every `node_modules`: another package of the workspace, followed only on request.
        if !is_relative && !norm.starts_with(norm_root) {
            return StarResolution::WorkspacePackage(norm);
        }
        return StarResolution::Resolved(norm);
    }

    if is_relative {
        if let Some(found) = resolve_relative_fallback(from_file, specifier) {
            return StarResolution::Resolved(found);
        }
        return StarResolution::MissingTarget { tried: relative_target_path(from_file, specifier) };
    }

    StarResolution::UnresolvedBare
}

pub(super) fn resolve_barrel_target(
    from_file: &Utf8Path,
    specifier: &str,
    resolver: Option<&Resolver>,
    norm_barrels: &FxHashSet<Utf8PathBuf>,
    norm_files: &FxHashSet<Utf8PathBuf>,
) -> Option<Utf8PathBuf> {
    if let Some(resolver) = resolver
        && let Some(res) = resolve_with_retry(resolver, from_file, specifier)
        && let Ok(utf8) = into_utf8_path(res.into_path_buf())
    {
        let norm = normalize_resolved(&utf8, norm_files);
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

/// Resolves `specifier`, retrying once after clearing the resolver cache when a miss could be stale.
///
/// A persistent `Session` keeps the resolver, whose cache may hold a negative lookup from before the target file was
/// created. A relative, `paths`/`baseUrl`, package `imports` (`#...`) or self-referencing specifier can name such a file,
/// so its miss clears and retries. A builtin or other package specifier cannot, and clearing on its miss would drop every
/// cached lookup once per import of `node:fs`.
fn resolve_with_retry(resolver: &Resolver, from_file: &Utf8Path, specifier: &str) -> Option<Resolution> {
    let from = from_file.as_std_path();
    if let Ok(res) = resolver.resolve_file(from, specifier) {
        return Some(res);
    }
    if !miss_may_be_stale(resolver, from_file, specifier) {
        return None;
    }
    resolver.clear_cache();
    resolver.resolve_file(from, specifier).ok()
}

/// Whether a resolver miss on `specifier` could turn into a hit once a file is created under the project.
fn miss_may_be_stale(resolver: &Resolver, from_file: &Utf8Path, specifier: &str) -> bool {
    if is_relative_specifier(specifier) {
        return true;
    }
    if specifier.starts_with("node:") {
        return false;
    }
    // `#...` maps through the importing package's `imports`; its own name maps through its `exports`.
    if specifier.starts_with('#') || names_own_package(resolver, from_file, specifier) {
        return true;
    }
    match resolver.find_tsconfig(from_file.as_std_path()) {
        Ok(Some(tsconfig)) => !tsconfig.resolve_path_alias_or_base_url(specifier).is_empty(),
        Ok(None) => false,
        // A tsconfig that cannot be loaded leaves the alias question open; clear as before.
        Err(_) => true,
    }
}

/// Whether `specifier` is the importing file's own package name or a subpath of it.
fn names_own_package(resolver: &Resolver, from_file: &Utf8Path, specifier: &str) -> bool {
    let own = resolver.resolve_file(from_file.as_std_path(), from_file.as_str()).ok();
    own.as_ref()
        .and_then(Resolution::package_json)
        .and_then(|pkg| pkg.name())
        .is_some_and(|name| specifier.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
}

/// The path a relative `specifier` names from `from_file`, before any extension or `index` probing.
pub(super) fn relative_target_path(from_file: &Utf8Path, specifier: &str) -> Option<Utf8PathBuf> {
    let cleaned_spec = strip_query_fragment(specifier);
    from_file.parent().map(|dir| normalize_path(&dir.join(cleaned_spec)))
}

/// Resolves `specifier` to the entry's own barrel or a peer barrel planned in this run, either of which may not exist
/// on disk yet: a relative specifier by the paths it could name, and any other by the tsconfig `paths` or `baseUrl`
/// substitutions `resolver` applies.
pub(super) fn resolve_planned_barrel(
    from_file: &Utf8Path,
    specifier: &str,
    resolver: Option<&Resolver>,
    own_barrel: Option<&Utf8Path>,
    peer_plans: &[(Utf8PathBuf, String)],
) -> Option<Utf8PathBuf> {
    if peer_plans.is_empty() && own_barrel.is_none() {
        return None;
    }
    let candidates = if is_relative_specifier(specifier) {
        relative_candidate_paths(from_file, specifier)
    } else {
        let tsconfig = resolver.and_then(|resolver| resolver.find_tsconfig(from_file.as_std_path()).ok().flatten())?;
        tsconfig
            .resolve_path_alias_or_base_url(specifier)
            .into_iter()
            .filter_map(|path| Utf8PathBuf::from_path_buf(path).ok())
            .flat_map(|base| candidate_paths(&normalize_lexical(&base)))
            .collect()
    };
    candidates.iter().map(|candidate| normalize_path(candidate)).find(|candidate| {
        own_barrel == Some(candidate.as_path()) || peer_plans.iter().any(|(peer, _)| peer == candidate)
    })
}

pub(super) fn resolve_relative_fallback(from_file: &Utf8Path, specifier: &str) -> Option<Utf8PathBuf> {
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
    candidate_paths(&normalize_lexical(&parent.join(cleaned)))
}

/// The files a module path without its resolution may name: TypeScript sources for a `.js`-style extension, the path
/// with each source extension, and its `index` files.
fn candidate_paths(base: &Utf8Path) -> Vec<Utf8PathBuf> {
    let base = base.to_path_buf();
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

pub(super) fn is_relative_specifier(specifier: &str) -> bool {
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

/// Whether `path` names a TypeScript declaration file, which in another package is its build output, not its source.
pub(super) fn is_declaration_file(path: &Utf8Path) -> bool {
    let name = path.file_name().unwrap_or_default();
    [".d.ts", ".d.mts", ".d.cts"].iter().any(|ext| name.ends_with(ext))
}

pub(super) fn is_in_node_modules(path: &Utf8Path, norm_root: &Utf8Path) -> bool {
    let inspect = path.strip_prefix(norm_root).unwrap_or(path);
    inspect.components().any(|comp| matches!(comp, Utf8Component::Normal("node_modules")))
}

pub(super) fn source_type_for_path(path: &Utf8Path) -> SourceType {
    SourceType::from_path(path.as_std_path()).unwrap_or_else(|_err| SourceType::ts())
}

pub(super) fn normalize_path(path: &Utf8Path) -> Utf8PathBuf {
    canonicalize_best_effort(path)
}

/// Normalizes a path returned by the resolver.
///
/// The resolver follows symlinks but keeps the specifier's spelling, which on a case-insensitive file system can differ
/// from the name on disk (`./Cyc2` finding `cyc2.ts`). A lexical match against a scanned file proves the spelling, so
/// only paths outside that set pay for a `realpath`.
pub(super) fn normalize_resolved(path: &Utf8Path, norm_files: &FxHashSet<Utf8PathBuf>) -> Utf8PathBuf {
    let lexical = normalize_lexical(path);
    if norm_files.contains(&lexical) { lexical } else { normalize_path(path) }
}

/// Normalizes a scanned file path: lexically when it is under the canonical `norm_root`, which the scanner's directory
/// walk spells as on disk, and with `realpath` otherwise.
pub(super) fn normalize_scanned(abs_path: &Utf8Path, norm_root: &Utf8Path) -> Utf8PathBuf {
    if abs_path.is_absolute() && abs_path.starts_with(norm_root) {
        normalize_lexical(abs_path)
    } else {
        normalize_path(abs_path)
    }
}

pub(super) fn format_rel_path(path: &Utf8Path, norm_root: &Utf8Path) -> Utf8PathBuf {
    path.strip_prefix(norm_root).unwrap_or(path).to_owned()
}
