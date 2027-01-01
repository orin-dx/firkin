//! Monorepo workspace root detection, manifest-aware project discovery, and output collision checks.
//!
//! [`check_output_collisions`] runs on every plan before anything is written: on each single-project plan and on
//! the full set of workspace plans. Two entries collide when their canonical parent directories and file names
//! match after case folding, whether they belong to one project or to two.

use std::collections::hash_map::Entry;
use std::fmt;
use std::fs;

use camino::{Utf8Path, Utf8PathBuf};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use rustc_hash::FxHashMap;
use serde_json::Value as JsonValue;

use crate::config::{load_firkin_toml, package_json_workspaces_globs};
use crate::error::{FirkinError, Result};
use crate::file_io::{is_ts_project_dir, normalize_lexical, output_identity};
use crate::scanner::DEFAULT_DENY_DIRS;
use crate::types::{Diagnostic, DiagnosticCode, DiagnosticLevel, ProjectPlan};

/// Monorepo workspace manager detected at a workspace root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkspaceKind {
    /// moon workspace (`.moon/workspace.yml`).
    Moon,
    /// pnpm workspace (`pnpm-workspace.yaml`).
    Pnpm,
    /// npm or Yarn workspace (`package.json` with a `workspaces` field).
    PackageJson,
}

impl fmt::Display for WorkspaceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Moon => f.write_str("moon"),
            Self::Pnpm => f.write_str("pnpm"),
            Self::PackageJson => f.write_str("package.json"),
        }
    }
}

/// Detected monorepo workspace root and the marker file that identified it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRoot {
    /// Directory containing the workspace marker.
    pub root: Utf8PathBuf,
    /// Workspace manager kind.
    pub kind: WorkspaceKind,
    /// Path to the marker file that identified this workspace.
    pub marker_path: Utf8PathBuf,
}

/// Outcome of discovering TypeScript projects inside a workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveredProjects {
    /// Deterministically sorted project root directories.
    pub projects: Vec<Utf8PathBuf>,
    /// Number of candidate projects skipped because `firkin.toml` sets `enabled = false`.
    pub skipped_disabled: usize,
    /// Number of candidate projects skipped because they do not qualify as library projects.
    pub skipped_non_library: usize,
    /// Diagnostics emitted during workspace traversal (walk errors, non-UTF-8 paths, invalid member globs).
    pub diagnostics: Vec<Diagnostic>,
}

/// Walks up from `start_dir` to locate the nearest workspace root.
///
/// Within each directory, markers are checked in priority order: `.moon/workspace.yml`,
/// `pnpm-workspace.yaml`, and `package.json` containing a non-empty `workspaces` definition.
/// Relative `start_dir` paths are resolved against the current working directory first.
pub fn find_workspace_root(start_dir: &Utf8Path) -> Option<WorkspaceRoot> {
    let owned;
    let start = if start_dir.is_absolute() {
        start_dir
    } else {
        owned = crate::file_io::resolve_path(start_dir).ok()?;
        owned.as_path()
    };
    for dir in start.ancestors() {
        if let Some(ws) = detect_workspace_at(dir) {
            return Some(ws);
        }
    }
    None
}

/// Discovers TypeScript projects under `workspace_root`, respecting workspace manifest member
/// globs (`pnpm-workspace.yaml`, `package.json#workspaces`, `.moon/workspace.yml`), skipping
/// denied directories, and applying `firkin.toml` opt-out and library heuristics.
pub fn discover_projects(workspace_root: &Utf8Path, has_workspace_defaults: bool) -> Result<DiscoveredProjects> {
    let mut projects = Vec::new();
    let mut skipped_disabled = 0usize;
    let mut skipped_non_library = 0usize;
    let mut diagnostics = Vec::new();

    let member_matcher = load_workspace_member_matcher(workspace_root, &mut diagnostics);

    let mut builder = WalkBuilder::new(workspace_root.as_std_path());
    builder.filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        let is_dir = entry.file_type().is_some_and(|ft| ft.is_dir());
        if !is_dir {
            return false;
        }
        let Some(name) = entry.file_name().to_str() else {
            // Let non-UTF-8 directories reach the loop below so they surface as a diagnostic.
            return true;
        };
        !DEFAULT_DENY_DIRS.contains(&name)
    });

    for result in builder.build() {
        let entry = match result {
            Ok(entry) => entry,
            Err(err) => {
                diagnostics.push(Diagnostic::new(
                    DiagnosticLevel::Warn,
                    DiagnosticCode::WorkspaceWalkError,
                    format!("failed to read directory during workspace discovery: {err}"),
                    None,
                ));
                continue;
            }
        };
        let is_root = entry.depth() == 0;
        if !entry.file_type().is_some_and(|ft| ft.is_dir()) {
            continue;
        }
        let dir = match Utf8PathBuf::from_path_buf(entry.into_path()) {
            Ok(dir) => dir,
            Err(raw) => {
                diagnostics.push(Diagnostic::new(
                    DiagnosticLevel::Warn,
                    DiagnosticCode::WorkspaceNonUtf8Path,
                    format!("skipped non-UTF-8 directory `{}` during workspace discovery", raw.to_string_lossy()),
                    None,
                ));
                continue;
            }
        };

        if !is_root
            && let Some(matcher) = &member_matcher
            && let Ok(rel) = dir.strip_prefix(workspace_root)
            && !matcher.is_match(rel)
        {
            continue;
        }

        let firkin_toml_path = dir.join("firkin.toml");
        let has_firkin_toml = firkin_toml_path.is_file();
        let has_src = dir.join("src").is_dir();

        // Allow projects with an explicit `firkin.toml` even when they use a custom tsconfig
        // filename (such as `tsconfig.build.json`) instead of literal `tsconfig.json`.
        if !has_firkin_toml && !is_ts_project_dir(&dir) {
            continue;
        }

        if is_root && !has_firkin_toml && !has_src {
            continue;
        }

        let project_toml = match load_firkin_toml(&firkin_toml_path) {
            Ok(cfg) => cfg,
            Err(err) if is_root && !has_src => return Err(err),
            Err(_err) => {
                // Keep broken member projects in the discovered list so workspace planning reports
                // their config error as an isolated per-project diagnostic instead of aborting siblings.
                projects.push(dir);
                continue;
            }
        };
        if let Some(cfg) = &project_toml {
            if cfg.enabled == Some(false) {
                skipped_disabled += 1;
                continue;
            }
            // A workspace root `firkin.toml` that only defines `[defaults]` or `[workspace]` is not itself a project.
            if is_root && !has_src && cfg.is_workspace_only() {
                continue;
            }
            projects.push(dir);
        } else if has_workspace_defaults || (has_src && is_library_project(&dir)) {
            projects.push(dir);
        } else {
            skipped_non_library += 1;
        }
    }

    projects.sort();
    Diagnostic::sort_deterministic(&mut diagnostics);
    diagnostics.dedup();

    Ok(DiscoveredProjects { projects, skipped_disabled, skipped_non_library, diagnostics })
}

/// Returns [`WorkspaceRoot`] when `cwd` should auto-enable workspace mode.
///
/// Auto-workspace triggers when `cwd` is itself a workspace root, has no `src/` directory,
/// and has no `[entries]` table in `cwd/firkin.toml`.
pub fn should_auto_workspace(cwd: &Utf8Path) -> Option<WorkspaceRoot> {
    let ws = detect_workspace_at(cwd)?;
    if cwd.join("src").exists() {
        return None;
    }

    let firkin_toml = cwd.join("firkin.toml");
    if let Ok(Some(cfg)) = load_firkin_toml(&firkin_toml)
        && cfg.has_project_entries()
    {
        return None;
    }

    Some(ws)
}

/// Checks that no two entries in `plans` write the same file, within one project or across projects.
///
/// Two outputs are the same file when their identity keys match: the canonical parent directory
/// (symlinks resolved) joined with the file name, case-folded. So `src/a/index.ts` and `src/A/index.ts` collide,
/// as they do on a case-insensitive file system such as APFS, and so do two paths that reach one directory
/// through a symlink. Entries are checked in plan order (project root, then entry name), so the error names the
/// same first owner on every run.
///
/// # Errors
/// Returns [`FirkinError::OutputCollision`] naming the output and both entries on the first collision found.
pub fn check_output_collisions(plans: &[ProjectPlan]) -> Result<()> {
    let mut owners: FxHashMap<String, (&Utf8Path, &str)> = FxHashMap::default();

    for plan in plans {
        for entry in &plan.entries {
            match owners.entry(output_identity(&entry.output_path)) {
                Entry::Occupied(existing) => {
                    let (first_project, first_entry) = *existing.get();
                    return Err(FirkinError::OutputCollision {
                        output: entry.output_path.clone(),
                        first_project: first_project.to_owned(),
                        first_entry: first_entry.to_owned(),
                        second_project: plan.project_root.clone(),
                        second_entry: entry.name.clone(),
                    });
                }
                Entry::Vacant(slot) => {
                    slot.insert((plan.project_root.as_path(), entry.name.as_str()));
                }
            }
        }
    }

    Ok(())
}

struct WorkspaceMemberMatcher {
    includes: GlobSet,
    excludes: GlobSet,
}

impl WorkspaceMemberMatcher {
    fn is_match(&self, rel: &Utf8Path) -> bool {
        let normalized = normalize_lexical(rel);
        let path_str = normalized.as_str().trim_start_matches("./").trim_end_matches('/');
        if path_str.is_empty() {
            return false;
        }
        self.includes.is_match(path_str) && !self.excludes.is_match(path_str)
    }
}

fn load_workspace_member_matcher(
    workspace_root: &Utf8Path,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<WorkspaceMemberMatcher> {
    let ws = detect_workspace_at(workspace_root)?;
    let raw_patterns = match ws.kind {
        WorkspaceKind::Pnpm => parse_yaml_list_for_key(&ws.marker_path, "packages")?,
        WorkspaceKind::PackageJson => {
            let content = fs::read_to_string(&ws.marker_path).ok()?;
            let value: JsonValue = serde_json::from_str(&content).ok()?;
            package_json_workspaces_globs(&value)?
        }
        WorkspaceKind::Moon => parse_moon_workspace_projects(&ws.marker_path)?,
    };

    build_member_matcher(&ws.marker_path, &raw_patterns, diagnostics)
}

fn build_member_matcher(
    marker_path: &Utf8Path,
    patterns: &[String],
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<WorkspaceMemberMatcher> {
    let mut includes = GlobSetBuilder::new();
    let mut excludes = GlobSetBuilder::new();
    let mut has_include = false;

    for raw in patterns {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (is_exclude, body) = match trimmed.strip_prefix('!') {
            Some(rest) => (true, rest.trim()),
            None => (false, trimmed),
        };
        let normalized = body.trim_start_matches("./").trim_end_matches('/');
        if normalized.is_empty() {
            continue;
        }
        match GlobBuilder::new(normalized).literal_separator(true).build() {
            Ok(glob) => {
                if is_exclude {
                    excludes.add(glob);
                } else {
                    includes.add(glob);
                    has_include = true;
                }
            }
            Err(err) => {
                diagnostics.push(Diagnostic::new(
                    DiagnosticLevel::Warn,
                    DiagnosticCode::WorkspaceInvalidGlob,
                    format!("ignoring invalid workspace member glob `{raw}`: {err}"),
                    Some(marker_path.to_owned()),
                ));
            }
        }
    }

    if !has_include {
        return None;
    }

    let includes = includes.build().ok()?;
    let excludes = excludes.build().ok()?;
    Some(WorkspaceMemberMatcher { includes, excludes })
}

/// Parses a top-level YAML sequence for `target_key` (supporting inline `[...]` arrays and block `- item` lists).
fn parse_yaml_list_for_key(path: &Utf8Path, target_key: &str) -> Option<Vec<String>> {
    let content = fs::read_to_string(path).ok()?;
    let mut items = Vec::new();
    let mut in_section = false;
    let key_prefix = format!("{target_key}:");

    for raw_line in content.lines() {
        let line = strip_yaml_comment(raw_line);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let indent = raw_line.len() - raw_line.trim_start().len();
        if indent == 0 {
            if in_section && (trimmed == "-" || trimmed.starts_with("- ")) {
                let item = trimmed.strip_prefix('-').unwrap_or("");
                let cleaned = unquote_yaml_scalar(item.trim());
                if !cleaned.is_empty() {
                    items.push(cleaned);
                }
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix(&key_prefix) {
                let rest = rest.trim();
                if let Some(inline) = rest.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                    for part in inline.split(',') {
                        let cleaned = unquote_yaml_scalar(part.trim());
                        if !cleaned.is_empty() {
                            items.push(cleaned);
                        }
                    }
                    return (!items.is_empty()).then_some(items);
                }
                in_section = true;
            } else {
                in_section = false;
            }
            continue;
        }

        if in_section {
            // Non-sequence child under the target key means this section is a YAML mapping, not a list.
            let item = trimmed.strip_prefix('-')?;
            let cleaned = unquote_yaml_scalar(item.trim());
            if !cleaned.is_empty() {
                items.push(cleaned);
            }
        }
    }

    (!items.is_empty()).then_some(items)
}

/// Parses `.moon/workspace.yml` `projects:` when written as a list, inline array, or simple key-to-path map.
fn parse_moon_workspace_projects(path: &Utf8Path) -> Option<Vec<String>> {
    if let Some(list) = parse_yaml_list_for_key(path, "projects") {
        return Some(list);
    }

    let content = fs::read_to_string(path).ok()?;
    let mut items = Vec::new();
    let mut in_projects = false;
    let mut section_indent: Option<usize> = None;

    for raw_line in content.lines() {
        let line = strip_yaml_comment(raw_line);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = raw_line.len() - raw_line.trim_start().len();
        if indent == 0 {
            in_projects = trimmed == "projects:";
            section_indent = None;
            continue;
        }
        if !in_projects {
            continue;
        }
        let target_indent = *section_indent.get_or_insert(indent);
        if indent != target_indent {
            continue;
        }
        if let Some((key, val)) = trimmed.split_once(':') {
            let key = key.trim();
            let val = val.trim();
            // Skip moon `globs:` / `sources:` structured sub-sections so we fall back safely if complex.
            if (key == "globs" || key == "sources") && val.is_empty() {
                return None;
            }
            let cleaned = unquote_yaml_scalar(val);
            if !cleaned.is_empty() {
                items.push(cleaned);
            }
        }
    }

    (!items.is_empty()).then_some(items)
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let bytes = line.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'#' if !in_single && !in_double && (idx == 0 || bytes[idx - 1].is_ascii_whitespace()) => {
                return &line[..idx];
            }
            _ => {}
        }
    }
    line
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('\'') && trimmed.ends_with('\''))
            || (trimmed.starts_with('"') && trimmed.ends_with('"')))
    {
        trimmed[1..trimmed.len() - 1].to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn detect_workspace_at(dir: &Utf8Path) -> Option<WorkspaceRoot> {
    let moon = dir.join(".moon/workspace.yml");
    if moon.is_file() {
        return Some(WorkspaceRoot { root: dir.to_owned(), kind: WorkspaceKind::Moon, marker_path: moon });
    }

    let pnpm = dir.join("pnpm-workspace.yaml");
    if pnpm.is_file() {
        return Some(WorkspaceRoot { root: dir.to_owned(), kind: WorkspaceKind::Pnpm, marker_path: pnpm });
    }

    let pkg = dir.join("package.json");
    if pkg.is_file() && package_json_has_workspaces(&pkg) {
        return Some(WorkspaceRoot { root: dir.to_owned(), kind: WorkspaceKind::PackageJson, marker_path: pkg });
    }

    None
}

fn package_json_has_workspaces(path: &Utf8Path) -> bool {
    let Ok(content) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<JsonValue>(&content) else {
        return false;
    };
    package_json_workspaces_globs(&value).is_some()
}

fn is_library_project(dir: &Utf8Path) -> bool {
    if dir.join("src/index.ts").is_file() || dir.join("src/index.tsx").is_file() {
        return true;
    }
    package_json_has_library_entry(&dir.join("package.json"))
}

fn package_json_has_library_entry(path: &Utf8Path) -> bool {
    let Ok(content) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<JsonValue>(&content) else {
        return false;
    };
    let Some(obj) = value.as_object() else {
        return false;
    };
    let fields = ["exports", "main", "module", "types", "typings"];
    fields.iter().any(|field| obj.get(*field).is_some_and(|v| !v.is_null()))
}

#[cfg(test)]
mod tests;
