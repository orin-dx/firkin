use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};
use notify::event::{AccessKind, AccessMode, DataChange, Flag, ModifyKind, RemoveKind};
use tempfile::TempDir;

use super::*;
use crate::file_io::canonicalize_utf8;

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

#[test]
fn watch_options_default_debounce_and_force() {
    let opts = WatchOptions::default();
    assert_eq!(opts.debounce, Duration::from_millis(75));
    assert!(!opts.force);
}

#[test]
fn is_relevant_change_blocks_self_barrel_outputs() {
    let territories = vec![Utf8PathBuf::from("/proj/src")];
    let barrels = vec![Utf8PathBuf::from("/proj/src/index.ts"), Utf8PathBuf::from("/proj/src/server.ts")];

    assert!(!is_relevant_change(Utf8Path::new("/proj/src/index.ts"), &territories, &barrels));
    assert!(!is_relevant_change(Utf8Path::new("/proj/src/./index.ts"), &territories, &barrels));
    assert!(!is_relevant_change(Utf8Path::new("/proj/src/server.ts"), &territories, &barrels));
    assert!(is_relevant_change(Utf8Path::new("/proj/src/button.ts"), &territories, &barrels));
}

#[test]
fn is_relevant_change_uses_path_component_territory_boundaries() {
    let territories = vec![Utf8PathBuf::from("/proj/src/foo")];
    let barrels = vec![Utf8PathBuf::from("/proj/src/foo/index.ts")];

    assert!(is_relevant_change(Utf8Path::new("/proj/src/foo/a.ts"), &territories, &barrels));
    assert!(is_relevant_change(Utf8Path::new("/proj/src/foo/nested/b.tsx"), &territories, &barrels));
    // Must not match sibling directory sharing a string prefix.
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

    // A denied directory name above the territory root must not suppress files inside the territory.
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
fn classify_event_ignores_access_and_detects_tsconfig_and_rescan() {
    let targets = WatchTargets {
        project_roots: vec![Utf8PathBuf::from("/proj")],
        unplanned_roots: Vec::new(),
        territories: vec![Utf8PathBuf::from("/proj/src")],
        barrel_outputs: vec![Utf8PathBuf::from("/proj/src/index.ts")],
        config_files: Vec::new(),
        tsconfig_files: vec![Utf8PathBuf::from("/proj/tsconfig.json")],
    };

    let access_event = Event::new(EventKind::Access(AccessKind::Open(AccessMode::Read)))
        .add_path(std::path::PathBuf::from("/proj/src/button.ts"));
    assert_eq!(classify_event(&access_event, &targets), None);

    let barrel_event = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(std::path::PathBuf::from("/proj/src/index.ts"));
    assert_eq!(classify_event(&barrel_event, &targets), None);

    let barrel_remove =
        Event::new(EventKind::Remove(RemoveKind::File)).add_path(std::path::PathBuf::from("/proj/src/index.ts"));
    assert_eq!(classify_event(&barrel_remove, &targets), Some(EventImpact { config_changed: false }));

    let dir_rename = Event::new(EventKind::Modify(ModifyKind::Name(notify::event::RenameMode::Any)))
        .add_path(std::path::PathBuf::from("/proj/src/components"));
    assert_eq!(classify_event(&dir_rename, &targets), Some(EventImpact { config_changed: false }));

    // Atomic-write temp files (`.tmpXXXXXX`) emit Name events during persist and must not self-trigger.
    let temp_rename = Event::new(EventKind::Modify(ModifyKind::Name(notify::event::RenameMode::Any)))
        .add_path(std::path::PathBuf::from("/proj/src/.tmpAbCdEf"));
    assert_eq!(classify_event(&temp_rename, &targets), None);

    let ts_event = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(std::path::PathBuf::from("/proj/src/button.ts"));
    assert_eq!(classify_event(&ts_event, &targets), Some(EventImpact { config_changed: false }));

    let tsconfig_event = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(std::path::PathBuf::from("/proj/tsconfig.json"));
    assert_eq!(classify_event(&tsconfig_event, &targets), Some(EventImpact { config_changed: true }));

    let mut rescan_event = Event::new(EventKind::Other);
    rescan_event.attrs.set_flag(Flag::Rescan);
    assert_eq!(classify_event(&rescan_event, &targets), Some(EventImpact { config_changed: true }));
}

#[test]
fn watch_projects_regenerates_barrel_on_source_change_and_stops_cleanly() {
    let (_dir, root) = tempdir_utf8();
    write_file(&root.join("tsconfig.json"), r#"{"compilerOptions":{"moduleResolution":"bundler"}}"#);
    write_file(&root.join("src/alpha.ts"), "export const alpha = 1;\n");

    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop);
    let root_worker = root.clone();

    let (cycle_tx, cycle_rx) = mpsc::channel::<Vec<(String, bool, String)>>();

    let handle = thread::spawn(move || {
        let session = Session::new();
        let projects = vec![root_worker];
        let opts = WatchOptions { debounce: Duration::from_millis(40), force: false };
        watch_projects(
            &session,
            &projects,
            None,
            None,
            &CliOverrides::default(),
            opts,
            &stop_worker,
            |results, _diagnostics| {
                let summary: Vec<(String, bool, String)> =
                    results.iter().map(|r| (r.name.clone(), r.changed, r.content.clone())).collect();
                cycle_tx.send(summary).expect("send watch cycle");
            },
        )
    });

    // Wait for initial generation pass (watcher is already registered before initial on_cycle fires).
    let initial = cycle_rx.recv_timeout(Duration::from_secs(5)).expect("initial watch cycle");
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].0, "index");
    assert!(initial[0].1);
    assert_eq!(
        fs::read_to_string(root.join("src/index.ts")).unwrap(),
        concat!("// Generated by firkin. Do not edit.\n", "export { alpha } from \"./alpha\";\n")
    );

    // Give the OS watcher backend a short settle window, then add a new source file.
    thread::sleep(Duration::from_millis(100));
    write_file(&root.join("src/beta.ts"), "export const beta = 2;\n");

    let updated = cycle_rx.recv_timeout(Duration::from_secs(5)).expect("regenerated watch cycle");
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].0, "index");
    assert!(updated[0].1);
    assert_eq!(
        fs::read_to_string(root.join("src/index.ts")).unwrap(),
        concat!(
            "// Generated by firkin. Do not edit.\n",
            "export { alpha } from \"./alpha\";\n",
            "export { beta } from \"./beta\";\n"
        )
    );

    // Modify an existing source file and confirm the barrel reflects the added export.
    write_file(&root.join("src/alpha.ts"), "export const alpha = 1;\nexport const alphaTwo = 2;\n");

    let modified = cycle_rx.recv_timeout(Duration::from_secs(5)).expect("modified watch cycle");
    assert_eq!(modified.len(), 1);
    assert!(modified[0].1);
    assert_eq!(
        fs::read_to_string(root.join("src/index.ts")).unwrap(),
        concat!(
            "// Generated by firkin. Do not edit.\n",
            "export { alpha, alphaTwo } from \"./alpha\";\n",
            "export { beta } from \"./beta\";\n"
        )
    );

    // Confirm writing the barrel itself does not trigger an extra feedback cycle.
    assert!(cycle_rx.recv_timeout(Duration::from_millis(200)).is_err());

    // Editing tsconfig.json clears cached tsconfig/parse state and triggers a rebuild.
    write_file(&root.join("tsconfig.json"), r#"{ "compilerOptions": { "stripInternal": true } }"#);
    write_file(&root.join("src/alpha.ts"), "export const alpha = 1;\n/** @internal */\nexport const alphaTwo = 2;\n");
    let rebuilt = cycle_rx.recv_timeout(Duration::from_secs(5)).expect("tsconfig rebuild cycle");
    assert_eq!(rebuilt.len(), 1);
    assert!(rebuilt[0].1);

    stop.store(true, Ordering::Relaxed);
    let result = handle.join().expect("watch thread join");
    assert!(result.is_ok(), "watch_projects returned error: {result:?}");
}

#[test]
fn watch_projects_handles_multi_project_workspace_and_empty_projects() {
    let session = Session::new();
    let stop = AtomicBool::new(true);
    let mut called = 0usize;
    watch_projects(&session, &[], None, None, &CliOverrides::default(), WatchOptions::default(), &stop, |_, _| {
        called += 1;
    })
    .unwrap();
    assert_eq!(called, 1);

    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let p1 = root.join("packages/a");
    let p2 = root.join("packages/b");
    write_file(&p1.join("tsconfig.json"), "{}");
    write_file(&p1.join("src/one.ts"), "export const One = 1;\n");
    write_file(&p2.join("tsconfig.json"), "{}");
    write_file(&p2.join("src/two.ts"), "export const Two = 2;\n");

    let mut total_entries = 0usize;
    watch_projects(
        &session,
        &[p1.clone(), p2.clone()],
        None,
        None,
        &CliOverrides::default(),
        WatchOptions { debounce: Duration::from_millis(10), force: false },
        &stop,
        |entries, _| {
            total_entries += entries.len();
        },
    )
    .unwrap();
    assert_eq!(total_entries, 2);
    assert!(p1.join("src/index.ts").exists());
    assert!(p2.join("src/index.ts").exists());
}

#[test]
fn watch_projects_reloads_workspace_root_defaults_on_edit() {
    let (_dir, ws_root) = tempdir_utf8();
    write_file(&ws_root.join("pnpm-workspace.yaml"), "packages:\n  - 'packages/*'\n");
    write_file(&ws_root.join("firkin.toml"), "[defaults]\nheader = true\n");
    let pkg = ws_root.join("packages/alpha");
    write_file(&pkg.join("tsconfig.json"), "{}");
    write_file(&pkg.join("src/a.ts"), "export const Alpha = 1;\n");

    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop);
    let ws_worker = ws_root.clone();
    let pkg_worker = pkg.clone();
    let (cycle_tx, cycle_rx) = mpsc::channel::<Vec<String>>();

    let handle = thread::spawn(move || {
        let session = Session::new();
        let projects = vec![pkg_worker];
        let opts = WatchOptions { debounce: Duration::from_millis(40), force: false };
        watch_projects(
            &session,
            &projects,
            Some(&ws_worker),
            None,
            &CliOverrides::default(),
            opts,
            &stop_worker,
            |results, _diagnostics| {
                let contents: Vec<String> = results.iter().map(|r| r.content.clone()).collect();
                cycle_tx.send(contents).expect("send watch cycle");
            },
        )
    });

    let initial = cycle_rx.recv_timeout(Duration::from_secs(5)).expect("initial workspace watch cycle");
    assert_eq!(initial, vec!["// Generated by firkin. Do not edit.\nexport { Alpha } from \"./a\";\n"]);

    thread::sleep(Duration::from_millis(100));
    write_file(&ws_root.join("firkin.toml"), "[defaults]\nheader = false\n");

    let updated = cycle_rx.recv_timeout(Duration::from_secs(5)).expect("reloaded workspace defaults cycle");
    assert_eq!(updated, vec!["export { Alpha } from \"./a\";\n"]);
    assert_eq!(fs::read_to_string(pkg.join("src/index.ts")).unwrap(), "export { Alpha } from \"./a\";\n");

    stop.store(true, Ordering::Relaxed);
    let result = handle.join().expect("watch thread join");
    assert!(result.is_ok(), "watch_projects returned error: {result:?}");
}

#[test]
fn watch_projects_isolates_broken_workspace_project_and_recreates_removed_barrel() {
    let (_dir, root) = tempdir_utf8();
    let healthy = root.join("packages/healthy");
    let broken = root.join("packages/broken");
    write_file(&healthy.join("tsconfig.json"), "{}");
    write_file(&healthy.join("src/ok.ts"), "export const OkVal = 1;\n");
    write_file(&broken.join("tsconfig.json"), "{ invalid json");
    write_file(&broken.join("src/bad.ts"), "export const BadVal = 1;\n");

    let stop = Arc::new(AtomicBool::new(true));
    let session = Session::new();
    let mut captured_entries = Vec::new();
    let mut captured_diags = Vec::new();
    watch_projects(
        &session,
        &[healthy.clone(), broken.clone()],
        None,
        None,
        &CliOverrides::default(),
        WatchOptions { debounce: Duration::from_millis(10), force: false },
        &stop,
        |entries, diags| {
            captured_entries.extend(entries.iter().map(|e| e.file.clone()));
            captured_diags.extend(diags.iter().cloned());
        },
    )
    .unwrap();
    assert_eq!(captured_entries, vec![healthy.join("src/index.ts")]);
    assert!(healthy.join("src/index.ts").is_file());
    assert!(captured_diags.iter().any(|d| d.level == DiagnosticLevel::Error && d.code == "workspace.project-error"));

    // Deleting a barrel during live watch triggers regeneration.
    let stop_live = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop_live);
    let healthy_worker = healthy.clone();
    let broken_worker = broken.clone();
    let (tx, rx) = mpsc::channel::<Vec<Utf8PathBuf>>();
    let handle = thread::spawn(move || {
        let live_session = Session::new();
        watch_projects(
            &live_session,
            &[healthy_worker, broken_worker],
            None,
            None,
            &CliOverrides::default(),
            WatchOptions { debounce: Duration::from_millis(30), force: false },
            &stop_worker,
            |entries, _| {
                tx.send(entries.iter().map(|e| e.file.clone()).collect()).expect("send cycle");
            },
        )
    });

    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).expect("initial cycle"), vec![healthy.join("src/index.ts")]);
    thread::sleep(Duration::from_millis(100));

    // Fixing broken package's tsconfig.json recovers it while healthy project is also planned.
    write_file(&broken.join("tsconfig.json"), "{}");
    let recovered = rx.recv_timeout(Duration::from_secs(5)).expect("recovered broken package cycle");
    assert!(recovered.contains(&broken.join("src/index.ts")), "expected broken barrel to recover: {recovered:?}");
    assert!(broken.join("src/index.ts").is_file());

    // Deleting a barrel triggers immediate recreation.
    fs::remove_file(healthy.join("src/index.ts")).unwrap();
    let recreated = rx.recv_timeout(Duration::from_secs(5)).expect("removed barrel cycle");
    assert!(recreated.contains(&healthy.join("src/index.ts")));
    assert!(healthy.join("src/index.ts").is_file());

    // Renaming a subdirectory inside a watched territory updates barrel specifiers immediately.
    write_file(&healthy.join("src/components/Btn.ts"), "export const Btn = 1;\n");
    let _added = rx.recv_timeout(Duration::from_secs(5)).expect("added component cycle");
    assert!(fs::read_to_string(healthy.join("src/index.ts")).unwrap().contains("./components/Btn"));
    fs::rename(healthy.join("src/components"), healthy.join("src/ui")).unwrap();
    let _renamed = rx.recv_timeout(Duration::from_secs(5)).expect("renamed dir cycle");
    assert!(fs::read_to_string(healthy.join("src/index.ts")).unwrap().contains("./ui/Btn"));

    stop_live.store(true, Ordering::Relaxed);
    handle.join().expect("join watch").unwrap();
}
