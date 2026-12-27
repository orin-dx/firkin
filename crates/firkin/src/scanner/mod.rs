//! Deterministic filesystem scanner for barrel entries.
//!
//! Walks an entry's source directory according to its [`DepthMode`], applying built-in deny
//! directories, nested project boundaries, entry `exclude_dirs`, path-rooted peer boundaries,
//! default floor exclusions, user exclude globs, and optional `tsconfig.json` file predicates.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use camino::{Utf8Path, Utf8PathBuf};
use globset::{GlobBuilder, GlobMatcher};
use ignore::{DirEntry, WalkBuilder};
use rustc_hash::FxHashSet;

use crate::error::Result;
use crate::types::{DepthMode, Diagnostic, DiagnosticLevel, ExcludeReason, FileDecision, RelativePath, ResolvedEntry};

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
    /// User-configured exclude glob patterns matched against project-relative and entry-relative paths.
    pub user_exclude_globs: &'a [String],
    /// Optional predicate returning `true` when an absolute file path is included by `tsconfig.json`.
    pub tsconfig_filter: Option<&'a (dyn Fn(&Utf8Path) -> bool + Sync)>,
}

impl fmt::Debug for ScanRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScanRequest")
            .field("project_root", &self.project_root)
            .field("entry", &self.entry)
            .field("user_exclude_globs", &self.user_exclude_globs)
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
    builder.hidden(false).ignore(false).git_ignore(false).git_global(false).git_exclude(false).parents(false);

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

    Ok(result)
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

struct EvalContext<'a> {
    req: &'a ScanRequest<'a>,
    user_matchers: &'a [(String, GlobMatcher)],
    peer_outputs: &'a FxHashSet<&'a Utf8Path>,
}

fn compile_user_globs(patterns: &[String], diagnostics: &mut Vec<Diagnostic>) -> Vec<(String, GlobMatcher)> {
    let mut compiled = Vec::with_capacity(patterns.len());
    for pattern in patterns {
        match GlobBuilder::new(pattern).literal_separator(true).build() {
            Ok(glob) => compiled.push((pattern.clone(), glob.compile_matcher())),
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

    match config.depth_mode {
        DepthMode::Shallow => return false,
        DepthMode::Recursive | DepthMode::DirectoryModules => {}
    }

    if utf8_path.file_name().is_some_and(|name| DEFAULT_DENY_DIRS.contains(&name)) {
        record_dir_exclusion(&config.state, ExcludeReason::DenyDir);
        return false;
    }

    if is_nested_project(utf8_path, &config.project_root) {
        let mut guard = config.state.lock().unwrap_or_else(PoisonError::into_inner);
        *guard.excluded_counts.entry(ExcludeReason::NestedProject).or_insert(0) += 1;
        guard.diagnostics.push(Diagnostic::new(
            DiagnosticLevel::Info,
            "scan.nested-project",
            format!("skipping nested project at `{utf8_path}` (contains package.json and tsconfig.json)"),
            Some(utf8_path.to_owned()),
        ));
        return false;
    }

    if utf8_path.file_name().is_some_and(|name| config.exclude_dirs.contains(name)) {
        record_dir_exclusion(&config.state, ExcludeReason::EntryExcludeDir);
        return false;
    }

    if let Ok(rel) = utf8_path.strip_prefix(&config.source_dir) {
        let rel_path = RelativePath::new(rel.as_str().trim_end_matches('/'));
        if config.peer_excluded_subtrees.contains(&rel_path) {
            record_dir_exclusion(&config.state, ExcludeReason::PeerBoundary);
            return false;
        }
    }

    match config.depth_mode {
        DepthMode::Shallow | DepthMode::Recursive => {}
        DepthMode::DirectoryModules => {
            if let Some(boundary_index) = find_directory_module_index(utf8_path) {
                let mut guard = config.state.lock().unwrap_or_else(PoisonError::into_inner);
                guard.boundary_files.push(boundary_index);
                return false;
            }
        }
    }

    true
}

fn evaluate_file(ctx: &EvalContext<'_>, abs_path: &Utf8Path, result: &mut ScanResult) {
    if !is_ts_candidate(abs_path) {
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

    if let Some(pattern) = match_user_exclude(ctx.user_matchers, &project_rel, source_rel_path) {
        record_file_exclusion(result, project_rel, ExcludeReason::UserExclude, Some(pattern.to_owned()));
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

fn is_ts_candidate(path: &Utf8Path) -> bool {
    match path.extension() {
        Some("ts" | "tsx") => true,
        Some(_) | None => false,
    }
}

fn is_nested_project(dir: &Utf8Path, project_root: &Utf8Path) -> bool {
    dir != project_root && dir.join("package.json").is_file() && dir.join("tsconfig.json").is_file()
}

fn find_directory_module_index(dir: &Utf8Path) -> Option<Utf8PathBuf> {
    let index_tsx = dir.join("index.tsx");
    if index_tsx.is_file() {
        return Some(index_tsx);
    }
    let index_ts = dir.join("index.ts");
    if index_ts.is_file() {
        return Some(index_ts);
    }
    None
}

fn match_user_exclude<'a>(
    matchers: &'a [(String, GlobMatcher)],
    project_rel: &Utf8Path,
    source_rel: &Utf8Path,
) -> Option<&'a str> {
    for (pattern, matcher) in matchers {
        if matcher.is_match(project_rel.as_std_path()) || matcher.is_match(source_rel.as_std_path()) {
            return Some(pattern.as_str());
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
