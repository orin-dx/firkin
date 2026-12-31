//! Module specifier resolution for star and barrel targets, and path normalization helpers.

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use oxc_resolver::Resolver;
use oxc_span::SourceType;
use rustc_hash::FxHashSet;

use super::graph::StarResolution;
use crate::file_io::{ContentHash, canonicalize_best_effort, into_utf8_path, normalize_lexical};

pub(super) fn resolve_star_target(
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

pub(super) fn resolve_barrel_target(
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

pub(super) fn hash_dir_entries(dir: &Utf8Path) -> std::io::Result<ContentHash> {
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

pub(super) fn format_rel_path(path: &Utf8Path, norm_root: &Utf8Path) -> Utf8PathBuf {
    path.strip_prefix(norm_root).unwrap_or(path).to_owned()
}
