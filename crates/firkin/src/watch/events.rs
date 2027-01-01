//! Classifying filesystem events and debouncing them into a pending regeneration cycle.

use super::targets::WatchTargets;
use super::{POLL_INTERVAL, is_config_filename, is_config_in_watched_scope, is_relevant_change};
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use notify::event::ModifyKind;
use notify::{Event, EventKind};

use crate::file_io::{canonicalize_best_effort, is_tsconfig_filename, normalize_lexical};
use crate::scanner::DEFAULT_DENY_DIRS;
use crate::types::{Diagnostic, DiagnosticCode, DiagnosticLevel, EntryGenerateResult, RunStats};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct EventImpact {
    pub(super) invalidated_tsconfigs: Vec<Utf8PathBuf>,
    pub(super) clear_all_cache: bool,
    pub(super) reload_target: bool,
}

pub(super) fn classify_event(event: &Event, targets: &WatchTargets) -> Option<EventImpact> {
    let (is_remove, is_rename_or_remove) = match event.kind {
        EventKind::Access(_) => return None,
        EventKind::Remove(_) => (true, true),
        EventKind::Modify(ModifyKind::Name(_)) => (false, true),
        EventKind::Any | EventKind::Create(_) | EventKind::Modify(_) | EventKind::Other => (false, false),
    };
    // A file's content or metadata changing matters only when a plan read it. Any other event may add or remove a
    // file a plan would read, so it falls back to the territory rule.
    let in_place = matches!(event.kind, EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_)));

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

        if targets.is_input(utf8_path, &path) && !targets.barrel_outputs.contains(&path) {
            relevant = true;
            record_config_impact(&path, &mut impact);
            continue;
        }

        if !in_place && is_relevant_change(&path, &targets.territories, &targets.barrel_outputs) {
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

pub(super) fn record_config_impact(path: &Utf8Path, impact: &mut EventImpact) {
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

#[derive(Debug, Default)]
pub(super) struct PendingCycle {
    pub(super) deadline: Option<Instant>,
    pub(super) invalidated_tsconfigs: Vec<Utf8PathBuf>,
    pub(super) clear_all_cache: bool,
    pub(super) reload_target: bool,
    /// Whether a relevant filesystem event asked for this cycle, as opposed to only a rescan.
    pub(super) has_event: bool,
}

impl PendingCycle {
    /// Schedules a rescan after new watches were registered. The watcher drops events that predate a watch, so a
    /// change made between the scan that found a directory and the registration of its watch is seen only by
    /// scanning again.
    pub(super) fn schedule_rescan(&mut self, debounce: Duration) {
        self.reload_target = true;
        if self.deadline.is_none() {
            self.deadline = Some(Instant::now() + debounce);
        }
    }
}

pub(super) fn apply_event(event: &Event, targets: &WatchTargets, debounce: Duration, pending: &mut PendingCycle) {
    if let Some(impact) = classify_event(event, targets) {
        pending.clear_all_cache |= impact.clear_all_cache;
        pending.reload_target |= impact.reload_target;
        for ts in impact.invalidated_tsconfigs {
            if !pending.invalidated_tsconfigs.contains(&ts) {
                pending.invalidated_tsconfigs.push(ts);
            }
        }
        pending.has_event = true;
        pending.deadline = Some(Instant::now() + debounce);
    }
}

pub(super) fn drain_pending_events<F>(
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

pub(super) fn emit_notify_warning<F>(err: &notify::Error, on_cycle: &mut F)
where
    F: FnMut(&[EntryGenerateResult], &[Diagnostic], &RunStats),
{
    let diag = Diagnostic::new(
        DiagnosticLevel::Warn,
        DiagnosticCode::WatchNotifyError,
        format!("filesystem watcher reported an error: {err}"),
        None,
    );
    on_cycle(&[], &[diag], &RunStats::default());
}

pub(super) fn next_poll_timeout(debounce_deadline: Option<Instant>) -> Duration {
    match debounce_deadline {
        Some(deadline) => {
            let remaining = deadline.saturating_duration_since(Instant::now());
            remaining.min(POLL_INTERVAL)
        }
        None => POLL_INTERVAL,
    }
}

pub(super) fn is_dir_in_watched_scope(path: &Utf8Path, scopes: &[Utf8PathBuf]) -> bool {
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
