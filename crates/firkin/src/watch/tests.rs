use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use camino::{Utf8Path, Utf8PathBuf};
use notify::event::{AccessKind, AccessMode, DataChange, Flag, ModifyKind, RemoveKind};
use tempfile::TempDir;

use super::events::{EventImpact, PendingCycle, apply_event, classify_event};
use super::targets::{apply_watch_update, prune_recursive_dirs};
use super::*;
use crate::config::ProjectOverrides;
use crate::file_io::{atomic_write, canonicalize_utf8};
use crate::session::{ExecutionTarget, TargetRequest, resolve_execution_target};
use notify::EventKind;

/// How long a test waits for a watch cycle. Cycles normally arrive within a second; the margin covers `FSEvents` delivery
/// on a loaded machine, and a passing test never waits it out.
const CYCLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Stops a watch loop when dropped, so a failed assertion in a scoped test ends the loop instead of hanging the join.
struct StopOnDrop<'a>(&'a AtomicBool);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn tempdir_utf8() -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let raw = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let canon = canonicalize_utf8(&raw).unwrap();
    (dir, canon)
}

fn write_file(path: &Utf8Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn single_target(root: &Utf8Path) -> ExecutionTarget {
    ExecutionTarget::Single {
        project_root: root.to_owned(),
        workspace_root: None,
        workspace_defaults: None,
        explicit_config: None,
    }
}

fn workspace_target(ws_root: &Utf8Path) -> ExecutionTarget {
    resolve_execution_target(&TargetRequest {
        cwd: ws_root,
        workspace: true,
        explicit_root: Some(ws_root),
        explicit_config: None,
        has_explicit_entries: false,
    })
    .unwrap()
}

fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    cond()
}

fn recv_matching<T>(rx: &mpsc::Receiver<T>, step: &str, timeout: Duration, mut pred: impl FnMut(&T) -> bool) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for a watch cycle after: {step}");
        let item = rx.recv_timeout(remaining).unwrap_or_else(|err| panic!("no watch cycle after: {step} ({err})"));
        if pred(&item) {
            return item;
        }
    }
}

#[test]
fn watch_options_default_debounce_and_force() {
    let opts = WatchOptions::default();
    assert_eq!(opts.debounce, Duration::from_millis(75));
    assert!(!opts.force);
}

#[test]
fn is_relevant_change_blocks_self_barrel_outputs_and_accepts_mts_cts() {
    let territories = vec![Utf8PathBuf::from("/proj/src")];
    let barrels = vec![Utf8PathBuf::from("/proj/src/index.ts"), Utf8PathBuf::from("/proj/src/server.ts")];

    assert!(!is_relevant_change(Utf8Path::new("/proj/src/index.ts"), &territories, &barrels));
    assert!(!is_relevant_change(Utf8Path::new("/proj/src/./index.ts"), &territories, &barrels));
    assert!(!is_relevant_change(Utf8Path::new("/proj/src/server.ts"), &territories, &barrels));
    assert!(is_relevant_change(Utf8Path::new("/proj/src/button.ts"), &territories, &barrels));
    assert!(is_relevant_change(Utf8Path::new("/proj/src/esm.mts"), &territories, &barrels));
    assert!(is_relevant_change(Utf8Path::new("/proj/src/cjs.cts"), &territories, &barrels));
}

#[test]
fn is_relevant_change_uses_path_component_territory_boundaries() {
    let territories = vec![Utf8PathBuf::from("/proj/src/foo")];
    let barrels = vec![Utf8PathBuf::from("/proj/src/foo/index.ts")];

    assert!(is_relevant_change(Utf8Path::new("/proj/src/foo/a.ts"), &territories, &barrels));
    assert!(is_relevant_change(Utf8Path::new("/proj/src/foo/nested/b.tsx"), &territories, &barrels));
    assert!(!is_relevant_change(Utf8Path::new("/proj/src/foobar/a.ts"), &territories, &barrels));
    assert!(!is_relevant_change(Utf8Path::new("/proj/src/foo.ts"), &territories, &barrels));
    assert!(!is_relevant_change(Utf8Path::new("/proj/src/foo"), &territories, &barrels));
}

#[test]
fn is_relevant_change_filters_default_deny_dirs() {
    let territories = vec![Utf8PathBuf::from("/proj/src")];
    let barrels = Vec::new();

    for deny_dir in DEFAULT_DENY_DIRS {
        let ts_path = Utf8PathBuf::from(format!("/proj/src/{deny_dir}/mod.ts"));
        assert!(!is_relevant_change(&ts_path, &territories, &barrels), "expected {ts_path} to be ignored");

        let nested_ts = Utf8PathBuf::from(format!("/proj/src/sub/{deny_dir}/deep/mod.tsx"));
        assert!(!is_relevant_change(&nested_ts, &territories, &barrels), "expected {nested_ts} to be ignored");

        let pkg_path = Utf8PathBuf::from(format!("/proj/src/{deny_dir}/pkg/package.json"));
        assert!(!is_relevant_change(&pkg_path, &territories, &barrels), "expected {pkg_path} to be ignored");
    }

    let build_parent_territories = vec![Utf8PathBuf::from("/tmp/build/myproj/src")];
    assert!(is_relevant_change(Utf8Path::new("/tmp/build/myproj/src/button.ts"), &build_parent_territories, &barrels));
}

#[test]
fn is_relevant_change_triggers_on_project_and_workspace_configs() {
    let territories = vec![Utf8PathBuf::from("/ws/packages/app/src")];
    let barrels = Vec::new();

    for path in [
        "/ws/packages/app/firkin.toml",
        "/ws/packages/app/package.json",
        "/ws/packages/app/tsconfig.json",
        "/ws/packages/app/tsconfig.build.json",
        "/ws/tsconfig.base.json",
        "/ws/firkin.toml",
    ] {
        assert!(is_relevant_change(Utf8Path::new(path), &territories, &barrels), "expected {path} to be relevant");
    }

    for path in [
        "/ws/packages/other/tsconfig.json",
        "/ws/packages/app2/firkin.toml",
        "/other/package.json",
        "/tsconfig.json",
        "/ws/packages/app/tsconfig.toml",
        "/ws/packages/app/tsconfig.json.bak",
        "/ws/packages/app/my-tsconfig.json",
    ] {
        assert!(!is_relevant_change(Utf8Path::new(path), &territories, &barrels), "expected {path} to be ignored");
    }
}

#[test]
fn is_relevant_change_ignores_non_ts_files() {
    let territories = vec![Utf8PathBuf::from("/proj/src")];
    let barrels = Vec::new();

    for path in [
        "/proj/src/styles.css",
        "/proj/src/README.md",
        "/proj/src/script.js",
        "/proj/src/component.jsx",
        "/proj/src/data.json",
        "/proj/src/.tmpAbCdEf",
        "/proj/src/Makefile",
    ] {
        assert!(!is_relevant_change(Utf8Path::new(path), &territories, &barrels), "expected {path} to be ignored");
    }
}

#[test]
fn prune_recursive_dirs_removes_nested_paths_without_string_prefix_bugs() {
    let pruned = prune_recursive_dirs(vec![
        Utf8PathBuf::from("/proj/src/hooks"),
        Utf8PathBuf::from("/proj/src"),
        Utf8PathBuf::from("/proj"),
        Utf8PathBuf::from("/proj2/src"),
        Utf8PathBuf::from("/proj/src/hooks"),
    ]);

    assert_eq!(pruned, vec![Utf8PathBuf::from("/proj"), Utf8PathBuf::from("/proj2/src")]);
}

#[test]
fn active_watches_diffs_and_emits_unwatch_for_removed_directories() {
    let (_dir, root) = tempdir_utf8();
    let dir_a = root.join("packages/a");
    let dir_b = root.join("packages/b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();

    let mut watches = ActiveWatches::default();
    let targets_both = WatchTargets { project_roots: vec![dir_a.clone(), dir_b.clone()], ..WatchTargets::default() };
    let initial = watches.plan_update(&targets_both);
    assert_eq!(initial.unwatch_ops.len(), 0);
    assert_eq!(initial.watch_ops.len(), 2);
    watches.commit(initial.next_state);

    // Removing `dir_b` from targets emits an unwatch op for `dir_b` and zero watch_ops.
    let targets_only_a = WatchTargets { project_roots: vec![dir_a], ..WatchTargets::default() };
    let diff = watches.plan_update(&targets_only_a);
    assert_eq!(diff.unwatch_ops.len(), 1);
    assert_eq!(diff.unwatch_ops[0].as_path(), dir_b.as_std_path());
    assert_eq!(diff.watch_ops.len(), 0);
    watches.commit(diff.next_state);
    assert_eq!(watches.recursive.len(), 1);
}

#[test]
fn apply_watch_update_reports_whether_it_registered_new_watches() {
    let (_dir, root) = tempdir_utf8();
    let project = root.join("packages/a");
    fs::create_dir_all(&project).unwrap();
    let (tx, _rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher = RecommendedWatcher::new(tx, Config::default()).unwrap();
    let mut active = ActiveWatches::default();
    let mut warnings = Vec::new();
    let mut on_cycle = |_: &[EntryGenerateResult], diags: &[Diagnostic], _: &RunStats| {
        warnings.extend(diags.iter().map(|d| d.code.as_str().to_owned()));
    };
    let targets = WatchTargets { project_roots: vec![project.clone()], ..WatchTargets::default() };

    let first = active.plan_update(&targets);
    assert!(apply_watch_update(&mut watcher, &mut active, first, &mut on_cycle));
    assert_eq!(active.recursive, vec![project]);

    let unchanged = active.plan_update(&targets);
    assert!(!apply_watch_update(&mut watcher, &mut active, unchanged, &mut on_cycle));

    let removed = active.plan_update(&WatchTargets::default());
    assert!(!apply_watch_update(&mut watcher, &mut active, removed, &mut on_cycle));
    assert_eq!(active.recursive, Vec::<Utf8PathBuf>::new());
    assert_eq!(warnings, Vec::<String>::new());
}

#[test]
fn schedule_rescan_reloads_the_target_without_counting_as_an_event() {
    let debounce = Duration::from_millis(40);
    let before = Instant::now();
    let mut pending = PendingCycle::default();
    pending.schedule_rescan(debounce);
    assert!(pending.deadline.is_some_and(|deadline| deadline >= before + debounce));
    assert!(pending.reload_target);
    assert!(!pending.has_event);

    // A deadline an event already set stands, so a rescan never postpones a pending cycle.
    let mut pending = PendingCycle { deadline: Some(before), has_event: true, ..PendingCycle::default() };
    pending.schedule_rescan(Duration::from_secs(60));
    assert_eq!(pending.deadline, Some(before));
    assert!(pending.has_event);
}

#[test]
fn apply_event_marks_only_relevant_events() {
    let targets = WatchTargets {
        territories: vec![Utf8PathBuf::from("/proj/src")],
        inputs: vec![Utf8PathBuf::from("/proj/src/button.ts")],
        ..WatchTargets::default()
    };
    let mut pending = PendingCycle::default();

    let css = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(std::path::PathBuf::from("/proj/src/styles.css"));
    apply_event(&css, &targets, Duration::from_millis(40), &mut pending);
    assert!(!pending.has_event);
    assert_eq!(pending.deadline, None);

    let ts = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(std::path::PathBuf::from("/proj/src/button.ts"));
    apply_event(&ts, &targets, Duration::from_millis(40), &mut pending);
    assert!(pending.has_event);
    assert!(pending.deadline.is_some());
}

#[test]
fn classify_event_scopes_tsconfig_invalidation_and_detects_rescan() {
    let targets = WatchTargets {
        project_roots: vec![Utf8PathBuf::from("/proj")],
        unplanned_roots: Vec::new(),
        territories: vec![Utf8PathBuf::from("/proj/src")],
        barrel_outputs: vec![Utf8PathBuf::from("/proj/src/index.ts")],
        config_files: Vec::new(),
        tsconfig_files: vec![Utf8PathBuf::from("/proj/tsconfig.json")],
        workspace_markers: Vec::new(),
        member_parent_dirs: Vec::new(),
        inputs: vec![Utf8PathBuf::from("/proj/src/button.ts")],
    };

    let access_event = Event::new(EventKind::Access(AccessKind::Open(AccessMode::Read)))
        .add_path(std::path::PathBuf::from("/proj/src/button.ts"));
    assert_eq!(classify_event(&access_event, &targets), None);

    let barrel_event = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(std::path::PathBuf::from("/proj/src/index.ts"));
    assert_eq!(classify_event(&barrel_event, &targets), None);

    let barrel_remove =
        Event::new(EventKind::Remove(RemoveKind::File)).add_path(std::path::PathBuf::from("/proj/src/index.ts"));
    assert_eq!(classify_event(&barrel_remove, &targets), Some(EventImpact::default()));

    let dir_rename = Event::new(EventKind::Modify(ModifyKind::Name(notify::event::RenameMode::Any)))
        .add_path(std::path::PathBuf::from("/proj/src/components"));
    assert_eq!(classify_event(&dir_rename, &targets), Some(EventImpact::default()));

    let temp_rename = Event::new(EventKind::Modify(ModifyKind::Name(notify::event::RenameMode::Any)))
        .add_path(std::path::PathBuf::from("/proj/src/.tmpAbCdEf"));
    assert_eq!(classify_event(&temp_rename, &targets), None);

    let ts_event = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(std::path::PathBuf::from("/proj/src/button.ts"));
    assert_eq!(classify_event(&ts_event, &targets), Some(EventImpact::default()));

    let tsconfig_event = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(std::path::PathBuf::from("/proj/tsconfig.json"));
    assert_eq!(
        classify_event(&tsconfig_event, &targets),
        Some(EventImpact {
            invalidated_tsconfigs: vec![Utf8PathBuf::from("/proj/tsconfig.json")],
            clear_all_cache: false,
            reload_target: false,
        })
    );

    let mut rescan_event = Event::new(EventKind::Other);
    rescan_event.attrs.set_flag(Flag::Rescan);
    assert_eq!(
        classify_event(&rescan_event, &targets),
        Some(EventImpact { invalidated_tsconfigs: Vec::new(), clear_all_cache: true, reload_target: true })
    );
}

#[test]
fn classify_event_decides_content_edits_by_plan_inputs_and_keeps_the_territory_rule_for_new_files() {
    let targets = WatchTargets {
        project_roots: vec![Utf8PathBuf::from("/proj")],
        territories: vec![Utf8PathBuf::from("/proj/src")],
        barrel_outputs: vec![Utf8PathBuf::from("/proj/src/index.ts"), Utf8PathBuf::from("/proj/src/ui/index.ts")],
        inputs: vec![
            Utf8PathBuf::from("/proj/lib/impl.ts"),
            Utf8PathBuf::from("/proj/src/a.ts"),
            Utf8PathBuf::from("/proj/src/ui/index.ts"),
        ],
        ..WatchTargets::default()
    };
    let event = |kind: EventKind, path: &str| Event::new(kind).add_path(std::path::PathBuf::from(path));
    let edit = EventKind::Modify(ModifyKind::Data(DataChange::Content));
    let touch = EventKind::Modify(ModifyKind::Metadata(notify::event::MetadataKind::WriteTime));
    let create = EventKind::Create(notify::event::CreateKind::File);

    // An `export *` target outside the entry directory is an input, so editing it rebuilds.
    assert_eq!(classify_event(&event(edit, "/proj/lib/impl.ts"), &targets), Some(EventImpact::default()));
    assert_eq!(classify_event(&event(touch, "/proj/src/a.ts"), &targets), Some(EventImpact::default()));
    // A file in the entry directory that no plan read, such as a test file, does not.
    assert_eq!(classify_event(&event(edit, "/proj/src/a.test.ts"), &targets), None);
    assert_eq!(classify_event(&event(edit, "/proj/lib/other.ts"), &targets), None);
    // A peer barrel is an input of the entry that re-exports it, but a write to it never triggers a cycle.
    assert_eq!(classify_event(&event(edit, "/proj/src/ui/index.ts"), &targets), None);
    // A new file in the entry directory may be scanned, so it rebuilds; one outside it does not.
    assert_eq!(classify_event(&event(create, "/proj/src/new.ts"), &targets), Some(EventImpact::default()));
    assert_eq!(classify_event(&event(create, "/proj/lib/new.ts"), &targets), None);
}

#[test]
fn inputs_outside_recursive_watches_are_watched_through_their_directory() {
    let (_dir, root) = tempdir_utf8();
    write_file(&root.join("app/src/a.ts"), "export * from \"../../shared/impl\";\n");
    write_file(&root.join("shared/impl.ts"), "export const impl = 1;\n");
    fs::create_dir_all(root.join("shared/empty")).unwrap();
    let targets = WatchTargets {
        project_roots: vec![root.join("app")],
        inputs: vec![root.join("app/src/a.ts"), root.join("shared/empty"), root.join("shared/impl.ts")],
        ..WatchTargets::default()
    };
    let recursive = targets.recursive_watch_dirs();
    assert_eq!(recursive, vec![root.join("app")]);
    assert_eq!(targets.non_recursive_watch_dirs(&recursive), vec![root.join("shared"), root.join("shared/empty")]);
}

#[test]
fn watch_projects_handles_atomic_save_burst_debounce_delete_recreate_and_config_edits() {
    let (_dir, root) = tempdir_utf8();
    write_file(&root.join("tsconfig.base.json"), r#"{ "compilerOptions": {} }"#);
    write_file(
        &root.join("tsconfig.json"),
        r#"{ "extends": "./tsconfig.base.json", "compilerOptions": { "moduleResolution": "NodeNext" } }"#,
    );
    write_file(&root.join("package.json"), r#"{ "type": "commonjs" }"#);
    write_file(&root.join("src/alpha.ts"), "export const alpha = 1;\n");

    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop);
    let root_worker = root.clone();

    let (cycle_tx, cycle_rx) = mpsc::channel::<(Vec<(String, bool, String)>, Vec<String>, RunStats)>();

    let handle = thread::spawn(move || {
        let session = Session::new();
        let overrides = ProjectOverrides::default();
        let request = WatchRequest {
            target: single_target(&root_worker),
            overrides: &overrides,
            options: WatchOptions { debounce: Duration::from_millis(60), force: false },
        };
        watch_projects(&session, &request, &stop_worker, |results, diagnostics, stats| {
            let summary: Vec<(String, bool, String)> =
                results.iter().map(|r| (r.name.clone(), r.changed, r.content.clone())).collect();
            let codes: Vec<String> = diagnostics.iter().map(|d| d.code.as_str().to_owned()).collect();
            cycle_tx.send((summary, codes, stats.clone())).expect("send watch cycle");
        })
    });

    // 1. Initial cycle.
    let (initial, _, initial_stats) = cycle_rx.recv_timeout(CYCLE_TIMEOUT).expect("initial watch cycle");
    assert_eq!(initial.len(), 1);
    assert!(initial[0].1);
    assert_eq!(initial_stats.files_parsed, 1);
    assert!(initial[0].2.contains("export { alpha } from \"./alpha\";"));

    // 2. Atomic rename-over save triggers regeneration and returns per-cycle delta stats.
    atomic_write(&root.join("src/beta.ts"), b"export const beta = 2;\n").unwrap();
    let (_, _, beta_stats) =
        recv_matching(&cycle_rx, "atomic save of src/beta.ts", CYCLE_TIMEOUT, |(entries, _, _)| {
            entries.iter().any(|(_, _, content)| content.contains("export { beta } from \"./beta\";"))
        });
    assert_eq!(beta_stats.files_parsed, 1);
    assert_eq!(beta_stats.cache_hits, 1);

    // 3. Burst debounce coalescing: rapidly writing 4 files produces barrel containing all 4.
    for i in 0..4 {
        write_file(&root.join(format!("src/burst_{i}.ts")), &format!("export const b{i} = {i};\n"));
    }
    drop(recv_matching(&cycle_rx, "burst of four writes", CYCLE_TIMEOUT, |(entries, _, _)| {
        entries.iter().any(|(_, _, c)| c.contains("b0") && c.contains("b1") && c.contains("b2") && c.contains("b3"))
    }));

    // 4. Deleting a `.ts` file removes its export.
    fs::remove_file(root.join("src/beta.ts")).unwrap();
    drop(recv_matching(&cycle_rx, "deleting src/beta.ts", CYCLE_TIMEOUT, |(entries, _, _)| {
        entries.iter().any(|(_, _, c)| !c.contains("beta") && c.contains("alpha"))
    }));

    // 5. Editing external `tsconfig.base.json` applies its new `exclude`.
    write_file(&root.join("tsconfig.base.json"), r#"{ "compilerOptions": {}, "exclude": ["src/burst_*.ts"] }"#);
    drop(recv_matching(&cycle_rx, "adding exclude to tsconfig.base.json", CYCLE_TIMEOUT, |(entries, _, _)| {
        entries.iter().any(|(_, _, c)| !c.contains("b0") && c.contains("alpha"))
    }));

    // 6. Editing `package.json` `"type": "module"` switches NodeNext to `.js` specifiers.
    write_file(&root.join("package.json"), r#"{ "type": "module" }"#);
    drop(recv_matching(&cycle_rx, "setting package.json \"type\": \"module\"", CYCLE_TIMEOUT, |(entries, _, _)| {
        entries.iter().any(|(_, _, c)| c.contains("\"./alpha.js\""))
    }));

    // 7. Editing `firkin.toml` updates header option; invalid `firkin.toml` emits `watch.cycle-error`,
    //    and fixing it back to the exact same settings still notifies `on_cycle` (error recovery!).
    write_file(&root.join("firkin.toml"), "header = false\n");
    drop(recv_matching(&cycle_rx, "writing firkin.toml header = false", CYCLE_TIMEOUT, |(entries, _, _)| {
        entries.iter().any(|(_, _, c)| !c.starts_with("// Generated"))
    }));

    write_file(&root.join("firkin.toml"), "[broken toml\n");
    drop(recv_matching(&cycle_rx, "breaking firkin.toml", CYCLE_TIMEOUT, |(_, codes, _)| {
        codes.iter().any(|c| c == "watch.cycle-error")
    }));

    write_file(&root.join("firkin.toml"), "header = false\n");
    let (recovered_entries, recovered_codes, _) =
        recv_matching(&cycle_rx, "fixing firkin.toml", CYCLE_TIMEOUT, |(entries, codes, _)| {
            !entries.is_empty() && !codes.iter().any(|c| c == "watch.cycle-error")
        });
    assert!(!recovered_entries[0].1, "barrel bytes were unchanged, yet recovery cycle still fired");
    assert!(recovered_codes.is_empty() || recovered_codes.iter().all(|c| c != "watch.cycle-error"));

    // 8. Deleting and recreating `src/` re-watches and regenerates cleanly.
    // The watcher can write the barrel back into `src/` while it is being removed, so retry until it is gone.
    assert!(wait_until(CYCLE_TIMEOUT, || {
        drop(fs::remove_dir_all(root.join("src")));
        !root.join("src").exists()
    }));
    write_file(&root.join("src/fresh.ts"), "export const Fresh = 99;\n");
    drop(recv_matching(&cycle_rx, "recreating src/ with fresh.ts", CYCLE_TIMEOUT, |(entries, _, _)| {
        entries.iter().any(|(_, _, c)| c.contains("export { Fresh } from \"./fresh.js\";"))
    }));

    // Confirm writing the barrel itself does not trigger an extra feedback cycle.
    assert!(cycle_rx.recv_timeout(Duration::from_millis(200)).is_err());

    stop.store(true, Ordering::Relaxed);
    let result = handle.join().expect("watch thread join");
    assert!(result.is_ok(), "watch_projects returned error: {result:?}");
}

/// Editing an `export *` target outside the entry directory, inside or outside the project, rebuilds the barrel.
#[test]
fn watch_projects_rebuilds_when_a_star_target_outside_the_entry_changes() {
    let (_dir, root) = tempdir_utf8();
    let project = root.join("app");
    write_file(&project.join("tsconfig.json"), "{}");
    write_file(&project.join("firkin.toml"), "header = false\n");
    write_file(&project.join("src/a.ts"), "export * from \"../lib/impl\";\nexport * from \"../../shared/ext\";\n");
    write_file(&project.join("lib/impl.ts"), "export const one = 1;\n");
    write_file(&root.join("shared/ext.ts"), "export const ext = 1;\n");

    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop);
    let project_worker = project.clone();
    let (cycle_tx, cycle_rx) = mpsc::channel::<Vec<String>>();
    let handle = thread::spawn(move || {
        let session = Session::new();
        let overrides = ProjectOverrides::default();
        let request = WatchRequest {
            target: single_target(&project_worker),
            overrides: &overrides,
            options: WatchOptions { debounce: Duration::from_millis(30), force: false },
        };
        watch_projects(&session, &request, &stop_worker, |results, _, _| {
            cycle_tx.send(results.iter().map(|r| r.content.clone()).collect()).expect("send watch cycle");
        })
    });

    let initial = cycle_rx.recv_timeout(CYCLE_TIMEOUT).expect("initial watch cycle");
    assert_eq!(initial, vec!["export { ext, one } from \"./a\";\n".to_owned()]);

    write_file(&project.join("lib/impl.ts"), "export const one = 1;\nexport const two = 2;\n");
    drop(recv_matching(&cycle_rx, "editing lib/impl.ts", CYCLE_TIMEOUT, |contents| {
        contents == &vec!["export { ext, one, two } from \"./a\";\n".to_owned()]
    }));

    write_file(&root.join("shared/ext.ts"), "export const ext = 1;\nexport const more = 2;\n");
    drop(recv_matching(&cycle_rx, "editing shared/ext.ts", CYCLE_TIMEOUT, |contents| {
        contents == &vec!["export { ext, more, one, two } from \"./a\";\n".to_owned()]
    }));

    stop.store(true, Ordering::Relaxed);
    let result = handle.join().expect("watch thread join");
    assert!(result.is_ok(), "watch_projects returned error: {result:?}");
}

#[test]
fn watch_projects_rescans_after_startup_without_repeating_the_initial_diagnostics() {
    let (_dir, root) = tempdir_utf8();
    write_file(&root.join("tsconfig.json"), "{}");
    write_file(&root.join("src/a.ts"), "export const Dup = 1;\n");
    write_file(&root.join("src/b.ts"), "export const Dup = 2;\n");

    let session = Session::new();
    let overrides = ProjectOverrides::default();
    let request = WatchRequest {
        target: single_target(&root),
        overrides: &overrides,
        options: WatchOptions { debounce: Duration::from_millis(20), force: false },
    };
    let stop = AtomicBool::new(false);
    let (cycle_tx, cycle_rx) = mpsc::channel::<(String, Vec<String>)>();

    let result = thread::scope(|scope| {
        let handle = scope.spawn(|| {
            watch_projects(&session, &request, &stop, |results, diagnostics, _| {
                let content = results.iter().map(|r| r.content.as_str()).collect::<String>();
                let mut codes: Vec<String> = diagnostics
                    .iter()
                    .chain(results.iter().flat_map(|r| &r.diagnostics))
                    .filter(|d| !d.is_derived_info())
                    .map(|d| d.code.as_str().to_owned())
                    .collect();
                codes.sort();
                cycle_tx.send((content, codes)).expect("send watch cycle");
            })
        });

        let stop_guard = StopOnDrop(&stop);
        let (_, initial_codes) = cycle_rx.recv_timeout(CYCLE_TIMEOUT).expect("initial watch cycle");
        assert!(!initial_codes.is_empty(), "fixture must produce a non-derived diagnostic");
        let initial_scanned = session.stats().files_scanned;

        // With no filesystem change at all, the watcher scans the project again once its watches are in place.
        assert!(
            wait_until(CYCLE_TIMEOUT, || session.stats().files_scanned > initial_scanned),
            "no rescan after the watches registered"
        );

        // A real change still reports the diagnostics that stand. Cycles run in order and the rescan already listed
        // the files, so a report from the rescan would arrive first: the next report must be this change's.
        write_file(&root.join("src/c.ts"), "export const Gamma = 3;\n");
        let (content, codes) = cycle_rx.recv_timeout(CYCLE_TIMEOUT).expect("cycle after adding src/c.ts");
        assert!(content.contains("export { Gamma } from \"./c\";"), "startup rescan repeated the initial report");
        assert_eq!(codes, initial_codes);

        drop(stop_guard);
        handle.join().expect("watch thread join")
    });
    assert!(result.is_ok(), "watch_projects returned error: {result:?}");
}

#[test]
fn watch_projects_handles_multi_project_workspace_and_empty_projects() {
    let session = Session::new();
    let stop = AtomicBool::new(true);
    let overrides = ProjectOverrides::default();
    let empty_req = WatchRequest {
        target: ExecutionTarget::Workspace {
            workspace_root: Utf8PathBuf::from("."),
            workspace_defaults: None,
            projects: Vec::new(),
            skipped_disabled: 0,
            skipped_non_library: 0,
            discovery_diagnostics: Vec::new(),
            auto_detected_marker: None,
        },
        overrides: &overrides,
        options: WatchOptions::default(),
    };
    let mut called = 0usize;
    watch_projects(&session, &empty_req, &stop, |_, _, _| {
        called += 1;
    })
    .unwrap();
    assert_eq!(called, 1);

    let (_dir, root) = tempdir_utf8();
    write_file(&root.join("pnpm-workspace.yaml"), "packages:\n  - 'packages/*'\n");
    let p1 = root.join("packages/a");
    let p2 = root.join("packages/b");
    write_file(&p1.join("package.json"), r#"{"name":"a","main":"dist/index.js"}"#);
    write_file(&p1.join("tsconfig.json"), "{}");
    write_file(&p1.join("src/one.ts"), "export const One = 1;\n");
    write_file(&p2.join("package.json"), r#"{"name":"b","main":"dist/index.js"}"#);
    write_file(&p2.join("tsconfig.json"), "{}");
    write_file(&p2.join("src/two.ts"), "export const Two = 2;\n");

    let ws_req = WatchRequest {
        target: workspace_target(&root),
        overrides: &overrides,
        options: WatchOptions { debounce: Duration::from_millis(10), force: false },
    };
    let mut total_entries = 0usize;
    watch_projects(&session, &ws_req, &stop, |entries, _, _| {
        total_entries += entries.len();
    })
    .unwrap();
    assert_eq!(total_entries, 2);
    assert!(p1.join("src/index.ts").exists());
    assert!(p2.join("src/index.ts").exists());
}

#[test]
fn watch_projects_reloads_workspace_defaults_and_rediscovers_member_projects() {
    let (_dir, ws_root) = tempdir_utf8();
    write_file(&ws_root.join("pnpm-workspace.yaml"), "packages:\n  - 'packages/*'\n");
    write_file(&ws_root.join("firkin.toml"), "[defaults]\nheader = true\n");
    let pkg = ws_root.join("packages/alpha");
    write_file(&pkg.join("package.json"), r#"{"name":"alpha","main":"dist/index.js"}"#);
    write_file(&pkg.join("tsconfig.json"), "{}");
    write_file(&pkg.join("src/a.ts"), "export const Alpha = 1;\n");

    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop);
    let ws_worker = ws_root.clone();
    let (cycle_tx, cycle_rx) = mpsc::channel::<Vec<(Utf8PathBuf, String)>>();

    let handle = thread::spawn(move || {
        let session = Session::new();
        let overrides = ProjectOverrides::default();
        let request = WatchRequest {
            target: workspace_target(&ws_worker),
            overrides: &overrides,
            options: WatchOptions { debounce: Duration::from_millis(40), force: false },
        };
        watch_projects(&session, &request, &stop_worker, |results, _diagnostics, _stats| {
            let contents: Vec<(Utf8PathBuf, String)> =
                results.iter().map(|r| (r.file.clone(), r.content.clone())).collect();
            cycle_tx.send(contents).expect("send watch cycle");
        })
    });

    let initial = cycle_rx.recv_timeout(CYCLE_TIMEOUT).expect("initial workspace watch cycle");
    assert_eq!(
        initial,
        vec![(
            pkg.join("src/index.ts"),
            "// Generated by firkin. Do not edit.\nexport { Alpha } from \"./a\";\n".to_owned()
        )]
    );

    // Editing workspace root firkin.toml reloads defaults.
    write_file(&ws_root.join("firkin.toml"), "[defaults]\nheader = false\n");
    drop(recv_matching(&cycle_rx, "editing workspace firkin.toml", CYCLE_TIMEOUT, |entries| {
        entries.iter().any(|(f, c)| f == &pkg.join("src/index.ts") && c == "export { Alpha } from \"./a\";\n")
    }));

    // Adding a new workspace package triggers workspace re-discovery and builds its barrel.
    let pkg_beta = ws_root.join("packages/beta");
    write_file(&pkg_beta.join("package.json"), r#"{"name":"beta","main":"dist/index.js"}"#);
    write_file(&pkg_beta.join("tsconfig.json"), "{}");
    write_file(&pkg_beta.join("src/b.ts"), "export const Beta = 2;\n");
    drop(recv_matching(&cycle_rx, "adding packages/beta", CYCLE_TIMEOUT, |entries| {
        entries.iter().any(|(f, c)| f == &pkg_beta.join("src/index.ts") && c == "export { Beta } from \"./b\";\n")
    }));
    assert_eq!(fs::read_to_string(pkg_beta.join("src/index.ts")).unwrap(), "export { Beta } from \"./b\";\n");

    stop.store(true, Ordering::Relaxed);
    let result = handle.join().expect("watch thread join");
    assert!(result.is_ok(), "watch_projects returned error: {result:?}");
}

#[test]
fn watch_projects_isolates_broken_workspace_project_and_recreates_removed_barrel() {
    let (_dir, root) = tempdir_utf8();
    write_file(&root.join("pnpm-workspace.yaml"), "packages:\n  - 'packages/*'\n");
    let healthy = root.join("packages/healthy");
    let broken = root.join("packages/broken");
    write_file(&healthy.join("package.json"), r#"{"name":"healthy","main":"dist/index.js"}"#);
    write_file(&healthy.join("tsconfig.json"), "{}");
    write_file(&healthy.join("src/ok.ts"), "export const OkVal = 1;\n");
    write_file(&broken.join("package.json"), r#"{"name":"broken","main":"dist/index.js"}"#);
    write_file(&broken.join("tsconfig.json"), "{ invalid json");
    write_file(&broken.join("src/bad.ts"), "export const BadVal = 1;\n");

    let stop = Arc::new(AtomicBool::new(true));
    let session = Session::new();
    let overrides = ProjectOverrides::default();
    let req = WatchRequest {
        target: workspace_target(&root),
        overrides: &overrides,
        options: WatchOptions { debounce: Duration::from_millis(10), force: false },
    };
    let mut captured_entries = Vec::new();
    let mut captured_diags = Vec::new();
    watch_projects(&session, &req, &stop, |entries, diags, _| {
        captured_entries.extend(entries.iter().map(|e| e.file.clone()));
        captured_diags.extend(diags.iter().cloned());
    })
    .unwrap();
    assert_eq!(captured_entries, vec![healthy.join("src/index.ts")]);
    assert!(healthy.join("src/index.ts").is_file());
    assert!(captured_diags.iter().any(|d| d.level == DiagnosticLevel::Error && d.code == "workspace.project-error"));

    let stop_live = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop_live);
    let root_worker = root.clone();
    let (tx, rx) = mpsc::channel::<Vec<Utf8PathBuf>>();
    let handle = thread::spawn(move || {
        let live_session = Session::new();
        let live_overrides = ProjectOverrides::default();
        let live_req = WatchRequest {
            target: workspace_target(&root_worker),
            overrides: &live_overrides,
            options: WatchOptions { debounce: Duration::from_millis(30), force: false },
        };
        watch_projects(&live_session, &live_req, &stop_worker, |entries, _, _| {
            tx.send(entries.iter().map(|e| e.file.clone()).collect()).expect("send cycle");
        })
    });

    assert_eq!(rx.recv_timeout(CYCLE_TIMEOUT).expect("initial cycle"), vec![healthy.join("src/index.ts")]);

    // Fixing broken package's tsconfig.json recovers it.
    write_file(&broken.join("tsconfig.json"), "{}");
    drop(recv_matching(&rx, "fixing the broken tsconfig.json", CYCLE_TIMEOUT, |files| {
        files.contains(&broken.join("src/index.ts"))
    }));
    assert!(broken.join("src/index.ts").is_file());

    // Deleting a barrel triggers immediate recreation.
    fs::remove_file(healthy.join("src/index.ts")).unwrap();
    drop(recv_matching(&rx, "deleting the healthy barrel", CYCLE_TIMEOUT, |files| {
        files.contains(&healthy.join("src/index.ts")) && healthy.join("src/index.ts").is_file()
    }));

    // Renaming a subdirectory inside a watched territory updates barrel specifiers immediately.
    write_file(&healthy.join("src/components/Btn.ts"), "export const Btn = 1;\n");
    drop(recv_matching(&rx, "adding src/components/Btn.ts", CYCLE_TIMEOUT, |_| {
        fs::read_to_string(healthy.join("src/index.ts")).is_ok_and(|c| c.contains("./components/Btn"))
    }));
    fs::rename(healthy.join("src/components"), healthy.join("src/ui")).unwrap();
    drop(recv_matching(&rx, "renaming src/components to src/ui", CYCLE_TIMEOUT, |_| {
        fs::read_to_string(healthy.join("src/index.ts")).is_ok_and(|c| c.contains("./ui/Btn"))
    }));

    stop_live.store(true, Ordering::Relaxed);
    handle.join().expect("join watch").unwrap();
}

type WorkspaceCycle = (Vec<(Utf8PathBuf, String)>, Vec<String>);

/// Watches the workspace at `ws_root` on a thread, sending each cycle's barrels and its error and warning messages.
fn spawn_workspace_watch(
    ws_root: &Utf8Path,
    stop: &Arc<AtomicBool>,
) -> (thread::JoinHandle<Result<()>>, mpsc::Receiver<WorkspaceCycle>) {
    let stop_worker = Arc::clone(stop);
    let ws_worker = ws_root.to_owned();
    let (cycle_tx, cycle_rx) = mpsc::channel::<WorkspaceCycle>();
    let handle = thread::spawn(move || {
        let session = Session::new();
        let overrides = ProjectOverrides::default();
        let request = WatchRequest {
            target: workspace_target(&ws_worker),
            overrides: &overrides,
            options: WatchOptions { debounce: Duration::from_millis(30), force: false },
        };
        watch_projects(&session, &request, &stop_worker, |results, diagnostics, _| {
            let barrels = results.iter().map(|r| (r.file.clone(), r.content.clone())).collect();
            let errors = diagnostics
                .iter()
                .filter(|d| d.level != crate::types::DiagnosticLevel::Info)
                .map(|d| d.message.clone())
                .collect();
            cycle_tx.send((barrels, errors)).expect("send watch cycle");
        })
    });
    (handle, cycle_rx)
}

/// A workspace with one member, `packages/app`, whose `firkin.toml` and tsconfig are given.
fn one_member_workspace(firkin_toml: &str, tsconfig: &str) -> (TempDir, Utf8PathBuf, Utf8PathBuf) {
    let (dir, ws_root) = tempdir_utf8();
    write_file(&ws_root.join("pnpm-workspace.yaml"), "packages:\n  - 'packages/*'\n");
    let app = ws_root.join("packages/app");
    write_file(&app.join("package.json"), r#"{"name":"app","main":"dist/index.js"}"#);
    write_file(&app.join("tsconfig.json"), tsconfig);
    write_file(&app.join("firkin.toml"), firkin_toml);
    write_file(&app.join("src/a.ts"), "export const Alpha = 1;\n");
    (dir, ws_root, app)
}

const HEADERLESS_BARREL: &str = "export { Alpha } from \"./a\";\n";
const HEADED_BARREL: &str = "// Generated by firkin. Do not edit.\nexport { Alpha } from \"./a\";\n";

/// A member whose `extends` base outside the member breaks stays watched through that base, so fixing it replans.
#[test]
fn watch_workspace_replans_a_member_after_its_broken_extends_base_is_fixed() {
    let (_dir, ws_root, app) = one_member_workspace("extends = \"../../shared/base.toml\"\n", "{}");
    let base = ws_root.join("shared/base.toml");
    write_file(&base, "header = false\n");
    let stop = Arc::new(AtomicBool::new(false));
    let (handle, cycle_rx) = spawn_workspace_watch(&ws_root, &stop);
    let barrel = app.join("src/index.ts");

    let initial = cycle_rx.recv_timeout(CYCLE_TIMEOUT).expect("initial watch cycle");
    assert_eq!(initial, (vec![(barrel.clone(), HEADERLESS_BARREL.to_owned())], Vec::new()));

    write_file(&base, "bogus = 1\n");
    drop(recv_matching(&cycle_rx, "breaking base.toml", CYCLE_TIMEOUT, |(_, errors)| {
        errors.iter().any(|e| e.contains("unknown config key `bogus`"))
    }));

    write_file(&base, "header = true\n");
    drop(recv_matching(&cycle_rx, "fixing base.toml", CYCLE_TIMEOUT, |(barrels, _)| {
        barrels == &vec![(barrel.clone(), HEADED_BARREL.to_owned())]
    }));
    assert_eq!(fs::read_to_string(&barrel).unwrap(), HEADED_BARREL);

    stop.store(true, Ordering::Relaxed);
    let result = handle.join().expect("watch thread join");
    assert!(result.is_ok(), "watch_projects returned error: {result:?}");
}

/// A member whose `extends` base does not exist yet plans once the base is created.
#[test]
fn watch_workspace_plans_a_member_once_its_missing_extends_base_is_created() {
    let (_dir, ws_root, app) = one_member_workspace("extends = \"../../shared/base.toml\"\n", "{}");
    fs::create_dir_all(ws_root.join("shared")).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let (handle, cycle_rx) = spawn_workspace_watch(&ws_root, &stop);
    let barrel = app.join("src/index.ts");

    let (barrels, errors) = cycle_rx.recv_timeout(CYCLE_TIMEOUT).expect("initial watch cycle");
    assert_eq!(barrels, Vec::new());
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("which does not exist"), "{errors:?}");

    write_file(&ws_root.join("shared/base.toml"), "header = true\n");
    drop(recv_matching(&cycle_rx, "creating base.toml", CYCLE_TIMEOUT, |(barrels, _)| {
        barrels == &vec![(barrel.clone(), HEADED_BARREL.to_owned())]
    }));
    assert_eq!(fs::read_to_string(&barrel).unwrap(), HEADED_BARREL);

    stop.store(true, Ordering::Relaxed);
    let result = handle.join().expect("watch thread join");
    assert!(result.is_ok(), "watch_projects returned error: {result:?}");
}

/// A tsconfig `extends` base outside the member that does not exist yet is an input, so creating it replans.
#[test]
fn watch_workspace_replans_a_member_once_its_missing_tsconfig_base_is_created() {
    let (_dir, ws_root, app) =
        one_member_workspace("header = false\n", r#"{"extends": "../../shared/tsconfig.base.json"}"#);
    write_file(&app.join("src/b.ts"), "export const Beta = 2;\n");
    fs::create_dir_all(ws_root.join("shared")).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let (handle, cycle_rx) = spawn_workspace_watch(&ws_root, &stop);
    let barrel = app.join("src/index.ts");

    let (barrels, warnings) = cycle_rx.recv_timeout(CYCLE_TIMEOUT).expect("initial watch cycle");
    let both = "export { Alpha } from \"./a\";\nexport { Beta } from \"./b\";\n";
    assert_eq!(barrels, vec![(barrel.clone(), both.to_owned())]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("tsconfig.base.json"), "{warnings:?}");

    write_file(&ws_root.join("shared/tsconfig.base.json"), r#"{"include": ["${configDir}/src/a.ts"]}"#);
    drop(recv_matching(&cycle_rx, "creating tsconfig.base.json", CYCLE_TIMEOUT, |(barrels, _)| {
        barrels == &vec![(barrel.clone(), HEADERLESS_BARREL.to_owned())]
    }));
    assert_eq!(fs::read_to_string(&barrel).unwrap(), HEADERLESS_BARREL);

    stop.store(true, Ordering::Relaxed);
    let result = handle.join().expect("watch thread join");
    assert!(result.is_ok(), "watch_projects returned error: {result:?}");
}
