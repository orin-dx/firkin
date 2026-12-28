//! Monorepo workspace root detection, project discovery, and cross-project collision checks.

use std::collections::hash_map::Entry;
use std::fmt;
use std::fs;

use camino::{Utf8Path, Utf8PathBuf};
use ignore::WalkBuilder;
use rustc_hash::FxHashMap;
use serde_json::Value as JsonValue;

use crate::config::{load_firkin_toml, normalize_lexical};
use crate::error::{FirkinError, Result};
use crate::scanner::DEFAULT_DENY_DIRS;
use crate::types::ProjectPlan;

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
}

/// Walks up from `start_dir` to locate the nearest workspace root.
///
/// Within each directory, markers are checked in priority order: `.moon/workspace.yml`,
/// `pnpm-workspace.yaml`, and `package.json` containing a `workspaces` field.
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

/// Discovers TypeScript projects under `workspace_root`, skipping denied directories and
/// applying `firkin.toml` opt-out and library heuristics.
pub fn discover_projects(workspace_root: &Utf8Path, has_workspace_defaults: bool) -> Result<DiscoveredProjects> {
    let mut projects = Vec::new();
    let mut skipped_disabled = 0usize;
    let mut skipped_non_library = 0usize;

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
            return false;
        };
        !DEFAULT_DENY_DIRS.contains(&name)
    });

    for result in builder.build() {
        let Ok(entry) = result else {
            continue;
        };
        let is_root = entry.depth() == 0;
        if !entry.file_type().is_some_and(|ft| ft.is_dir()) {
            continue;
        }
        let Ok(dir) = Utf8PathBuf::from_path_buf(entry.into_path()) else {
            continue;
        };

        if !dir.join("package.json").is_file() || !dir.join("tsconfig.json").is_file() {
            continue;
        }

        let firkin_toml_path = dir.join("firkin.toml");
        let has_firkin_toml = firkin_toml_path.is_file();
        let has_src = dir.join("src").is_dir();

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

    Ok(DiscoveredProjects { projects, skipped_disabled, skipped_non_library })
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

/// Checks that no two projects in `plans` claim the same barrel output path.
pub fn check_output_collisions(plans: &[ProjectPlan]) -> Result<()> {
    let mut owners: FxHashMap<Utf8PathBuf, &Utf8Path> = FxHashMap::default();

    for plan in plans {
        for entry in &plan.entries {
            let key = normalize_lexical(&entry.output_path);
            match owners.entry(key) {
                Entry::Occupied(existing) => {
                    let first_project = *existing.get();
                    if first_project != plan.project_root.as_path() {
                        return Err(FirkinError::OutputCollision {
                            output: entry.output_path.clone(),
                            first_project: first_project.to_owned(),
                            second_project: plan.project_root.clone(),
                        });
                    }
                }
                Entry::Vacant(slot) => {
                    slot.insert(plan.project_root.as_path());
                }
            }
        }
    }

    Ok(())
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
    value.as_object().and_then(|obj| obj.get("workspaces")).is_some_and(|v| !v.is_null())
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
    let fields = ["exports", "main", "module"];
    fields.iter().any(|field| obj.get(*field).is_some_and(|v| !v.is_null()))
}

#[cfg(test)]
mod tests;
