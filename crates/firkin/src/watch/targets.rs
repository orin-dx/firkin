//! What to watch: directories and config files derived from the last plans, and the diff against active watches.

use super::events::emit_notify_warning;

use camino::{Utf8Path, Utf8PathBuf};
use notify::{PathOp, RecommendedWatcher, Watcher};
use rustc_hash::FxHashSet;

use crate::file_io::{canonicalize_best_effort, normalize_lexical};
use crate::session::ExecutionTarget;
use crate::types::{Diagnostic, EntryGenerateResult, ProjectPlan, RunStats};

#[derive(Debug, Default)]
pub(super) struct WatchTargets {
    pub(super) project_roots: Vec<Utf8PathBuf>,
    pub(super) unplanned_roots: Vec<Utf8PathBuf>,
    pub(super) territories: Vec<Utf8PathBuf>,
    pub(super) barrel_outputs: Vec<Utf8PathBuf>,
    pub(super) config_files: Vec<Utf8PathBuf>,
    pub(super) tsconfig_files: Vec<Utf8PathBuf>,
    pub(super) workspace_markers: Vec<Utf8PathBuf>,
    pub(super) member_parent_dirs: Vec<Utf8PathBuf>,
    /// Every path some entry plan read, and every config file a project that failed to plan read or tried to read,
    /// sorted.
    pub(super) inputs: Vec<Utf8PathBuf>,
}

impl WatchTargets {
    pub(super) fn from_plans(plans: &[ProjectPlan], failed_inputs: &[Utf8PathBuf], target: &ExecutionTarget) -> Self {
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
        let mut inputs = failed_inputs.to_vec();

        for plan in plans {
            for entry in &plan.entries {
                inputs.extend(entry.inputs.iter().cloned());
            }
            let root = canonicalize_best_effort(&plan.project_root);
            planned_roots.insert(root.clone());
            project_roots.push(root);

            if let Some(tsconfig_path) = &plan.settings.tsconfig_path.value {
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
        sort_dedup(&mut inputs);

        Self {
            project_roots,
            unplanned_roots,
            territories,
            barrel_outputs,
            config_files,
            tsconfig_files,
            workspace_markers,
            member_parent_dirs,
            inputs,
        }
    }

    /// Whether a plan read the path an event names, spelled as the event gave it or canonicalized.
    pub(super) fn is_input(&self, raw: &Utf8Path, canonical: &Utf8Path) -> bool {
        self.inputs.binary_search_by(|input| input.as_path().cmp(canonical)).is_ok()
            || self.inputs.binary_search_by(|input| input.as_path().cmp(&normalize_lexical(raw))).is_ok()
    }

    pub(super) fn recursive_watch_dirs(&self) -> Vec<Utf8PathBuf> {
        let mut candidates = Vec::with_capacity(self.project_roots.len() + self.territories.len());
        for dir in self.project_roots.iter().chain(&self.territories) {
            if dir.is_dir() {
                candidates.push(dir.clone());
            }
        }
        prune_recursive_dirs(candidates)
    }

    pub(super) fn non_recursive_watch_dirs(&self, recursive_dirs: &[Utf8PathBuf]) -> Vec<Utf8PathBuf> {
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
        // An input outside every recursive watch, such as a file a relative `export *` names in a sibling package, is
        // watched through its directory, or itself when it is one.
        for input in &self.inputs {
            if recursive_dirs.iter().any(|rec| input.starts_with(rec)) {
                continue;
            }
            if input.is_dir() {
                dirs.push(input.clone());
            } else if let Some(parent) = input.parent().filter(|p| !p.as_str().is_empty() && p.is_dir()) {
                dirs.push(parent.to_owned());
            }
        }
        sort_dedup(&mut dirs);
        dirs
    }
}

#[derive(Default)]
pub(super) struct ActiveWatches {
    pub(super) recursive: Vec<Utf8PathBuf>,
    pub(super) non_recursive: FxHashSet<Utf8PathBuf>,
}

pub(super) struct WatchStateSnapshot {
    pub(super) recursive: Vec<Utf8PathBuf>,
    pub(super) non_recursive: FxHashSet<Utf8PathBuf>,
}

pub(super) struct PendingWatchUpdate {
    pub(super) unwatch_ops: Vec<PathOp>,
    pub(super) watch_ops: Vec<PathOp>,
    pub(super) next_state: WatchStateSnapshot,
}

impl ActiveWatches {
    pub(super) fn plan_update(&self, targets: &WatchTargets) -> PendingWatchUpdate {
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

    pub(super) fn commit(&mut self, snapshot: WatchStateSnapshot) {
        self.recursive = snapshot.recursive;
        self.non_recursive = snapshot.non_recursive;
    }
}

/// Applies `update` to `watcher` and returns whether it registered new watches.
pub(super) fn apply_watch_update<F>(
    watcher: &mut RecommendedWatcher,
    watch_state: &mut ActiveWatches,
    update: PendingWatchUpdate,
    on_cycle: &mut F,
) -> bool
where
    F: FnMut(&[EntryGenerateResult], &[Diagnostic], &RunStats),
{
    // Unwatch removed/deleted paths best-effort so a vanished directory never blocks adding new watches.
    for op in update.unwatch_ops {
        drop(watcher.update_paths(vec![op]));
    }
    if update.watch_ops.is_empty() {
        watch_state.commit(update.next_state);
        false
    } else if let Err(err) = watcher.update_paths(update.watch_ops) {
        emit_notify_warning(&err.source, on_cycle);
        false
    } else {
        watch_state.commit(update.next_state);
        true
    }
}

pub(super) fn prune_recursive_dirs(mut dirs: Vec<Utf8PathBuf>) -> Vec<Utf8PathBuf> {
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

pub(super) fn sort_dedup(paths: &mut Vec<Utf8PathBuf>) {
    paths.sort();
    paths.dedup();
}
