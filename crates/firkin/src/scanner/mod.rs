//! Deterministic filesystem scanner for barrel entries.
//!
//! Walks an entry's source directory according to its [`DepthMode`], applying built-in deny
//! directories, nested project boundaries, entry `exclude_dirs`, path-rooted peer boundaries,
//! default floor exclusions, user exclude globs, and optional `tsconfig.json` file predicates.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use globset::{GlobBuilder, GlobMatcher};
use ignore::{DirEntry, WalkBuilder};
use rustc_hash::FxHashSet;

use crate::error::Result;
use crate::file_io::{canonicalize_best_effort, is_ts_project_dir, is_ts_source_file, normalize_project_relative};
use crate::tsconfig::load_tsconfig;
use crate::types::{
    DepthMode, Diagnostic, DiagnosticLevel, ExcludeReason, FileDecision, ProjectPlan, RelativePath, ResolvedEntry,
    ValueSource,
};

/// Directory names always skipped during scanning unless targeted as the scan root itself.
pub const DEFAULT_DENY_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    ".svn",
    ".hg",
    "dist",
    "build",
    "out",
    "target",
    ".cache",
    ".turbo",
    ".moon",
    ".next",
    ".nuxt",
    ".vite",
    "coverage",
];

/// Input parameters for scanning a single barrel entry.
pub struct ScanRequest<'a> {
    /// Absolute project root directory.
    pub project_root: &'a Utf8Path,
    /// Resolved barrel entry whose source directory is scanned.
    pub entry: &'a ResolvedEntry,
    /// User-configured exclude glob patterns matched against project-relative paths
    /// (patterns without `/` match file basenames at any depth).
    pub user_exclude_globs: &'a [String],
    /// Reason recorded for files matched by `user_exclude_globs`; see [`exclude_reason`].
    pub exclude_reason: ExcludeReason,
    /// Optional predicate returning `true` when an absolute file path is included by `tsconfig.json`.
    pub tsconfig_filter: Option<&'a (dyn Fn(&Utf8Path) -> bool + Sync)>,
}

impl fmt::Debug for ScanRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScanRequest")
            .field("project_root", &self.project_root)
            .field("entry", &self.entry)
            .field("user_exclude_globs", &self.user_exclude_globs)
            .field("exclude_reason", &self.exclude_reason)
            .field("tsconfig_filter", &self.tsconfig_filter.is_some().then_some("<fn>"))
            .finish()
    }
}

/// Deterministic output produced by [`scan_entry`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanResult {
    /// Included candidate files as `(relative_to_source_dir, absolute_path)`, sorted ascending by [`RelativePath`].
    pub files: Vec<(RelativePath, Utf8PathBuf)>,
    /// Counts of excluded files and pruned directories keyed by [`ExcludeReason`].
    pub excluded_counts: BTreeMap<ExcludeReason, usize>,
    /// Per-file inclusion and exclusion records sorted by project-relative path.
    pub file_decisions: Vec<FileDecision>,
    /// Deterministically sorted diagnostics emitted during scanning.
    pub diagnostics: Vec<Diagnostic>,
}

/// Computes path-rooted peer boundaries across all resolved entries in a project.
///
/// Compares every entry pair strictly by path components (never string prefixes) and includes
/// skipped entries so their territories still block live entries. Sorts and deduplicates
/// `peer_excluded_subtrees` and `peer_output_paths` on every entry.
///
/// # Examples
///
/// ```
/// use camino::Utf8PathBuf;
/// use firkin::scanner::compute_peer_boundaries;
/// use firkin::types::{DepthMode, RelativePath, ResolvedEntry};
///
/// let mut entries = vec![
///     ResolvedEntry {
///         name: "index".to_owned(),
///         output_path: Utf8PathBuf::from("/proj/src/index.ts"),
///         source_dir: Utf8PathBuf::from("/proj/src"),
///         depth: DepthMode::Recursive,
///         exclude_dirs: Vec::new(),
///         peer_excluded_subtrees: Vec::new(),
///         peer_output_paths: Vec::new(),
///         skipped: false,
///     },
///     ResolvedEntry {
///         name: "hooks".to_owned(),
///         output_path: Utf8PathBuf::from("/proj/src/hooks/index.ts"),
///         source_dir: Utf8PathBuf::from("/proj/src/hooks"),
///         depth: DepthMode::Recursive,
///         exclude_dirs: Vec::new(),
///         peer_excluded_subtrees: Vec::new(),
///         peer_output_paths: Vec::new(),
///         skipped: false,
///     },
/// ];
/// compute_peer_boundaries(&mut entries);
/// assert_eq!(entries[0].peer_excluded_subtrees, vec![RelativePath::new("hooks")]);
/// ```
pub fn compute_peer_boundaries(entries: &mut [ResolvedEntry]) {
    let peers: Vec<(Utf8PathBuf, Utf8PathBuf)> =
        entries.iter().map(|entry| (entry.source_dir.clone(), entry.output_path.clone())).collect();

    for (i, entry) in entries.iter_mut().enumerate() {
        for (j, (peer_source_dir, peer_output_path)) in peers.iter().enumerate() {
            if i == j {
                continue;
            }
            if peer_source_dir == &entry.source_dir {
                entry.peer_output_paths.push(peer_output_path.clone());
            } else if let Ok(rel) = peer_source_dir.strip_prefix(&entry.source_dir) {
                let rel_str = rel.as_str().trim_end_matches('/');
                if !rel_str.is_empty() {
                    entry.peer_excluded_subtrees.push(RelativePath::new(rel_str));
                }
            }
        }
        entry.peer_excluded_subtrees.sort();
        entry.peer_excluded_subtrees.dedup();
        entry.peer_output_paths.sort();
        entry.peer_output_paths.dedup();
    }
}

/// Returns the reason recorded for files an `exclude` list matches: the built-in default list leaves out
/// convention-internal paths, and any configured list is the user's own exclusion.
///
/// # Examples
///
/// ```
/// use firkin::scanner::exclude_reason;
/// use firkin::types::{ExcludeReason, ValueSource};
///
/// assert_eq!(exclude_reason(&ValueSource::Default), ExcludeReason::ConventionInternal);
/// assert_eq!(exclude_reason(&ValueSource::CliFlag), ExcludeReason::UserExclude);
/// ```
#[must_use]
pub const fn exclude_reason(source: &ValueSource) -> ExcludeReason {
    match source {
        ValueSource::Default => ExcludeReason::ConventionInternal,
        ValueSource::CliFlag
        | ValueSource::ProgrammaticOverride
        | ValueSource::ProjectConfig(_)
        | ValueSource::WorkspaceDefaults(_)
        | ValueSource::Tsconfig(_)
        | ValueSource::PackageJson(_) => ExcludeReason::UserExclude,
    }
}

/// Returns `true` when `file_name` matches the built-in default exclusion floor.
///
/// Matches `.test.`, `.stories.`, or `.spec.` anywhere in `file_name`, or a `.d.ts`, `.d.mts`,
/// or `.d.cts` suffix.
///
/// # Examples
///
/// ```
/// use firkin::scanner::is_default_floor_excluded;
///
/// assert!(is_default_floor_excluded("button.test.tsx"));
/// assert!(is_default_floor_excluded("types.d.ts"));
/// assert!(!is_default_floor_excluded("button.tsx"));
/// ```
#[must_use]
pub fn is_default_floor_excluded(file_name: &str) -> bool {
    file_name.contains(".test.")
        || file_name.contains(".stories.")
        || file_name.contains(".spec.")
        || file_name.ends_with(".d.ts")
        || file_name.ends_with(".d.mts")
        || file_name.ends_with(".d.cts")
}

/// Scans an entry's source directory and returns matched files, exclusions, and diagnostics.
///
/// # Examples
///
/// ```
/// # fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
/// use camino::Utf8PathBuf;
/// use firkin::scanner::{ScanRequest, scan_entry};
/// use firkin::types::{DepthMode, ResolvedEntry};
///
/// let dir = tempfile::tempdir()?;
/// let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf())
///     .map_err(|p| format!("non-utf8 tempdir: {}", p.display()))?;
/// let src = root.join("src");
/// std::fs::create_dir_all(&src)?;
/// std::fs::write(src.join("button.ts"), "export const Button = 1;\n")?;
///
/// let entry = ResolvedEntry {
///     name: "index".to_owned(),
///     output_path: src.join("index.ts"),
///     source_dir: src,
///     depth: DepthMode::Recursive,
///     exclude_dirs: Vec::new(),
///     peer_excluded_subtrees: Vec::new(),
///     peer_output_paths: Vec::new(),
///     skipped: false,
/// };
/// let result = scan_entry(&ScanRequest {
///     project_root: &root,
///     entry: &entry,
///     user_exclude_globs: &[],
///     exclude_reason: firkin::types::ExcludeReason::UserExclude,
///     tsconfig_filter: None,
/// })?;
/// assert_eq!(result.files.len(), 1);
/// assert_eq!(result.files[0].0.as_str(), "button.ts");
/// # Ok(())
/// # }
/// ```
pub fn scan_entry(req: &ScanRequest<'_>) -> Result<ScanResult> {
    let mut result = ScanResult::default();
    let user_matchers = compile_user_globs(req.user_exclude_globs, &mut result.diagnostics);

    if !req.entry.source_dir.is_dir() {
        result.diagnostics.push(Diagnostic::new(
            DiagnosticLevel::Warn,
            "scan.missing-source-dir",
            format!(
                "source directory `{}` does not exist; check entry `{}` output path",
                req.entry.source_dir, req.entry.name
            ),
            Some(req.entry.source_dir.clone()),
        ));
        Diagnostic::sort_deterministic(&mut result.diagnostics);
        return Ok(result);
    }

    let state = Arc::new(Mutex::new(FilterState::default()));
    let filter_config = DirFilterConfig {
        project_root: req.project_root.to_owned(),
        source_dir: req.entry.source_dir.clone(),
        depth_mode: req.entry.depth,
        exclude_dirs: req.entry.exclude_dirs.iter().cloned().collect(),
        peer_excluded_subtrees: req.entry.peer_excluded_subtrees.iter().cloned().collect(),
        state: Arc::clone(&state),
    };

    let mut builder = WalkBuilder::new(&req.entry.source_dir);
    builder
        .hidden(false)
        .ignore(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .parents(false)
        .follow_links(true);

    match req.entry.depth {
        DepthMode::Shallow => {
            builder.max_depth(Some(1));
        }
        DepthMode::Recursive | DepthMode::DirectoryModules => {}
    }

    builder.filter_entry(move |dir_entry| filter_dir_entry(&filter_config, dir_entry));

    let peer_outputs: FxHashSet<&Utf8Path> = req.entry.peer_output_paths.iter().map(Utf8PathBuf::as_path).collect();
    let eval_ctx = EvalContext { req, user_matchers: &user_matchers, peer_outputs: &peer_outputs };

    for item in builder.build() {
        let dir_entry = match item {
            Ok(entry) => entry,
            Err(err) => {
                result.diagnostics.push(Diagnostic::new(
                    DiagnosticLevel::Warn,
                    "scan.walk-error",
                    format!("filesystem walk error: {err}"),
                    None,
                ));
                continue;
            }
        };

        if dir_entry.depth() == 0 {
            continue;
        }

        if !dir_entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }

        let Some(abs_path) = Utf8Path::from_path(dir_entry.path()) else {
            push_non_utf8_diagnostic(&mut result.diagnostics, dir_entry.path());
            continue;
        };

        evaluate_file(&eval_ctx, abs_path, &mut result);
    }

    let (dir_counts, dir_diagnostics, boundary_files) = {
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        (
            std::mem::take(&mut guard.excluded_counts),
            std::mem::take(&mut guard.diagnostics),
            std::mem::take(&mut guard.boundary_files),
        )
    };

    for (reason, count) in dir_counts {
        *result.excluded_counts.entry(reason).or_insert(0) += count;
    }
    result.diagnostics.extend(dir_diagnostics);

    for boundary_file in &boundary_files {
        evaluate_file(&eval_ctx, boundary_file, &mut result);
    }

    result.files.sort_by(|a, b| a.0.cmp(&b.0));
    result.file_decisions.sort_by(|a, b| {
        a.path.cmp(&b.path).then_with(|| a.entry.cmp(&b.entry)).then_with(|| a.excluded_by.cmp(&b.excluded_by))
    });
    Diagnostic::sort_deterministic(&mut result.diagnostics);
    result.diagnostics.dedup();

    Ok(result)
}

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

fn explain_unrecorded_file_decision(plan: &ProjectPlan, rel: Utf8PathBuf) -> FileDecision {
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

fn explain_file_level_exclusion(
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

    if let Some(ts_path) = &plan.settings.tsconfig_path
        && let Ok((loaded, _)) = load_tsconfig(ts_path)
        && !loaded.includes_file(abs)
    {
        return FileDecision { path: rel, entry: None, excluded_by: Some(ExcludeReason::Tsconfig), detail: None };
    }

    FileDecision { path: rel, entry: None, excluded_by: None, detail: None }
}

#[derive(Default)]
struct FilterState {
    excluded_counts: BTreeMap<ExcludeReason, usize>,
    diagnostics: Vec<Diagnostic>,
    boundary_files: Vec<Utf8PathBuf>,
}

struct DirFilterConfig {
    project_root: Utf8PathBuf,
    source_dir: Utf8PathBuf,
    depth_mode: DepthMode,
    exclude_dirs: FxHashSet<String>,
    peer_excluded_subtrees: FxHashSet<RelativePath>,
    state: Arc<Mutex<FilterState>>,
}

struct DirPruningRules<'a> {
    project_root: &'a Utf8Path,
    source_dir: &'a Utf8Path,
    depth_mode: DepthMode,
    exclude_dirs: &'a FxHashSet<String>,
    peer_excluded_subtrees: &'a FxHashSet<RelativePath>,
}

enum DirPruneDecision {
    Keep,
    Prune { reason: ExcludeReason, detail: Option<String> },
    DirectoryModuleBoundary { index_file: Utf8PathBuf },
}

/// Evaluates directory pruning rules in canonical scanner precedence order.
fn classify_dir_pruning(rules: &DirPruningRules<'_>, dir: &Utf8Path) -> DirPruneDecision {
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

struct CompiledUserGlob {
    pattern: String,
    is_basename: bool,
    matcher: GlobMatcher,
}

struct EvalContext<'a> {
    req: &'a ScanRequest<'a>,
    user_matchers: &'a [CompiledUserGlob],
    peer_outputs: &'a FxHashSet<&'a Utf8Path>,
}

fn compile_user_globs(patterns: &[String], diagnostics: &mut Vec<Diagnostic>) -> Vec<CompiledUserGlob> {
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
                        "scan.invalid-pattern",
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

fn filter_dir_entry(config: &DirFilterConfig, dir_entry: &DirEntry) -> bool {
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
                guard.diagnostics.push(Diagnostic::new(
                    DiagnosticLevel::Info,
                    "scan.nested-project",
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
            false
        }
    }
}

fn evaluate_file(ctx: &EvalContext<'_>, abs_path: &Utf8Path, result: &mut ScanResult) {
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

fn is_nested_project(dir: &Utf8Path, project_root: &Utf8Path) -> bool {
    dir != project_root && is_ts_project_dir(dir)
}

fn find_directory_module_index(dir: &Utf8Path) -> Option<Utf8PathBuf> {
    for candidate in ["index.tsx", "index.ts", "index.mts", "index.cts"] {
        let index = dir.join(candidate);
        if index.is_file() {
            return Some(index);
        }
    }
    None
}

/// Matches user exclude globs against `project_rel`.
///
/// Patterns containing `/` match strictly against `project_rel` (so `utils/**` does not match
/// `src/utils/**`). Patterns without `/` match file basenames at any depth (e.g., `*.generated.ts`).
/// The path an `exclude` glob is matched against. A user glob is project-relative; the built-in `internal/` and `_`
/// convention is matched below the entry's source directory, so an entry rooted inside such a directory keeps its files.
fn exclude_match_path<'a>(reason: &ExcludeReason, project_rel: &'a Utf8Path, source_rel: &'a Utf8Path) -> &'a Utf8Path {
    if *reason == ExcludeReason::ConventionInternal { source_rel } else { project_rel }
}

fn match_user_exclude<'a>(matchers: &'a [CompiledUserGlob], project_rel: &Utf8Path) -> Option<&'a str> {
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

fn record_dir_exclusion(state: &Arc<Mutex<FilterState>>, reason: ExcludeReason) {
    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
    *guard.excluded_counts.entry(reason).or_insert(0) += 1;
}

fn record_file_exclusion(result: &mut ScanResult, path: Utf8PathBuf, reason: ExcludeReason, detail: Option<String>) {
    *result.excluded_counts.entry(reason.clone()).or_insert(0) += 1;
    result.file_decisions.push(FileDecision { path, entry: None, excluded_by: Some(reason), detail });
}

fn push_non_utf8_diagnostic(diagnostics: &mut Vec<Diagnostic>, path: &std::path::Path) {
    let lossy = path.to_string_lossy().into_owned();
    diagnostics.push(
        Diagnostic::new(
            DiagnosticLevel::Warn,
            "scan.non-utf8-path",
            format!("skipping non-UTF-8 path `{lossy}`; rename the path to valid UTF-8"),
            None,
        )
        .with_field("path", lossy),
    );
}

#[cfg(test)]
mod tests;
