//! Filesystem watcher and debounced regeneration loop for `firkin watch`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use notify::{Config, Event, EventKindMask, RecommendedWatcher, Watcher};

use crate::config::ProjectOverrides;
use crate::error::{FirkinError, Result};
use crate::file_io::{FileIoError, FileIoOp, is_ts_source_file, is_tsconfig_filename, normalize_lexical};
use crate::scanner::DEFAULT_DENY_DIRS;
use crate::session::{ExecutionTarget, Session};
use crate::types::{Diagnostic, DiagnosticCode, DiagnosticLevel, EntryGenerateResult, RunStats};

mod cycle;
mod events;
mod targets;

use self::cycle::{
    apply_pending_invalidation, execute_cycle, has_error_diagnostic, has_non_derived_diagnostics, refresh_target,
};
use self::events::{PendingCycle, apply_event, drain_pending_events, emit_notify_warning, next_poll_timeout};
use self::targets::{ActiveWatches, WatchTargets, apply_watch_update};
/// Default debounce window applied after the last relevant filesystem event.
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(75);

const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Configuration options controlling [`watch_projects`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchOptions {
    /// Quiet period to wait after the last relevant event before regenerating.
    pub debounce: Duration,
    /// Whether to overwrite non-barrel target files on disk.
    pub force: bool,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self { debounce: DEFAULT_DEBOUNCE, force: false }
    }
}

/// Parameters for watching a single project or workspace through [`watch_projects`].
#[derive(Debug, Clone)]
pub struct WatchRequest<'a> {
    /// Resolved single-project or workspace execution target.
    pub target: ExecutionTarget,
    /// Configuration overrides applied on every regeneration cycle.
    pub overrides: &'a ProjectOverrides,
    /// Debounce window and overwrite behavior.
    pub options: WatchOptions,
}

/// Returns `true` when a filesystem change at `path` falls under the directory rule: the rule [`watch_projects`] applies
/// to added, removed and renamed files, which may become inputs of a plan. A content change is relevant only when a
/// plan's `inputs` contain the path.
///
/// Rejects any path matching `barrel_outputs` to prevent self-triggering watch loops. Accepts
/// `firkin.toml`, `package.json`, and `tsconfig*.json` in or above watched directories (outside
/// [`DEFAULT_DENY_DIRS`]), as well as `.ts`, `.tsx`, `.mts`, and `.cts` files strictly inside one
/// of `territories` (matched by path components, never string prefixes) and outside
/// [`DEFAULT_DENY_DIRS`].
///
/// # Examples
/// ```
/// # use camino::{Utf8Path, Utf8PathBuf};
/// # use firkin::watch::is_relevant_change;
/// let territories = vec![Utf8PathBuf::from("/proj/src")];
/// let barrels = vec![Utf8PathBuf::from("/proj/src/index.ts")];
///
/// assert!(is_relevant_change(Utf8Path::new("/proj/src/button.ts"), &territories, &barrels));
/// assert!(is_relevant_change(Utf8Path::new("/proj/src/mod.mts"), &territories, &barrels));
/// assert!(is_relevant_change(Utf8Path::new("/proj/tsconfig.json"), &territories, &barrels));
/// assert!(!is_relevant_change(Utf8Path::new("/proj/src/index.ts"), &territories, &barrels));
/// assert!(!is_relevant_change(Utf8Path::new("/proj/src/node_modules/a.ts"), &territories, &barrels));
/// ```
#[must_use]
pub fn is_relevant_change(path: &Utf8Path, territories: &[Utf8PathBuf], barrel_outputs: &[Utf8PathBuf]) -> bool {
    let path = normalize_lexical(path);
    if barrel_outputs.iter().any(|output| normalize_lexical(output) == path) {
        return false;
    }

    let Some(file_name) = path.file_name() else {
        return false;
    };

    if is_config_filename(file_name) {
        return is_config_in_watched_scope(&path, territories);
    }

    if !is_ts_source_file(&path) {
        return false;
    }

    territories.iter().any(|territory| {
        let territory = normalize_lexical(territory);
        if !path.starts_with(&territory) {
            return false;
        }
        let Ok(rel) = path.strip_prefix(&territory) else {
            return false;
        };
        !rel.as_str().is_empty() && !has_denied_dir(rel)
    })
}

/// Watches the project or workspace in `request` for relevant filesystem changes and regenerates
/// barrels through `session`.
///
/// Runs an initial plan-and-generate pass, registers watches across all desired directories, and
/// invokes `on_cycle` with the initial results, diagnostics, and per-cycle [`RunStats`] delta.
/// A content edit triggers a cycle only when some plan's [`inputs`](crate::types::EntryPlan::inputs) contain the
/// file, wherever it is; an added, removed or renamed file falls back to [`is_relevant_change`]. Inputs outside the
/// recursive watches are watched through their directories.
/// Subsequent cycles debounce for [`WatchOptions::debounce`], scope cache invalidation to affected
/// `tsconfig*.json` / `package.json` files, diff and unwatch removed directories, re-discover
/// workspace projects on manifest/config changes, and invoke `on_cycle` whenever a barrel changed,
/// a non-derived diagnostic was emitted, or a previous cycle error cleared.
///
/// Whenever new directories are watched, including at startup, one more cycle runs after the
/// debounce window, so a change made between the scan that found a directory and its watch taking
/// effect is not lost. That rescan invokes `on_cycle` only when it changed a barrel or cleared an
/// error, never to repeat diagnostics.
///
/// # Examples
/// ```no_run
/// # use std::sync::atomic::AtomicBool;
/// # use camino::Utf8PathBuf;
/// # use firkin::config::ProjectOverrides;
/// # use firkin::session::ExecutionTarget;
/// # use firkin::watch::{WatchOptions, WatchRequest, watch_projects};
/// # use firkin::Session;
/// let session = Session::new();
/// let overrides = ProjectOverrides::default();
/// let request = WatchRequest {
///     target: ExecutionTarget::Single {
///         project_root: Utf8PathBuf::from("."),
///         workspace_root: None,
///         workspace_defaults: None,
///         explicit_config: None,
///     },
///     overrides: &overrides,
///     options: WatchOptions::default(),
/// };
/// let stop = AtomicBool::new(false);
/// watch_projects(&session, &request, &stop, |_results, _diagnostics, _stats| {})?;
/// # Ok::<(), firkin::FirkinError>(())
/// ```
pub fn watch_projects<F>(
    session: &Session,
    request: &WatchRequest<'_>,
    stop: &AtomicBool,
    mut on_cycle: F,
) -> Result<()>
where
    F: FnMut(&[EntryGenerateResult], &[Diagnostic], &RunStats),
{
    let mut target = request.target.clone();
    let baseline = session.stats();
    let initial = execute_cycle(session, &target, request.overrides, request.options.force)?;
    let initial_stats = session.stats_since(&baseline);
    let mut targets = WatchTargets::from_plans(&initial.plans, &initial.failed_inputs, &target);

    let fallback_path = target.base_dir().to_owned();
    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let watcher_config = Config::default().with_event_kinds(EventKindMask::CORE);
    let mut watcher =
        RecommendedWatcher::new(tx, watcher_config).map_err(|err| map_notify_error(&fallback_path, &err))?;

    let mut pending = PendingCycle::default();
    let mut watch_state = ActiveWatches::default();
    let initial_plan = watch_state.plan_update(&targets);
    if !initial_plan.watch_ops.is_empty() {
        watcher.update_paths(initial_plan.watch_ops).map_err(|err| map_update_paths_error(&fallback_path, &err))?;
        pending.schedule_rescan(request.options.debounce);
    }
    watch_state.commit(initial_plan.next_state);

    let mut last_cycle_had_error = has_error_diagnostic(&initial.results, &initial.diagnostics);
    on_cycle(&initial.results, &initial.diagnostics, &initial_stats);

    while !stop.load(Ordering::Relaxed) {
        let timeout = next_poll_timeout(pending.deadline);

        match rx.recv_timeout(timeout) {
            Ok(Ok(event)) => apply_event(&event, &targets, request.options.debounce, &mut pending),
            Ok(Err(err)) => emit_notify_warning(&err, &mut on_cycle),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if !drain_pending_events(&rx, &targets, request.options.debounce, &mut pending, &mut on_cycle) {
            break;
        }

        if stop.load(Ordering::Relaxed) {
            break;
        }

        if let Some(deadline) = pending.deadline
            && Instant::now() >= deadline
        {
            pending.deadline = None;
            let rescan_only = !std::mem::take(&mut pending.has_event);
            apply_pending_invalidation(session, &mut pending);

            if pending.reload_target {
                pending.reload_target = false;
                if let Err(err) = refresh_target(&mut target) {
                    last_cycle_had_error = true;
                    let diag =
                        Diagnostic::new(DiagnosticLevel::Error, DiagnosticCode::WatchCycleError, err.to_string(), None);
                    on_cycle(&[], &[diag], &RunStats::default());
                    continue;
                }
            }

            let cycle_baseline = session.stats();
            match execute_cycle(session, &target, request.overrides, request.options.force) {
                Ok(cycle) => {
                    let cycle_stats = session.stats_since(&cycle_baseline);
                    targets = WatchTargets::from_plans(&cycle.plans, &cycle.failed_inputs, &target);
                    let update = watch_state.plan_update(&targets);
                    if apply_watch_update(&mut watcher, &mut watch_state, update, &mut on_cycle) {
                        pending.schedule_rescan(request.options.debounce);
                    }

                    let current_has_error = has_error_diagnostic(&cycle.results, &cycle.diagnostics);
                    let recovered_from_error = last_cycle_had_error && !current_has_error;
                    last_cycle_had_error = current_has_error;

                    // A rescan that changed nothing would only repeat the diagnostics of the cycle before it.
                    let any_changed = cycle.results.iter().any(|entry| entry.changed);
                    if any_changed
                        || (!rescan_only && has_non_derived_diagnostics(&cycle.results, &cycle.diagnostics))
                        || recovered_from_error
                    {
                        on_cycle(&cycle.results, &cycle.diagnostics, &cycle_stats);
                    }
                }
                Err(err) => {
                    let cycle_stats = session.stats_since(&cycle_baseline);
                    last_cycle_had_error = true;
                    let diag =
                        Diagnostic::new(DiagnosticLevel::Error, DiagnosticCode::WatchCycleError, err.to_string(), None);
                    on_cycle(&[], &[diag], &cycle_stats);
                }
            }
        }
    }

    Ok(())
}

fn is_config_filename(name: &str) -> bool {
    name == "firkin.toml" || name == "package.json" || is_tsconfig_filename(name)
}

fn is_config_in_watched_scope(path: &Utf8Path, scopes: &[Utf8PathBuf]) -> bool {
    scopes.iter().any(|scope| {
        let scope = normalize_lexical(scope);
        if let Ok(rel) = path.strip_prefix(&scope)
            && !rel.as_str().is_empty()
        {
            return !has_denied_dir(rel);
        }

        let Some(parent) = path.parent() else {
            return false;
        };
        if parent.as_str().is_empty() {
            return scope.is_relative();
        }
        parent.file_name().is_some() && scope.starts_with(parent)
    })
}

fn has_denied_dir(rel: &Utf8Path) -> bool {
    let Some(parent) = rel.parent() else {
        return false;
    };
    parent.components().any(|component| match component {
        Utf8Component::Normal(name) => DEFAULT_DENY_DIRS.contains(&name),
        Utf8Component::Prefix(_) | Utf8Component::RootDir | Utf8Component::CurDir | Utf8Component::ParentDir => false,
    })
}

fn map_notify_error(path: &Utf8Path, err: &notify::Error) -> FirkinError {
    FileIoError::new(FileIoOp::Read, path, std::io::Error::other(err.to_string())).into()
}

fn map_update_paths_error(fallback_path: &Utf8Path, err: &notify::UpdatePathsError) -> FirkinError {
    let path = err.origin.as_ref().and_then(|op| Utf8Path::from_path(op.as_path())).unwrap_or(fallback_path);
    map_notify_error(path, &err.source)
}

#[cfg(test)]
mod tests;
