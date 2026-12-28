//! Filesystem watcher and debounced regeneration loop for `firkin watch`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use notify::event::ModifyKind;
use notify::{Config, Event, EventKind, EventKindMask, PathOp, RecommendedWatcher, Watcher};
use rustc_hash::FxHashSet;

use crate::config::{ProjectOverrides, load_workspace_defaults};
use crate::error::{FirkinError, Result};
use crate::file_io::{
    FileIoError, FileIoOp, canonicalize_best_effort, is_ts_source_file, is_tsconfig_filename, normalize_lexical,
};
use crate::scanner::DEFAULT_DENY_DIRS;
use crate::session::{ExecutionTarget, LoadedWorkspaceDefaults, Session};
use crate::types::{Diagnostic, DiagnosticLevel, EntryGenerateResult, ProjectPlan, RunStats};
use crate::workspace::discover_projects;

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

/// Returns `true` when a filesystem change at `path` should trigger barrel regeneration.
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
/// Subsequent cycles debounce for [`WatchOptions::debounce`], scope cache invalidation to affected
/// `tsconfig*.json` / `package.json` files, diff and unwatch removed directories, re-discover
/// workspace projects on manifest/config changes, and invoke `on_cycle` whenever a barrel changed,
/// a non-derived diagnostic was emitted, or a previous cycle error cleared.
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
    let mut targets = WatchTargets::from_plans(&initial.plans, &target);

    let fallback_path = target.base_dir().to_owned();
    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let watcher_config = Config::default().with_event_kinds(EventKindMask::CORE);
    let mut watcher =
        RecommendedWatcher::new(tx, watcher_config).map_err(|err| map_notify_error(&fallback_path, &err))?;

    let mut watch_state = ActiveWatches::default();
    let initial_plan = watch_state.plan_update(&targets);
    if !initial_plan.watch_ops.is_empty() {
        watcher.update_paths(initial_plan.watch_ops).map_err(|err| map_update_paths_error(&fallback_path, &err))?;
    }
    watch_state.commit(initial_plan.next_state);

    let mut last_cycle_had_error = has_error_diagnostic(&initial.results, &initial.diagnostics);
    on_cycle(&initial.results, &initial.diagnostics, &initial_stats);

    let mut pending = PendingCycle::default();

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
            apply_pending_invalidation(session, &mut pending);

            if pending.reload_target {
                pending.reload_target = false;
                if let Err(err) = refresh_target(&mut target) {
                    last_cycle_had_error = true;
                    let diag = Diagnostic::new(DiagnosticLevel::Error, "watch.cycle-error", err.to_string(), None);
                    on_cycle(&[], &[diag], &RunStats::default());
                    continue;
                }
            }

            let cycle_baseline = session.stats();
            match execute_cycle(session, &target, request.overrides, request.options.force) {
                Ok(cycle) => {
                    let cycle_stats = session.stats_since(&cycle_baseline);
                    targets = WatchTargets::from_plans(&cycle.plans, &target);
                    let update = watch_state.plan_update(&targets);
                    apply_watch_update(&mut watcher, &mut watch_state, update, &mut on_cycle);

                    let current_has_error = has_error_diagnostic(&cycle.results, &cycle.diagnostics);
                    let recovered_from_error = last_cycle_had_error && !current_has_error;
                    last_cycle_had_error = current_has_error;

                    let any_changed = cycle.results.iter().any(|entry| entry.changed);
                    if any_changed
                        || has_non_derived_diagnostics(&cycle.results, &cycle.diagnostics)
                        || recovered_from_error
                    {
                        on_cycle(&cycle.results, &cycle.diagnostics, &cycle_stats);
                    }
                }
                Err(err) => {
                    let cycle_stats = session.stats_since(&cycle_baseline);
                    last_cycle_had_error = true;
                    let diag = Diagnostic::new(DiagnosticLevel::Error, "watch.cycle-error", err.to_string(), None);
                    on_cycle(&[], &[diag], &cycle_stats);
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
    target: &ExecutionTarget,
    overrides: &ProjectOverrides,
    force: bool,
) -> Result<CycleOutput> {
    let ws_defaults = target.workspace_defaults_ref();

    match target {
        ExecutionTarget::Single { project_root, explicit_config, .. } => {
            let plan = session.plan_project(project_root, ws_defaults, explicit_config.as_deref(), overrides)?;
            let results = session.generate_project(&plan, force)?;
            let mut diagnostics = plan.diagnostics.clone();
            Diagnostic::sort_deterministic(&mut diagnostics);
            diagnostics.dedup();
            Ok(CycleOutput { plans: vec![plan], results, diagnostics })
        }
        ExecutionTarget::Workspace { projects, discovery_diagnostics, .. } => {
            let mut diagnostics = discovery_diagnostics.clone();
            if projects.is_empty() {
                Diagnostic::sort_deterministic(&mut diagnostics);
                diagnostics.dedup();
                return Ok(CycleOutput { plans: Vec::new(), results: Vec::new(), diagnostics });
            }

            let planned = session.plan_workspace_isolated(projects, ws_defaults, overrides)?;
            diagnostics.extend(planned.diagnostics);

            let mut results = Vec::new();
            for plan in &planned.plans {
                diagnostics.extend(plan.diagnostics.iter().cloned());
                match session.generate_project(plan, force) {
                    Ok(generated) => results.extend(generated),
                    Err(err) => {
                        diagnostics.push(
                            Diagnostic::new(
                                DiagnosticLevel::Error,
                                "workspace.project-error",
                                err.to_string(),
                                Some(plan.project_root.clone()),
                            )
                            .with_field("errorCode", err.code())
                            .with_field(
                                "errorClass",
                                if err.is_config_or_usage_error() { "config" } else { "runtime" },
                            ),
                        );
                    }
                }
            }
            Diagnostic::sort_deterministic(&mut diagnostics);
            diagnostics.dedup();
            Ok(CycleOutput { plans: planned.plans, results, diagnostics })
        }
    }
}

fn refresh_target(target: &mut ExecutionTarget) -> Result<()> {
    match target {
        ExecutionTarget::Single { workspace_root, workspace_defaults, .. } => {
            *workspace_defaults = workspace_root
                .as_deref()
                .map(load_workspace_defaults)
                .transpose()?
                .flatten()
                .map(|(path, defaults)| LoadedWorkspaceDefaults { path, defaults });
        }
        ExecutionTarget::Workspace {
            workspace_root,
            workspace_defaults,
            projects,
            skipped_disabled,
            skipped_non_library,
            discovery_diagnostics,
            ..
        } => {
            *workspace_defaults = load_workspace_defaults(workspace_root)?
                .map(|(path, defaults)| LoadedWorkspaceDefaults { path, defaults });
            let discovered = discover_projects(workspace_root, workspace_defaults.is_some())?;
            *projects = discovered.projects;
            *skipped_disabled = discovered.skipped_disabled;
            *skipped_non_library = discovered.skipped_non_library;
            *discovery_diagnostics = discovered.diagnostics;
        }
    }
    Ok(())
}

fn apply_pending_invalidation(session: &Session, pending: &mut PendingCycle) {
    if pending.clear_all_cache {
        session.clear_cache();
        pending.clear_all_cache = false;
        pending.invalidated_tsconfigs.clear();
        return;
    }
    for path in pending.invalidated_tsconfigs.drain(..) {
        session.invalidate_tsconfig(&path);
    }
}

#[derive(Debug, Default)]
struct WatchTargets {
    project_roots: Vec<Utf8PathBuf>,
    unplanned_roots: Vec<Utf8PathBuf>,
    territories: Vec<Utf8PathBuf>,
    barrel_outputs: Vec<Utf8PathBuf>,
    config_files: Vec<Utf8PathBuf>,
    tsconfig_files: Vec<Utf8PathBuf>,
    workspace_markers: Vec<Utf8PathBuf>,
    member_parent_dirs: Vec<Utf8PathBuf>,
}

impl WatchTargets {
    fn from_plans(plans: &[ProjectPlan], target: &ExecutionTarget) -> Self {
        let mut project_roots: Vec<Utf8PathBuf> = match target {
            ExecutionTarget::Single { project_root, .. } => vec![canonicalize_best_effort(project_root)],
            ExecutionTarget::Workspace { projects, .. } => {
                projects.iter().map(|root| canonicalize_best_effort(root)).collect()
            }
        };
        let mut planned_roots: FxHashSet<Utf8PathBuf> = FxHashSet::default();
        let mut territories = Vec::new();
        let mut barrel_outputs = Vec::new();
        let mut config_files = Vec::new();
        let mut tsconfig_files = Vec::new();
        let mut workspace_markers = Vec::new();
        let mut member_parent_dirs = Vec::new();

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

        if let ExecutionTarget::Single { explicit_config: Some(cfg), .. } = target {
            config_files.push(canonicalize_best_effort(cfg));
        }

        if let Some(ws_root) = target.workspace_root() {
            let ws_root = canonicalize_best_effort(ws_root);
            config_files.push(ws_root.join("firkin.toml"));
            workspace_markers.push(ws_root.join("firkin.toml"));
            workspace_markers.push(ws_root.join("pnpm-workspace.yaml"));
            workspace_markers.push(ws_root.join("package.json"));
            workspace_markers.push(ws_root.join(".moon/workspace.yml"));
            if matches!(target, ExecutionTarget::Workspace { .. }) {
                for root in &project_roots {
                    if let Some(parent) = root.parent().filter(|p| !p.as_str().is_empty()) {
                        member_parent_dirs.push(parent.to_owned());
                    }
                }
            }
        }

        sort_dedup(&mut project_roots);
        sort_dedup(&mut unplanned_roots);
        sort_dedup(&mut territories);
        sort_dedup(&mut barrel_outputs);
        sort_dedup(&mut config_files);
        sort_dedup(&mut tsconfig_files);
        sort_dedup(&mut workspace_markers);
        sort_dedup(&mut member_parent_dirs);

        Self {
            project_roots,
            unplanned_roots,
            territories,
            barrel_outputs,
            config_files,
            tsconfig_files,
            workspace_markers,
            member_parent_dirs,
        }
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
        for file in self.config_files.iter().chain(&self.tsconfig_files).chain(&self.workspace_markers) {
            let Some(parent) = file.parent().filter(|p| !p.as_str().is_empty()) else {
                continue;
            };
            if parent.is_dir() && !recursive_dirs.iter().any(|rec| parent.starts_with(rec)) {
                dirs.push(parent.to_owned());
            }
        }
        for dir in &self.member_parent_dirs {
            if dir.is_dir() && !recursive_dirs.iter().any(|rec| dir.starts_with(rec)) {
                dirs.push(dir.clone());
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

struct WatchStateSnapshot {
    recursive: Vec<Utf8PathBuf>,
    non_recursive: FxHashSet<Utf8PathBuf>,
}

struct PendingWatchUpdate {
    unwatch_ops: Vec<PathOp>,
    watch_ops: Vec<PathOp>,
    next_state: WatchStateSnapshot,
}

impl ActiveWatches {
    fn plan_update(&self, targets: &WatchTargets) -> PendingWatchUpdate {
        let desired_recursive = targets.recursive_watch_dirs();
        let desired_non_recursive = targets.non_recursive_watch_dirs(&desired_recursive);
        let desired_non_recursive_set: FxHashSet<Utf8PathBuf> = desired_non_recursive.iter().cloned().collect();

        let mut unwatch_ops = Vec::new();
        for dir in &self.recursive {
            if !desired_recursive.contains(dir) {
                unwatch_ops.push(PathOp::unwatch(dir.as_std_path().to_path_buf()));
            }
        }
        for dir in &self.non_recursive {
            if !desired_non_recursive_set.contains(dir) {
                unwatch_ops.push(PathOp::unwatch(dir.as_std_path().to_path_buf()));
            }
        }

        let mut watch_ops = Vec::new();
        for dir in &desired_recursive {
            if !self.recursive.contains(dir) {
                watch_ops.push(PathOp::watch_recursive(dir.as_std_path().to_path_buf()));
            }
        }
        for dir in &desired_non_recursive {
            if !self.non_recursive.contains(dir) {
                watch_ops.push(PathOp::watch_non_recursive(dir.as_std_path().to_path_buf()));
            }
        }

        PendingWatchUpdate {
            unwatch_ops,
            watch_ops,
            next_state: WatchStateSnapshot { recursive: desired_recursive, non_recursive: desired_non_recursive_set },
        }
    }

    fn commit(&mut self, snapshot: WatchStateSnapshot) {
        self.recursive = snapshot.recursive;
        self.non_recursive = snapshot.non_recursive;
    }
}

fn apply_watch_update<F>(
    watcher: &mut RecommendedWatcher,
    watch_state: &mut ActiveWatches,
    update: PendingWatchUpdate,
    on_cycle: &mut F,
) where
    F: FnMut(&[EntryGenerateResult], &[Diagnostic], &RunStats),
{
    // Unwatch removed/deleted paths best-effort so a vanished directory never blocks adding new watches.
    for op in update.unwatch_ops {
        drop(watcher.update_paths(vec![op]));
    }
    if update.watch_ops.is_empty() {
        watch_state.commit(update.next_state);
    } else if let Err(err) = watcher.update_paths(update.watch_ops) {
        emit_notify_warning(&err.source, on_cycle);
    } else {
        watch_state.commit(update.next_state);
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct EventImpact {
    invalidated_tsconfigs: Vec<Utf8PathBuf>,
    clear_all_cache: bool,
    reload_target: bool,
}

fn classify_event(event: &Event, targets: &WatchTargets) -> Option<EventImpact> {
    let (is_remove, is_rename_or_remove) = match event.kind {
        EventKind::Access(_) => return None,
        EventKind::Remove(_) => (true, true),
        EventKind::Modify(ModifyKind::Name(_)) => (false, true),
        EventKind::Any | EventKind::Create(_) | EventKind::Modify(_) | EventKind::Other => (false, false),
    };

    if event.need_rescan() {
        return Some(EventImpact { invalidated_tsconfigs: Vec::new(), clear_all_cache: true, reload_target: true });
    }

    let mut relevant = false;
    let mut impact = EventImpact::default();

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

        if targets.workspace_markers.contains(&path) {
            relevant = true;
            impact.reload_target = true;
            if path.file_name() == Some("package.json") {
                impact.invalidated_tsconfigs.push(path);
            }
            continue;
        }

        if targets.tsconfig_files.contains(&path) {
            relevant = true;
            impact.invalidated_tsconfigs.push(path);
            continue;
        }

        if targets.config_files.contains(&path) {
            relevant = true;
            impact.reload_target = true;
            continue;
        }

        if is_relevant_change(&path, &targets.territories, &targets.barrel_outputs) {
            relevant = true;
            record_config_impact(&path, &mut impact);
            continue;
        }

        // Config changes in or above any watched project root (including projects whose initial
        // plan failed or whose entries are all skipped) must trigger a rebuild cycle.
        if let Some(name) = path.file_name()
            && is_config_filename(name)
            && is_config_in_watched_scope(&path, &targets.project_roots)
        {
            relevant = true;
            record_config_impact(&path, &mut impact);
            continue;
        }

        // Directory creations, renames, and removals inside a territory, unplanned project, or
        // workspace member parent dir (for newly added/removed packages).
        let is_hidden_or_temp = path.file_name().is_some_and(|n| n.starts_with('.'));
        let maybe_dir = path.is_dir() || (is_rename_or_remove && !is_hidden_or_temp && path.extension().is_none());
        if maybe_dir {
            if is_dir_in_watched_scope(&path, &targets.territories)
                || is_dir_in_watched_scope(&path, &targets.unplanned_roots)
            {
                relevant = true;
                continue;
            }
            if !is_hidden_or_temp
                && !targets.member_parent_dirs.is_empty()
                && path.parent().is_some_and(|p| targets.member_parent_dirs.iter().any(|mp| mp == p))
            {
                relevant = true;
                impact.reload_target = true;
                continue;
            }
        }

        // Source edits inside projects that failed to plan on the previous cycle trigger retries.
        if !targets.unplanned_roots.is_empty() && is_relevant_change(&path, &targets.unplanned_roots, &[]) {
            relevant = true;
            record_config_impact(&path, &mut impact);
        }
    }

    relevant.then_some(impact)
}

fn record_config_impact(path: &Utf8Path, impact: &mut EventImpact) {
    let Some(name) = path.file_name() else {
        return;
    };
    if is_tsconfig_filename(name) || name == "package.json" {
        impact.invalidated_tsconfigs.push(path.to_owned());
    }
    if name == "firkin.toml" || name == "package.json" {
        impact.reload_target = true;
    }
}

#[derive(Default)]
struct PendingCycle {
    deadline: Option<Instant>,
    invalidated_tsconfigs: Vec<Utf8PathBuf>,
    clear_all_cache: bool,
    reload_target: bool,
}

fn apply_event(event: &Event, targets: &WatchTargets, debounce: Duration, pending: &mut PendingCycle) {
    if let Some(impact) = classify_event(event, targets) {
        pending.clear_all_cache |= impact.clear_all_cache;
        pending.reload_target |= impact.reload_target;
        for ts in impact.invalidated_tsconfigs {
            if !pending.invalidated_tsconfigs.contains(&ts) {
                pending.invalidated_tsconfigs.push(ts);
            }
        }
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
    F: FnMut(&[EntryGenerateResult], &[Diagnostic], &RunStats),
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
    F: FnMut(&[EntryGenerateResult], &[Diagnostic], &RunStats),
{
    let diag = Diagnostic::new(
        DiagnosticLevel::Warn,
        "watch.notify-error",
        format!("filesystem watcher reported an error: {err}"),
        None,
    );
    on_cycle(&[], &[diag], &RunStats::default());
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

fn has_error_diagnostic(results: &[EntryGenerateResult], project_diagnostics: &[Diagnostic]) -> bool {
    project_diagnostics.iter().any(|diag| diag.level == DiagnosticLevel::Error)
        || results.iter().any(|entry| entry.diagnostics.iter().any(|diag| diag.level == DiagnosticLevel::Error))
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
