//! Why a single file is in or out of a barrel, answered from a project plan for `firkin explain`.

use super::filter::{
    DirPruneDecision, DirPruningRules, classify_dir_pruning, compile_user_globs, exclude_match_path, match_user_exclude,
};
use super::{exclude_reason, is_default_floor_excluded};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use rustc_hash::FxHashSet;

use crate::file_io::{canonicalize_best_effort, is_ts_source_file, normalize_project_relative};
use crate::tsconfig::load_tsconfig;
use crate::types::{ExcludeReason, FileDecision, ProjectPlan, RelativePath};

/// Explains why a single file path is included in or excluded from `plan`, returning the
/// resolved [`FileDecision`] and (when included) the owning barrel's output path.
///
/// Shares the exact directory-pruning precedence with the scanner walker so pruned directories,
/// skipped entries, depth boundaries, nested projects, user exclude globs, default-floor files,
/// tsconfig exclusions, and non-TypeScript files match `scan_entry` deterministically.
#[must_use]
pub fn explain_file_decision(plan: &ProjectPlan, query: &Utf8Path) -> (FileDecision, Option<Utf8PathBuf>) {
    let rel = normalize_project_relative(&plan.project_root, query);

    // Prefer an included decision over an exclusion when multiple entries observe the same file,
    // and prefer SelfOutput over PeerBoundary when sibling entries share `source_dir`.
    let mut fallback_decision: Option<FileDecision> = None;
    for entry in &plan.entries {
        if let Some(dec) = entry.file_decisions.iter().find(|d| d.path == rel) {
            if dec.entry.is_some() {
                return (dec.clone(), Some(entry.output_path.clone()));
            }
            if dec.excluded_by == Some(ExcludeReason::SelfOutput) {
                return (dec.clone(), None);
            }
            if fallback_decision.is_none() {
                fallback_decision = Some(dec.clone());
            }
        }
    }
    if let Some(dec) = fallback_decision {
        return (dec, None);
    }

    (explain_unrecorded_file_decision(plan, rel), None)
}

pub(super) fn explain_unrecorded_file_decision(plan: &ProjectPlan, rel: Utf8PathBuf) -> FileDecision {
    let abs = canonicalize_best_effort(&if rel.is_absolute() { rel.clone() } else { plan.project_root.join(&rel) });
    let canon_project_root = canonicalize_best_effort(&plan.project_root);

    // Pick the deepest configured entry whose source_dir contains `abs`, preferring live entries
    // over skipped entries when multiple entries share the exact same `source_dir`.
    let owner = plan
        .settings
        .entries
        .value
        .iter()
        .filter_map(|entry| {
            let src_dir = canonicalize_best_effort(&entry.source_dir);
            let rel_from_src = abs.strip_prefix(&src_dir).ok()?;
            if rel_from_src.as_str().is_empty() {
                return None;
            }
            Some((entry, src_dir, rel_from_src.to_path_buf()))
        })
        .max_by_key(|(entry, src_dir, _)| (src_dir.components().count(), !entry.skipped));

    let Some((entry, src_dir, rel_from_src)) = owner else {
        return FileDecision { path: rel, entry: None, excluded_by: None, detail: None };
    };

    if entry.skipped {
        return FileDecision {
            path: rel,
            entry: None,
            excluded_by: Some(ExcludeReason::PeerBoundary),
            detail: Some(format!("entry `{}` is skipped", entry.name)),
        };
    }

    if abs == canonicalize_best_effort(&entry.output_path) {
        return FileDecision {
            path: rel,
            entry: None,
            excluded_by: Some(ExcludeReason::SelfOutput),
            detail: Some(entry.name.clone()),
        };
    }

    if entry.peer_output_paths.iter().any(|peer| canonicalize_best_effort(peer) == abs) {
        return FileDecision {
            path: rel,
            entry: None,
            excluded_by: Some(ExcludeReason::PeerBoundary),
            detail: Some("peer entry output".to_owned()),
        };
    }

    let exclude_dirs: FxHashSet<String> = entry.exclude_dirs.iter().cloned().collect();
    let peer_subtrees: FxHashSet<RelativePath> = entry.peer_excluded_subtrees.iter().cloned().collect();
    let rules = DirPruningRules {
        project_root: &canon_project_root,
        source_dir: &src_dir,
        depth_mode: entry.depth,
        exclude_dirs: &exclude_dirs,
        peer_excluded_subtrees: &peer_subtrees,
    };

    if let Some(parent_rel) = rel_from_src.parent() {
        let mut cur_dir = src_dir.clone();
        for comp in parent_rel.components() {
            let Utf8Component::Normal(seg) = comp else {
                continue;
            };
            cur_dir.push(seg);
            match classify_dir_pruning(&rules, &cur_dir) {
                DirPruneDecision::Keep => {}
                DirPruneDecision::Prune { reason, detail } => {
                    return FileDecision { path: rel, entry: None, excluded_by: Some(reason), detail };
                }
                DirPruneDecision::DirectoryModuleBoundary { index_file } => {
                    if canonicalize_best_effort(&index_file) != abs {
                        return FileDecision {
                            path: rel,
                            entry: None,
                            excluded_by: Some(ExcludeReason::DepthBoundary),
                            detail: Some(format!("stopped at directory module `{seg}`")),
                        };
                    }
                }
            }
        }
    }

    explain_file_level_exclusion(plan, rel, &rel_from_src, &abs)
}

pub(super) fn explain_file_level_exclusion(
    plan: &ProjectPlan,
    rel: Utf8PathBuf,
    rel_from_src: &Utf8Path,
    abs: &Utf8Path,
) -> FileDecision {
    if !is_ts_source_file(abs) {
        return FileDecision {
            path: rel,
            entry: None,
            excluded_by: Some(ExcludeReason::UnsupportedExtension),
            detail: abs.extension().map(|ext| format!(".{ext}")),
        };
    }

    if let Some(file_name) = abs.file_name()
        && is_default_floor_excluded(file_name)
    {
        return FileDecision {
            path: rel,
            entry: None,
            excluded_by: Some(ExcludeReason::DefaultFloor),
            detail: Some(file_name.to_owned()),
        };
    }

    let mut ignored_diags = Vec::new();
    let user_matchers = compile_user_globs(&plan.settings.exclude.value, &mut ignored_diags);
    let reason = exclude_reason(&plan.settings.exclude.source);
    if let Some(pattern) = match_user_exclude(&user_matchers, exclude_match_path(&reason, &rel, rel_from_src)) {
        return FileDecision { path: rel, entry: None, excluded_by: Some(reason), detail: Some(pattern.to_owned()) };
    }

    if let Some(ts_path) = &plan.settings.tsconfig_path.value
        && let Ok((loaded, _)) = load_tsconfig(ts_path)
        && !loaded.includes_file(abs)
    {
        return FileDecision { path: rel, entry: None, excluded_by: Some(ExcludeReason::Tsconfig), detail: None };
    }

    FileDecision { path: rel, entry: None, excluded_by: None, detail: None }
}
