//! Filesystem watcher and debounced regeneration loop for `firkin watch`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use notify::event::ModifyKind;
use notify::{Config, Event, EventKind, EventKindMask, PathOp, RecommendedWatcher, Watcher};
use rustc_hash::FxHashSet;

use crate::config::{CliOverrides, load_workspace_defaults, normalize_lexical};
use crate::error::{FirkinError, Result};
use crate::file_io::{FileIoError, FileIoOp, canonicalize_best_effort};
use crate::scanner::DEFAULT_DENY_DIRS;
use crate::session::Session;
use crate::types::{Diagnostic, DiagnosticLevel, EntryGenerateResult, ProjectPlan};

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

/// Returns `true` when a filesystem change at `path` should trigger barrel regeneration.
///
/// Rejects any path matching `barrel_outputs` to prevent self-triggering watch loops. Accepts
/// `firkin.toml`, `package.json`, and `tsconfig*.json` in or above watched territories (outside
/// [`DEFAULT_DENY_DIRS`]), as well as `.ts` and `.tsx` files strictly inside one of `territories`
/// (matched by path components, never string prefixes) and outside [`DEFAULT_DENY_DIRS`].
///
/// # Examples
/// ```
/// # use camino::{Utf8Path, Utf8PathBuf};
/// # use firkin::watch::is_relevant_change;
/// let territories = vec![Utf8PathBuf::from("/proj/src")];
/// let barrels = vec![Utf8PathBuf::from("/proj/src/index.ts")];
///
/// assert!(is_relevant_change(Utf8Path::new("/proj/src/button.ts"), &territories, &barrels));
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

    if !is_ts_file(&path) {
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

/// Watches `projects` for relevant filesystem changes and regenerates barrels through `session`.
///
/// Runs an initial plan-and-generate pass, starts a [`RecommendedWatcher`] across all unique
/// watched directories, and invokes `on_cycle` with the initial results. Subsequent cycles
/// debounce for [`WatchOptions::debounce`] after the last relevant event, reuse `session`'s parse
/// cache (clearing it when a `tsconfig*.json` changes), and invoke `on_cycle` only when at least
/// one barrel changed or a non-derived diagnostic was emitted. The loop terminates once `stop`
/// becomes `true`.
///
/// # Examples
/// ```no_run
/// # use std::sync::atomic::AtomicBool;
/// # use camino::Utf8PathBuf;
/// # use firkin::config::CliOverrides;
/// # use firkin::watch::{WatchOptions, watch_projects};
/// # use firkin::Session;
/// let session = Session::new();
/// let projects = vec![Utf8PathBuf::from(".")];
/// let stop = AtomicBool::new(false);
/// watch_projects(
///     &session,
///     &projects,
///     None,
///     None,
///     &CliOverrides::default(),
///     WatchOptions::default(),
///     &stop,
///     |_results, _diagnostics| {},
/// )?;
/// # Ok::<(), firkin::FirkinError>(())
/// ```
#[allow(clippy::too_many_arguments)]
pub fn watch_projects<F>(
    session: &Session,
    projects: &[Utf8PathBuf],
    workspace_root: Option<&Utf8Path>,
    explicit_config: Option<&Utf8Path>,
    cli: &CliOverrides,
    opts: WatchOptions,
    stop: &AtomicBool,
    mut on_cycle: F,
) -> Result<()>
where
    F: FnMut(&[EntryGenerateResult], &[Diagnostic]),
{
    let initial = execute_cycle(session, projects, workspace_root, explicit_config, cli, opts.force)?;
    let mut targets = WatchTargets::from_plans(&initial.plans, projects, explicit_config, workspace_root);

    let fallback_path = projects.first().map_or_else(|| Utf8Path::new("."), Utf8PathBuf::as_path);
    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let watcher_config = Config::default().with_event_kinds(EventKindMask::CORE);
    let mut watcher =
        RecommendedWatcher::new(tx, watcher_config).map_err(|err| map_notify_error(fallback_path, &err))?;

    let mut watch_state = ActiveWatches::default();
    let (initial_ops, initial_plan) = watch_state.plan_additions(&targets);
    if !initial_ops.is_empty() {
        watcher.update_paths(initial_ops).map_err(|err| map_update_paths_error(fallback_path, &err))?;
    }
    watch_state.commit(initial_plan);

    on_cycle(&initial.results, &initial.diagnostics);

    let mut pending = PendingCycle::default();

    while !stop.load(Ordering::Relaxed) {
        let timeout = next_poll_timeout(pending.deadline);

        match rx.recv_timeout(timeout) {
            Ok(Ok(event)) => apply_event(&event, &targets, opts.debounce, &mut pending),
            Ok(Err(err)) => emit_notify_warning(&err, &mut on_cycle),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if !drain_pending_events(&rx, &targets, opts.debounce, &mut pending, &mut on_cycle) {
            break;
        }

        if stop.load(Ordering::Relaxed) {
            break;
        }

        if let Some(deadline) = pending.deadline
            && Instant::now() >= deadline
        {
            pending.deadline = None;
            if pending.config_changed {
                session.clear_cache();
                pending.config_changed = false;
            }

            match execute_cycle(session, projects, workspace_root, explicit_config, cli, opts.force) {
                Ok(cycle) => {
                    targets = WatchTargets::from_plans(&cycle.plans, projects, explicit_config, workspace_root);
                    let (delta_ops, delta_plan) = watch_state.plan_additions(&targets);
                    if delta_ops.is_empty() {
                        watch_state.commit(delta_plan);
                    } else if let Err(err) = watcher.update_paths(delta_ops) {
                        emit_notify_warning(&err.source, &mut on_cycle);
                    } else {
                        watch_state.commit(delta_plan);
                    }

                    let any_changed = cycle.results.iter().any(|entry| entry.changed);
                    if any_changed || has_non_derived_diagnostics(&cycle.results, &cycle.diagnostics) {
                        on_cycle(&cycle.results, &cycle.diagnostics);
                    }
                }
                Err(err) => {
                    let diag = Diagnostic::new(DiagnosticLevel::Error, "watch.cycle-error", err.to_string(), None);
                    on_cycle(&[], &[diag]);
                }
            }
        }
    }

    Ok(())
}

struct CycleOutput {
    plans: Vec<ProjectPlan>,
    results: Vec<EntryGenerateResult>,
    diagnostics: Vec<Diagnostic>,
}

fn execute_cycle(
    session: &Session,
    projects: &[Utf8PathBuf],
    workspace_root: Option<&Utf8Path>,
    explicit_config: Option<&Utf8Path>,
    cli: &CliOverrides,
    force: bool,
) -> Result<CycleOutput> {
    let loaded_ws_defaults = workspace_root.map(load_workspace_defaults).transpose()?.flatten();
    let workspace_defaults = loaded_ws_defaults.as_ref().map(|(path, defaults)| (path.as_path(), defaults));

    let (plans, mut diagnostics) = match projects {
        [] => (Vec::new(), Vec::new()),
        [single] => (vec![session.plan_project(single, workspace_defaults, explicit_config, cli)?], Vec::new()),
        many => session.plan_workspace_isolated(many, workspace_defaults, cli)?,
    };

    let multi_project = projects.len() > 1;
    let mut results = Vec::new();
    for plan in &plans {
        match session.generate_project(plan, force) {
            Ok(generated) => {
                results.extend(generated);
                diagnostics.extend(plan.diagnostics.iter().cloned());
            }
            Err(err) if multi_project => {
                diagnostics.push(Diagnostic::new(
                    DiagnosticLevel::Error,
                    "workspace.project-error",
                    err.to_string(),
                    Some(plan.project_root.clone()),
                ));
            }
            Err(err) => return Err(err),
        }
    }
    Diagnostic::sort_deterministic(&mut diagnostics);

    Ok(CycleOutput { plans, results, diagnostics })
}

#[derive(Debug, Default)]
struct WatchTargets {
    project_roots: Vec<Utf8PathBuf>,
    unplanned_roots: Vec<Utf8PathBuf>,
    territories: Vec<Utf8PathBuf>,
    barrel_outputs: Vec<Utf8PathBuf>,
    config_files: Vec<Utf8PathBuf>,
    tsconfig_files: Vec<Utf8PathBuf>,
}

impl WatchTargets {
    fn from_plans(
        plans: &[ProjectPlan],
        all_projects: &[Utf8PathBuf],
        explicit_config: Option<&Utf8Path>,
        workspace_root: Option<&Utf8Path>,
    ) -> Self {
        let mut project_roots: Vec<Utf8PathBuf> =
            all_projects.iter().map(|root| canonicalize_best_effort(root)).collect();
        let mut planned_roots: FxHashSet<Utf8PathBuf> = FxHashSet::default();
        let mut territories = Vec::new();
        let mut barrel_outputs = Vec::new();
        let mut config_files = Vec::new();
        let mut tsconfig_files = Vec::new();

        for plan in plans {
            let root = canonicalize_best_effort(&plan.project_root);
            planned_roots.insert(root.clone());
            project_roots.push(root);

            if let Some(tsconfig_path) = &plan.settings.tsconfig_path {
                tsconfig_files.push(canonicalize_best_effort(tsconfig_path));
            }
            for ext in &plan.settings.tsconfig_extends {
                tsconfig_files.push(canonicalize_best_effort(ext));
            }

            for entry in &plan.settings.entries.value {
                if entry.skipped {
                    continue;
                }
                territories.push(canonicalize_best_effort(&entry.source_dir));
                barrel_outputs.push(canonicalize_best_effort(&entry.output_path));
            }
        }

        let mut unplanned_roots: Vec<Utf8PathBuf> =
            project_roots.iter().filter(|root| !planned_roots.contains(*root)).cloned().collect();

        if let Some(cfg) = explicit_config {
            config_files.push(canonicalize_best_effort(cfg));
        }
        if let Some(ws_root) = workspace_root {
            config_files.push(canonicalize_best_effort(&ws_root.join("firkin.toml")));
        }

        sort_dedup(&mut project_roots);
        sort_dedup(&mut unplanned_roots);
        sort_dedup(&mut territories);
        sort_dedup(&mut barrel_outputs);
        sort_dedup(&mut config_files);
        sort_dedup(&mut tsconfig_files);

        Self { project_roots, unplanned_roots, territories, barrel_outputs, config_files, tsconfig_files }
    }

    fn recursive_watch_dirs(&self) -> Vec<Utf8PathBuf> {
        let mut candidates = Vec::with_capacity(self.project_roots.len() + self.territories.len());
        for dir in self.project_roots.iter().chain(&self.territories) {
            if dir.is_dir() {
                candidates.push(dir.clone());
            }
        }
        prune_recursive_dirs(candidates)
    }

    fn non_recursive_watch_dirs(&self, recursive_dirs: &[Utf8PathBuf]) -> Vec<Utf8PathBuf> {
        let mut dirs = Vec::new();
        for file in self.config_files.iter().chain(&self.tsconfig_files) {
            let Some(parent) = file.parent().filter(|p| !p.as_str().is_empty()) else {
                continue;
            };
            if parent.is_dir() && !recursive_dirs.iter().any(|rec| parent.starts_with(rec)) {
                dirs.push(parent.to_owned());
            }
        }
        sort_dedup(&mut dirs);
        dirs
    }
}

#[derive(Default)]
struct ActiveWatches {
    recursive: Vec<Utf8PathBuf>,
    non_recursive: FxHashSet<Utf8PathBuf>,
}

struct PendingWatchUpdate {
    recursive: Vec<Utf8PathBuf>,
    non_recursive: FxHashSet<Utf8PathBuf>,
}

impl ActiveWatches {
    fn plan_additions(&self, targets: &WatchTargets) -> (Vec<PathOp>, PendingWatchUpdate) {
        let mut ops = Vec::new();
        // Retain only currently existing directories so a deleted-and-recreated directory is re-watched.
        let mut next_recursive: Vec<Utf8PathBuf> = self.recursive.iter().filter(|dir| dir.is_dir()).cloned().collect();
        let mut next_non_recursive: FxHashSet<Utf8PathBuf> =
            self.non_recursive.iter().filter(|dir| dir.is_dir()).cloned().collect();

        let desired_recursive = targets.recursive_watch_dirs();
        for dir in desired_recursive {
            if !next_recursive.iter().any(|existing| dir.starts_with(existing)) {
                ops.push(PathOp::watch_recursive(dir.as_std_path().to_path_buf()));
                next_recursive.push(dir);
            }
        }
        next_recursive = prune_recursive_dirs(next_recursive);

        let desired_non_recursive = targets.non_recursive_watch_dirs(&next_recursive);
        for dir in desired_non_recursive {
            if next_non_recursive.insert(dir.clone()) {
                ops.push(PathOp::watch_non_recursive(dir.as_std_path().to_path_buf()));
            }
        }

        (ops, PendingWatchUpdate { recursive: next_recursive, non_recursive: next_non_recursive })
    }

    fn commit(&mut self, update: PendingWatchUpdate) {
        self.recursive = update.recursive;
        self.non_recursive = update.non_recursive;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EventImpact {
    config_changed: bool,
}

fn classify_event(event: &Event, targets: &WatchTargets) -> Option<EventImpact> {
    let (is_remove, is_rename_or_remove) = match event.kind {
        EventKind::Access(_) => return None,
        EventKind::Remove(_) => (true, true),
        EventKind::Modify(ModifyKind::Name(_)) => (false, true),
        EventKind::Any | EventKind::Create(_) | EventKind::Modify(_) | EventKind::Other => (false, false),
    };

    if event.need_rescan() {
        return Some(EventImpact { config_changed: true });
    }

    let mut relevant = false;
    let mut config_changed = false;

    for raw_path in &event.paths {
        let Some(utf8_path) = Utf8Path::from_path(raw_path) else {
            continue;
        };
        let path = canonicalize_best_effort(utf8_path);

        // Atomic writes rename over a barrel and never emit Remove, so letting barrel removals
        // through recreates deleted barrels without self-triggering watch loops.
        if is_remove && targets.barrel_outputs.contains(&path) {
            relevant = true;
            continue;
        }

        if targets.tsconfig_files.contains(&path) || targets.config_files.contains(&path) {
            relevant = true;
            config_changed = true;
            continue;
        }

        if is_relevant_change(&path, &targets.territories, &targets.barrel_outputs) {
            relevant = true;
            if path.file_name().is_some_and(is_config_filename) {
                config_changed = true;
            }
            continue;
        }

        // Config changes in or above any watched project root (including projects whose initial
        // plan failed or whose entries are all skipped) must always trigger a rebuild cycle and
        // clear cached parse/resolver state.
        if let Some(name) = path.file_name()
            && is_config_filename(name)
            && is_config_in_watched_scope(&path, &targets.project_roots)
        {
            relevant = true;
            config_changed = true;
            continue;
        }

        // Directory creations, renames, and removals inside a territory (or unplanned project)
        // can move or delete `.ts`/`.tsx` files without per-file OS events. Skip hidden/temp
        // dotfiles (such as `atomic_write`'s `.tmpXXXXXX`) so barrel writes never self-trigger.
        let is_hidden_or_temp = path.file_name().is_some_and(|n| n.starts_with('.'));
        let maybe_dir = path.is_dir() || (is_rename_or_remove && !is_hidden_or_temp && path.extension().is_none());
        if maybe_dir
            && (is_dir_in_watched_scope(&path, &targets.territories)
                || is_dir_in_watched_scope(&path, &targets.unplanned_roots))
        {
            relevant = true;
            continue;
        }

        // Source edits inside projects that failed to plan on the previous cycle trigger retries.
        if !targets.unplanned_roots.is_empty() && is_relevant_change(&path, &targets.unplanned_roots, &[]) {
            relevant = true;
            if path.file_name().is_some_and(is_config_filename) {
                config_changed = true;
            }
        }
    }

    relevant.then_some(EventImpact { config_changed })
}

#[derive(Default)]
struct PendingCycle {
    deadline: Option<Instant>,
    config_changed: bool,
}

fn apply_event(event: &Event, targets: &WatchTargets, debounce: Duration, pending: &mut PendingCycle) {
    if let Some(impact) = classify_event(event, targets) {
        pending.config_changed |= impact.config_changed;
        pending.deadline = Some(Instant::now() + debounce);
    }
}

fn drain_pending_events<F>(
    rx: &mpsc::Receiver<notify::Result<Event>>,
    targets: &WatchTargets,
    debounce: Duration,
    pending: &mut PendingCycle,
    on_cycle: &mut F,
) -> bool
where
    F: FnMut(&[EntryGenerateResult], &[Diagnostic]),
{
    loop {
        match rx.try_recv() {
            Ok(Ok(event)) => apply_event(&event, targets, debounce, pending),
            Ok(Err(err)) => emit_notify_warning(&err, on_cycle),
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => return false,
        }
    }
}

fn emit_notify_warning<F>(err: &notify::Error, on_cycle: &mut F)
where
    F: FnMut(&[EntryGenerateResult], &[Diagnostic]),
{
    let diag = Diagnostic::new(
        DiagnosticLevel::Warn,
        "watch.notify-error",
        format!("filesystem watcher reported an error: {err}"),
        None,
    );
    on_cycle(&[], &[diag]);
}

fn next_poll_timeout(debounce_deadline: Option<Instant>) -> Duration {
    match debounce_deadline {
        Some(deadline) => {
            let remaining = deadline.saturating_duration_since(Instant::now());
            remaining.min(POLL_INTERVAL)
        }
        None => POLL_INTERVAL,
    }
}

fn has_non_derived_diagnostics(results: &[EntryGenerateResult], project_diagnostics: &[Diagnostic]) -> bool {
    project_diagnostics.iter().any(|diag| !diag.is_derived_info())
        || results.iter().any(|entry| entry.diagnostics.iter().any(|diag| !diag.is_derived_info()))
}

fn is_config_filename(name: &str) -> bool {
    name == "firkin.toml" || name == "package.json" || is_tsconfig_filename(name)
}

fn is_tsconfig_filename(name: &str) -> bool {
    name.starts_with("tsconfig") && Utf8Path::new(name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

fn is_ts_file(path: &Utf8Path) -> bool {
    match path.extension() {
        Some("ts" | "tsx") => true,
        Some(_) | None => false,
    }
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

fn prune_recursive_dirs(mut dirs: Vec<Utf8PathBuf>) -> Vec<Utf8PathBuf> {
    dirs.sort_by(|a, b| a.components().count().cmp(&b.components().count()).then_with(|| a.cmp(b)));
    dirs.dedup();

    let mut kept: Vec<Utf8PathBuf> = Vec::with_capacity(dirs.len());
    for dir in dirs {
        if !kept.iter().any(|ancestor| dir.starts_with(ancestor)) {
            kept.push(dir);
        }
    }
    kept
}

fn is_dir_in_watched_scope(path: &Utf8Path, scopes: &[Utf8PathBuf]) -> bool {
    scopes.iter().any(|scope| {
        let scope = normalize_lexical(scope);
        let Ok(rel) = path.strip_prefix(&scope) else {
            return false;
        };
        if rel.as_str().is_empty() {
            return false;
        }
        !rel.components().any(|component| match component {
            Utf8Component::Normal(name) => DEFAULT_DENY_DIRS.contains(&name),
            Utf8Component::Prefix(_) | Utf8Component::RootDir | Utf8Component::CurDir | Utf8Component::ParentDir => {
                false
            }
        })
    })
}

fn sort_dedup(paths: &mut Vec<Utf8PathBuf>) {
    paths.sort();
    paths.dedup();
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
