//! Execution target resolution: single project, explicit workspace or auto-detected workspace.

use crate::config::{DefaultsToml, load_workspace_defaults};
use crate::error::{FirkinError, Result};
use crate::file_io::{canonicalize_best_effort, canonicalize_utf8, resolve_path};
use crate::types::{Diagnostic, DiagnosticCode, DiagnosticLevel};
use crate::workspace::{discover_projects, find_workspace_root, should_auto_workspace};
use camino::{Utf8Path, Utf8PathBuf};

/// Loaded workspace defaults paired with the `firkin.toml` path they originated from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedWorkspaceDefaults {
    /// Path to `<workspace_root>/firkin.toml`.
    pub path: Utf8PathBuf,
    /// Effective defaults (with `[workspace].entries` merged when `[defaults].entries` is unset).
    pub defaults: DefaultsToml,
}

/// Parameters for resolving whether a command operates on a single project or a workspace.
#[derive(Debug, Clone)]
pub struct TargetRequest<'a> {
    /// Resolved project or workspace working directory.
    pub cwd: &'a Utf8Path,
    /// Whether `--workspace` / `--all` was explicitly requested.
    pub workspace: bool,
    /// Explicit workspace root override (`--root`).
    pub explicit_root: Option<&'a Utf8Path>,
    /// Explicit `firkin.toml` path override (`--config`).
    pub explicit_config: Option<&'a Utf8Path>,
    /// Whether explicit entry overrides were provided (suppresses auto-workspace).
    pub has_explicit_entries: bool,
}

/// Resolved execution target shared across CLI commands, watch mode, and programmatic consumers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionTarget {
    /// Execute against one project directory.
    Single {
        /// Canonical project root directory.
        project_root: Utf8PathBuf,
        /// Nearest enclosing workspace root, if any.
        workspace_root: Option<Utf8PathBuf>,
        /// Workspace defaults loaded once from `workspace_root/firkin.toml`.
        workspace_defaults: Option<LoadedWorkspaceDefaults>,
        /// Explicit `firkin.toml` override path, if requested.
        explicit_config: Option<Utf8PathBuf>,
    },
    /// Execute across every discovered project inside a workspace.
    Workspace {
        /// Canonical workspace root directory.
        workspace_root: Utf8PathBuf,
        /// Workspace defaults loaded once from `workspace_root/firkin.toml`.
        workspace_defaults: Option<LoadedWorkspaceDefaults>,
        /// Deterministically sorted discovered project roots.
        projects: Vec<Utf8PathBuf>,
        /// Count of member projects skipped because `enabled = false`.
        skipped_disabled: usize,
        /// Count of member projects skipped by library heuristics.
        skipped_non_library: usize,
        /// Diagnostics emitted during workspace discovery (walk errors, non-UTF-8 directories, invalid globs).
        discovery_diagnostics: Vec<Diagnostic>,
        /// Marker file path when workspace mode was auto-detected at `cwd`.
        auto_detected_marker: Option<Utf8PathBuf>,
    },
}

impl ExecutionTarget {
    /// Returns the base directory used to format relative display paths.
    #[must_use]
    pub fn base_dir(&self) -> &Utf8Path {
        match self {
            Self::Single { project_root, .. } => project_root,
            Self::Workspace { workspace_root, .. } => workspace_root,
        }
    }

    /// Returns the enclosing or active workspace root directory, if any.
    #[must_use]
    pub fn workspace_root(&self) -> Option<&Utf8Path> {
        match self {
            Self::Single { workspace_root, .. } => workspace_root.as_deref(),
            Self::Workspace { workspace_root, .. } => Some(workspace_root),
        }
    }

    /// Returns borrowed workspace defaults if loaded.
    #[must_use]
    pub fn workspace_defaults_ref(&self) -> Option<(&Utf8Path, &DefaultsToml)> {
        let loaded = match self {
            Self::Single { workspace_defaults, .. } | Self::Workspace { workspace_defaults, .. } => {
                workspace_defaults.as_ref()?
            }
        };
        Some((loaded.path.as_path(), &loaded.defaults))
    }

    /// Returns an informational diagnostic summarizing skipped workspace projects, when non-zero.
    #[must_use]
    pub fn skipped_projects_diagnostic(&self) -> Option<Diagnostic> {
        let Self::Workspace { skipped_disabled, skipped_non_library, .. } = self else {
            return None;
        };
        if *skipped_disabled == 0 && *skipped_non_library == 0 {
            return None;
        }
        let mut parts = Vec::new();
        if *skipped_disabled > 0 {
            parts.push(format!("{skipped_disabled} disabled"));
        }
        if *skipped_non_library > 0 {
            parts.push(format!("{skipped_non_library} non-library"));
        }
        let mut diag = Diagnostic::new(
            DiagnosticLevel::Info,
            DiagnosticCode::WorkspaceSkippedProjects,
            format!("skipped {} project(s)", parts.join(", ")),
            None,
        );
        if *skipped_disabled > 0 {
            diag = diag.with_field("disabled", skipped_disabled.to_string());
        }
        if *skipped_non_library > 0 {
            diag = diag.with_field("nonLibrary", skipped_non_library.to_string());
        }
        Some(diag)
    }

    /// Returns any diagnostics emitted while discovering workspace projects.
    #[must_use]
    pub fn discovery_diagnostics(&self) -> &[Diagnostic] {
        match self {
            Self::Single { .. } => &[],
            Self::Workspace { discovery_diagnostics, .. } => discovery_diagnostics,
        }
    }
}

/// Resolves an [`ExecutionTarget`] from working directory and workspace flags, loading workspace
/// defaults at most once.
pub fn resolve_execution_target(req: &TargetRequest<'_>) -> Result<ExecutionTarget> {
    if req.workspace
        && let Some(cfg) = req.explicit_config
    {
        return Err(FirkinError::Usage {
            message: format!(
                "cannot combine `--config {cfg}` with `--workspace`; omit `--config` in `--workspace` mode (use workspace root firkin.toml or --root)"
            ),
        });
    }

    let auto_ws = if !req.workspace && !req.has_explicit_entries && req.explicit_config.is_none() {
        should_auto_workspace(req.cwd)
    } else {
        None
    };

    if req.workspace || auto_ws.is_some() {
        let (ws_root, auto_detected_marker) = match (req.explicit_root, auto_ws) {
            (Some(r), _) => (resolve_path(r)?, None),
            (None, Some(ws)) => (ws.root, Some(ws.marker_path)),
            (None, None) => (find_workspace_root(req.cwd).map_or_else(|| req.cwd.to_path_buf(), |ws| ws.root), None),
        };
        let ws_root = canonicalize_utf8(&ws_root).unwrap_or(ws_root);
        let workspace_defaults =
            load_workspace_defaults(&ws_root)?.map(|(path, defaults)| LoadedWorkspaceDefaults { path, defaults });
        let discovered = discover_projects(&ws_root, workspace_defaults.is_some())?;
        return Ok(ExecutionTarget::Workspace {
            workspace_root: ws_root,
            workspace_defaults,
            projects: discovered.projects,
            skipped_disabled: discovered.skipped_disabled,
            skipped_non_library: discovered.skipped_non_library,
            discovery_diagnostics: discovered.diagnostics,
            auto_detected_marker,
        });
    }

    let workspace_root = match req.explicit_root {
        Some(root) => Some(resolve_path(root)?),
        None => find_workspace_root(req.cwd).map(|ws| ws.root),
    };
    let workspace_defaults = workspace_root
        .as_deref()
        .map(load_workspace_defaults)
        .transpose()?
        .flatten()
        .map(|(path, defaults)| LoadedWorkspaceDefaults { path, defaults });
    let explicit_config = req.explicit_config.map(|p| if p.is_absolute() { p.to_path_buf() } else { req.cwd.join(p) });

    Ok(ExecutionTarget::Single {
        project_root: canonicalize_best_effort(req.cwd),
        workspace_root,
        workspace_defaults,
        explicit_config,
    })
}
