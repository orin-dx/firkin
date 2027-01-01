//! Directory pruning and per-file filters applied during the scan walk.

use super::{DEFAULT_DENY_DIRS, ScanRequest, ScanResult, is_default_floor_excluded};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use camino::{Utf8Path, Utf8PathBuf};
use globset::{GlobBuilder, GlobMatcher};
use ignore::DirEntry;
use rustc_hash::FxHashSet;

use crate::file_io::{is_ts_project_dir, is_ts_source_file};
use crate::types::{DepthMode, Diagnostic, DiagnosticCode, DiagnosticLevel, ExcludeReason, FileDecision, RelativePath};

#[derive(Default)]
pub(super) struct FilterState {
    pub(super) excluded_counts: BTreeMap<ExcludeReason, usize>,
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) boundary_files: Vec<Utf8PathBuf>,
    /// Pruned directories whose contents decided the pruning: nested projects and directory-module boundaries.
    pub(super) probed_dirs: Vec<Utf8PathBuf>,
}

pub(super) struct DirFilterConfig {
    pub(super) project_root: Utf8PathBuf,
    pub(super) source_dir: Utf8PathBuf,
    pub(super) depth_mode: DepthMode,
    pub(super) exclude_dirs: FxHashSet<String>,
    pub(super) peer_excluded_subtrees: FxHashSet<RelativePath>,
    pub(super) state: Arc<Mutex<FilterState>>,
}

pub(super) struct DirPruningRules<'a> {
    pub(super) project_root: &'a Utf8Path,
    pub(super) source_dir: &'a Utf8Path,
    pub(super) depth_mode: DepthMode,
    pub(super) exclude_dirs: &'a FxHashSet<String>,
    pub(super) peer_excluded_subtrees: &'a FxHashSet<RelativePath>,
}

pub(super) enum DirPruneDecision {
    Keep,
    Prune { reason: ExcludeReason, detail: Option<String> },
    DirectoryModuleBoundary { index_file: Utf8PathBuf },
}

/// Evaluates directory pruning rules in canonical scanner precedence order.
pub(super) fn classify_dir_pruning(rules: &DirPruningRules<'_>, dir: &Utf8Path) -> DirPruneDecision {
    match rules.depth_mode {
        DepthMode::Shallow => {
            return DirPruneDecision::Prune {
                reason: ExcludeReason::DepthBoundary,
                detail: Some("entry depth is shallow".to_owned()),
            };
        }
        DepthMode::Recursive | DepthMode::DirectoryModules => {}
    }

    if let Some(name) = dir.file_name()
        && DEFAULT_DENY_DIRS.contains(&name)
    {
        return DirPruneDecision::Prune { reason: ExcludeReason::DenyDir, detail: Some(name.to_owned()) };
    }

    if is_nested_project(dir, rules.project_root) {
        return DirPruneDecision::Prune {
            reason: ExcludeReason::NestedProject,
            detail: dir.file_name().map(str::to_owned),
        };
    }

    if let Some(name) = dir.file_name()
        && rules.exclude_dirs.contains(name)
    {
        return DirPruneDecision::Prune { reason: ExcludeReason::EntryExcludeDir, detail: Some(name.to_owned()) };
    }

    if let Ok(rel) = dir.strip_prefix(rules.source_dir) {
        let rel_str = rel.as_str().trim_end_matches('/');
        let rel_path = RelativePath::new(rel_str);
        if rules.peer_excluded_subtrees.contains(&rel_path) {
            return DirPruneDecision::Prune { reason: ExcludeReason::PeerBoundary, detail: Some(rel_str.to_owned()) };
        }
    }

    match rules.depth_mode {
        DepthMode::Shallow | DepthMode::Recursive => DirPruneDecision::Keep,
        DepthMode::DirectoryModules => match find_directory_module_index(dir) {
            Some(index_file) => DirPruneDecision::DirectoryModuleBoundary { index_file },
            None => DirPruneDecision::Keep,
        },
    }
}

pub(super) struct CompiledUserGlob {
    pub(super) pattern: String,
    pub(super) is_basename: bool,
    pub(super) matcher: GlobMatcher,
}

pub(super) struct EvalContext<'a> {
    pub(super) req: &'a ScanRequest<'a>,
    pub(super) user_matchers: &'a [CompiledUserGlob],
    pub(super) peer_outputs: &'a FxHashSet<&'a Utf8Path>,
}

pub(super) fn compile_user_globs(patterns: &[String], diagnostics: &mut Vec<Diagnostic>) -> Vec<CompiledUserGlob> {
    let mut compiled = Vec::with_capacity(patterns.len());
    for pattern in patterns {
        match GlobBuilder::new(pattern).literal_separator(true).build() {
            Ok(glob) => compiled.push(CompiledUserGlob {
                pattern: pattern.clone(),
                is_basename: !pattern.contains('/'),
                matcher: glob.compile_matcher(),
            }),
            Err(err) => {
                diagnostics.push(
                    Diagnostic::new(
                        DiagnosticLevel::Warn,
                        DiagnosticCode::ScanInvalidPattern,
                        format!("invalid exclude pattern `{pattern}`: {err}; fix or remove the pattern"),
                        None,
                    )
                    .with_field("pattern", pattern.clone())
                    .with_field("error", err.to_string()),
                );
            }
        }
    }
    compiled
}

pub(super) fn filter_dir_entry(config: &DirFilterConfig, dir_entry: &DirEntry) -> bool {
    let Some(utf8_path) = Utf8Path::from_path(dir_entry.path()) else {
        let mut guard = config.state.lock().unwrap_or_else(PoisonError::into_inner);
        push_non_utf8_diagnostic(&mut guard.diagnostics, dir_entry.path());
        return false;
    };

    // The scan root itself is exempt from directory pruning and module-boundary checks.
    if dir_entry.depth() == 0 {
        return true;
    }

    if !dir_entry.file_type().is_some_and(|ft| ft.is_dir()) {
        return true;
    }

    let rules = DirPruningRules {
        project_root: &config.project_root,
        source_dir: &config.source_dir,
        depth_mode: config.depth_mode,
        exclude_dirs: &config.exclude_dirs,
        peer_excluded_subtrees: &config.peer_excluded_subtrees,
    };

    match classify_dir_pruning(&rules, utf8_path) {
        DirPruneDecision::Keep => true,
        DirPruneDecision::Prune { reason, .. } => {
            if reason == ExcludeReason::NestedProject {
                let mut guard = config.state.lock().unwrap_or_else(PoisonError::into_inner);
                *guard.excluded_counts.entry(reason).or_insert(0) += 1;
                guard.probed_dirs.push(utf8_path.to_owned());
                guard.diagnostics.push(Diagnostic::new(
                    DiagnosticLevel::Info,
                    DiagnosticCode::ScanNestedProject,
                    format!("skipping nested project at `{utf8_path}` (contains package.json and tsconfig.json)"),
                    Some(utf8_path.to_owned()),
                ));
            } else {
                record_dir_exclusion(&config.state, reason);
            }
            false
        }
        DirPruneDecision::DirectoryModuleBoundary { index_file } => {
            let mut guard = config.state.lock().unwrap_or_else(PoisonError::into_inner);
            *guard.excluded_counts.entry(ExcludeReason::DepthBoundary).or_insert(0) += 1;
            guard.boundary_files.push(index_file);
            guard.probed_dirs.push(utf8_path.to_owned());
            false
        }
    }
}

pub(super) fn evaluate_file(ctx: &EvalContext<'_>, abs_path: &Utf8Path, result: &mut ScanResult) {
    if !is_ts_source_file(abs_path) {
        return;
    }

    let project_rel = match abs_path.strip_prefix(ctx.req.project_root) {
        Ok(rel) => rel.to_owned(),
        Err(_err) => abs_path.to_owned(),
    };
    let source_rel_path = match abs_path.strip_prefix(&ctx.req.entry.source_dir) {
        Ok(rel) => rel,
        Err(_err) => abs_path,
    };

    if abs_path == ctx.req.entry.output_path {
        record_file_exclusion(result, project_rel, ExcludeReason::SelfOutput, Some(ctx.req.entry.name.clone()));
        return;
    }

    if ctx.peer_outputs.contains(abs_path) {
        record_file_exclusion(result, project_rel, ExcludeReason::PeerBoundary, Some("peer entry output".to_owned()));
        return;
    }

    if let Some(file_name) = abs_path.file_name()
        && is_default_floor_excluded(file_name)
    {
        record_file_exclusion(result, project_rel, ExcludeReason::DefaultFloor, Some(file_name.to_owned()));
        return;
    }

    let match_path = exclude_match_path(&ctx.req.exclude_reason, &project_rel, source_rel_path);
    if let Some(pattern) = match_user_exclude(ctx.user_matchers, match_path) {
        record_file_exclusion(result, project_rel, ctx.req.exclude_reason.clone(), Some(pattern.to_owned()));
        return;
    }

    if ctx.req.tsconfig_filter.is_some_and(|filter| !filter(abs_path)) {
        record_file_exclusion(result, project_rel, ExcludeReason::Tsconfig, None);
        return;
    }

    let rel_path = RelativePath::new(source_rel_path.as_str());
    result.files.push((rel_path, abs_path.to_owned()));
    result.file_decisions.push(FileDecision {
        path: project_rel,
        entry: Some(ctx.req.entry.name.clone()),
        excluded_by: None,
        detail: None,
    });
}

pub(super) fn is_nested_project(dir: &Utf8Path, project_root: &Utf8Path) -> bool {
    dir != project_root && is_ts_project_dir(dir)
}

pub(super) fn find_directory_module_index(dir: &Utf8Path) -> Option<Utf8PathBuf> {
    for candidate in ["index.tsx", "index.ts", "index.mts", "index.cts"] {
        let index = dir.join(candidate);
        if index.is_file() {
            return Some(index);
        }
    }
    None
}

/// The path an `exclude` glob is matched against. A user glob is project-relative; the built-in `internal/` and `_`
/// convention is matched below the entry's source directory, so an entry rooted inside such a directory keeps its files.
pub(super) fn exclude_match_path<'a>(
    reason: &ExcludeReason,
    project_rel: &'a Utf8Path,
    source_rel: &'a Utf8Path,
) -> &'a Utf8Path {
    if *reason == ExcludeReason::ConventionInternal { source_rel } else { project_rel }
}

/// Matches user exclude globs against `project_rel`.
///
/// Patterns containing `/` match strictly against `project_rel` (so `utils/**` does not match
/// `src/utils/**`). Patterns without `/` match file basenames at any depth (e.g., `*.generated.ts`).
pub(super) fn match_user_exclude<'a>(matchers: &'a [CompiledUserGlob], project_rel: &Utf8Path) -> Option<&'a str> {
    let file_name = project_rel.file_name();
    for compiled in matchers {
        if compiled.is_basename {
            if file_name.is_some_and(|name| compiled.matcher.is_match(name)) {
                return Some(compiled.pattern.as_str());
            }
        } else if compiled.matcher.is_match(project_rel.as_std_path()) {
            return Some(compiled.pattern.as_str());
        }
    }
    None
}

pub(super) fn record_dir_exclusion(state: &Arc<Mutex<FilterState>>, reason: ExcludeReason) {
    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
    *guard.excluded_counts.entry(reason).or_insert(0) += 1;
}

pub(super) fn record_file_exclusion(
    result: &mut ScanResult,
    path: Utf8PathBuf,
    reason: ExcludeReason,
    detail: Option<String>,
) {
    *result.excluded_counts.entry(reason.clone()).or_insert(0) += 1;
    result.file_decisions.push(FileDecision { path, entry: None, excluded_by: Some(reason), detail });
}

pub(super) fn push_non_utf8_diagnostic(diagnostics: &mut Vec<Diagnostic>, path: &std::path::Path) {
    let lossy = path.to_string_lossy().into_owned();
    diagnostics.push(
        Diagnostic::new(
            DiagnosticLevel::Warn,
            DiagnosticCode::ScanNonUtf8Path,
            format!("skipping non-UTF-8 path `{lossy}`; rename the path to valid UTF-8"),
            None,
        )
        .with_field("path", lossy),
    );
}
