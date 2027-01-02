//! Deterministic filesystem scanner for barrel entries.
//!
//! Walks an entry's source directory according to its [`DepthMode`], applying built-in deny
//! directories, nested project boundaries, entry `exclude_dirs`, path-rooted peer boundaries,
//! default floor exclusions, user exclude globs, and optional `tsconfig.json` file predicates.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use camino::{Utf8Path, Utf8PathBuf};
use ignore::WalkBuilder;
use rustc_hash::FxHashSet;

use crate::error::Result;
use crate::types::{
    DepthMode, Diagnostic, DiagnosticCode, DiagnosticLevel, ExcludeReason, FileDecision, RelativePath, ResolvedEntry,
    ValueSource,
};

mod explain;
mod filter;

pub use self::explain::explain_file_decision;
use self::filter::{
    DirFilterConfig, EvalContext, FilterState, compile_user_globs, evaluate_file, filter_dir_entry,
    push_non_utf8_diagnostic,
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
    /// Directories whose listings the walk read, including pruned nested projects and directory modules whose
    /// contents decided the pruning; the source directory first, then sorted.
    pub directories: Vec<Utf8PathBuf>,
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
        | ValueSource::ExtendedConfig(_)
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
#[allow(
    clippy::unnecessary_wraps,
    reason = "every caller propagates the `Result`; dropping it is a signature change of its own"
)]
pub fn scan_entry(req: &ScanRequest<'_>) -> Result<ScanResult> {
    let mut result = ScanResult::default();
    let user_matchers = compile_user_globs(req.user_exclude_globs, &mut result.diagnostics);

    if !req.entry.source_dir.is_dir() {
        result.diagnostics.push(Diagnostic::new(
            DiagnosticLevel::Warn,
            DiagnosticCode::ScanMissingSourceDir,
            format!(
                "source directory `{}` does not exist; check entry `{}` output path",
                req.entry.source_dir, req.entry.name
            ),
            Some(req.entry.source_dir.clone()),
        ));
        Diagnostic::sort_deterministic(&mut result.diagnostics);
        result.directories.push(req.entry.source_dir.clone());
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
                    DiagnosticCode::ScanWalkError,
                    format!("filesystem walk error: {err}"),
                    None,
                ));
                continue;
            }
        };

        if dir_entry.depth() == 0 {
            continue;
        }

        if dir_entry.file_type().is_some_and(|ft| ft.is_dir()) {
            if let Some(dir) = Utf8Path::from_path(dir_entry.path()) {
                result.directories.push(dir.to_owned());
            }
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
        result.directories.append(&mut guard.probed_dirs);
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

    result.directories.sort();
    result.directories.insert(0, req.entry.source_dir.clone());
    result.files.sort_by(|a, b| a.0.cmp(&b.0));
    result.file_decisions.sort_by(|a, b| {
        a.path.cmp(&b.path).then_with(|| a.entry.cmp(&b.entry)).then_with(|| a.excluded_by.cmp(&b.excluded_by))
    });
    Diagnostic::sort_deterministic(&mut result.diagnostics);
    result.diagnostics.dedup();

    Ok(result)
}

#[cfg(test)]
mod tests;
