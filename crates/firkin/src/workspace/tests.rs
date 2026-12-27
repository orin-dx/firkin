use std::collections::BTreeMap;

use tempfile::TempDir;

use super::*;
use crate::types::{CyclePolicy, EntryPlan, ProjectSettings, Provenanced, ResolvedExtension, TypeFormat, ValueSource};

fn temp_utf8_dir() -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let path = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    (dir, path)
}

fn create_base_project(dir: &Utf8Path, pkg_json: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("package.json"), pkg_json).unwrap();
    fs::write(dir.join("tsconfig.json"), "{}\n").unwrap();
}

fn dummy_project_plan(project_root: &Utf8Path, output_paths: &[Utf8PathBuf]) -> ProjectPlan {
    let entries = output_paths
        .iter()
        .enumerate()
        .map(|(idx, output_path)| EntryPlan {
            name: format!("entry-{idx}"),
            output_path: output_path.clone(),
            content: String::new(),
            export_count: 0,
            matched_files: Vec::new(),
            excluded_counts: BTreeMap::new(),
            file_decisions: Vec::new(),
            diagnostics: Vec::new(),
        })
        .collect();

    ProjectPlan {
        project_root: project_root.to_owned(),
        settings: ProjectSettings {
            project_root: project_root.to_owned(),
            tsconfig_path: None,
            tsconfig_extends: Vec::new(),
            type_format: Provenanced::new(TypeFormat::Declaration, ValueSource::Default),
            strip_internal: Provenanced::new(false, ValueSource::Default),
            specifier_extension: Provenanced::new(ResolvedExtension::None, ValueSource::Default),
            cycles: Provenanced::new(CyclePolicy::Warn, ValueSource::Default),
            header: Provenanced::new(true, ValueSource::Default),
            exclude: Provenanced::new(Vec::new(), ValueSource::Default),
            entries: Provenanced::new(Vec::new(), ValueSource::Default),
        },
        entries,
        diagnostics: Vec::new(),
    }
}

#[test]
fn workspace_kind_display() {
    assert_eq!(WorkspaceKind::Moon.to_string(), "moon");
    assert_eq!(WorkspaceKind::Pnpm.to_string(), "pnpm");
    assert_eq!(WorkspaceKind::PackageJson.to_string(), "package.json");
}

#[test]
fn find_workspace_root_detects_moon_pnpm_and_package_json_with_priority() {
    // Moon workspace found by walking upward.
    let (_moon_tmp, moon_root) = temp_utf8_dir();
    fs::create_dir_all(moon_root.join(".moon")).unwrap();
    fs::write(moon_root.join(".moon/workspace.yml"), "projects: ['packages/*']\n").unwrap();
    fs::write(moon_root.join("pnpm-workspace.yaml"), "packages:\n  - packages/*\n").unwrap();
    fs::write(moon_root.join("package.json"), r#"{ "workspaces": ["packages/*"] }"#).unwrap();
    let moon_nested = moon_root.join("packages/ui/src");
    fs::create_dir_all(&moon_nested).unwrap();

    let found_moon = find_workspace_root(&moon_nested).unwrap();
    assert_eq!(found_moon.root, moon_root);
    assert_eq!(found_moon.kind, WorkspaceKind::Moon);
    assert_eq!(found_moon.marker_path, moon_root.join(".moon/workspace.yml"));

    // Pnpm workspace takes priority over package.json workspaces.
    let (_pnpm_tmp, pnpm_root) = temp_utf8_dir();
    fs::write(pnpm_root.join("pnpm-workspace.yaml"), "packages:\n  - packages/*\n").unwrap();
    fs::write(pnpm_root.join("package.json"), r#"{ "workspaces": ["packages/*"] }"#).unwrap();
    let pnpm_nested = pnpm_root.join("packages/core");
    fs::create_dir_all(&pnpm_nested).unwrap();

    let found_pnpm = find_workspace_root(&pnpm_nested).unwrap();
    assert_eq!(found_pnpm.root, pnpm_root);
    assert_eq!(found_pnpm.kind, WorkspaceKind::Pnpm);
    assert_eq!(found_pnpm.marker_path, pnpm_root.join("pnpm-workspace.yaml"));

    // Package.json workspaces fallback.
    let (_pkg_tmp, pkg_root) = temp_utf8_dir();
    fs::write(pkg_root.join("package.json"), r#"{ "workspaces": ["packages/*"] }"#).unwrap();
    let pkg_nested = pkg_root.join("packages/utils");
    fs::create_dir_all(&pkg_nested).unwrap();

    let found_pkg = find_workspace_root(&pkg_nested).unwrap();
    assert_eq!(found_pkg.root, pkg_root);
    assert_eq!(found_pkg.kind, WorkspaceKind::PackageJson);
    assert_eq!(found_pkg.marker_path, pkg_root.join("package.json"));

    // Package.json without workspaces does not match.
    let (_solo_tmp, solo_root) = temp_utf8_dir();
    fs::write(solo_root.join("package.json"), r#"{ "name": "solo", "description": "mentions workspaces in text" }"#)
        .unwrap();
    assert_eq!(find_workspace_root(&solo_root), None);
}

#[test]
fn discover_projects_handles_enabled_false_library_heuristics_and_deny_dirs() {
    let (_tmp, root) = temp_utf8_dir();

    // Workspace root with package.json, tsconfig.json, and defaults-only firkin.toml (not a project).
    create_base_project(&root, r#"{ "name": "mono", "workspaces": ["packages/*"] }"#);
    fs::write(root.join("firkin.toml"), "[defaults]\ncycles = \"error\"\n").unwrap();

    // 1. Explicit firkin.toml project.
    let p_cfg = root.join("packages/zeta-config");
    create_base_project(&p_cfg, r#"{ "name": "zeta" }"#);
    fs::write(p_cfg.join("firkin.toml"), "header = true\n").unwrap();

    // 2. Disabled project (enabled = false).
    let p_disabled = root.join("packages/disabled");
    create_base_project(&p_disabled, r#"{ "name": "disabled" }"#);
    fs::write(p_disabled.join("firkin.toml"), "enabled = false\n").unwrap();

    // 3. Library detected via exports + src/.
    let p_exports = root.join("packages/alpha-exports");
    create_base_project(&p_exports, r#"{ "name": "alpha", "exports": "./dist/index.js" }"#);
    fs::create_dir_all(p_exports.join("src")).unwrap();

    // 4. Library detected via src/index.ts.
    let p_index = root.join("packages/beta-index");
    create_base_project(&p_index, r#"{ "name": "beta" }"#);
    fs::create_dir_all(p_index.join("src")).unwrap();
    fs::write(p_index.join("src/index.ts"), "").unwrap();

    // 5. Non-library app (no firkin.toml, no exports/main/module, no src/index.ts).
    let p_app = root.join("packages/gamma-app");
    create_base_project(&p_app, r#"{ "name": "gamma-app", "private": true }"#);
    fs::create_dir_all(p_app.join("src")).unwrap();
    fs::write(p_app.join("src/app.tsx"), "").unwrap();

    // 6. Denied directories must be skipped.
    let p_node_modules = root.join("node_modules/some-dep");
    create_base_project(&p_node_modules, r#"{ "name": "some-dep" }"#);
    fs::write(p_node_modules.join("firkin.toml"), "header = true\n").unwrap();

    let p_dist = root.join("dist/built-pkg");
    create_base_project(&p_dist, r#"{ "name": "built-pkg" }"#);
    fs::write(p_dist.join("firkin.toml"), "header = true\n").unwrap();

    // Without workspace defaults: non-library app is skipped.
    let discovered = discover_projects(&root, false).unwrap();
    assert_eq!(discovered.projects, vec![p_exports.clone(), p_index.clone(), p_cfg.clone()]);
    assert_eq!(discovered.skipped_disabled, 1);
    assert_eq!(discovered.skipped_non_library, 1);

    // With workspace defaults: non-library app is included, disabled stays skipped.
    let with_defaults = discover_projects(&root, true).unwrap();
    assert_eq!(with_defaults.projects, vec![p_exports, p_index, p_app, p_cfg]);
    assert_eq!(with_defaults.skipped_disabled, 1);
    assert_eq!(with_defaults.skipped_non_library, 0);
}

#[test]
fn should_auto_workspace_triggers_only_at_workspace_root_without_src_or_entries() {
    let (_tmp, root) = temp_utf8_dir();
    fs::write(root.join("pnpm-workspace.yaml"), "packages:\n  - packages/*\n").unwrap();

    // Triggers at workspace root with no src/ and no [entries].
    let ws = should_auto_workspace(&root).unwrap();
    assert_eq!(ws.root, root);
    assert_eq!(ws.kind, WorkspaceKind::Pnpm);

    // Still triggers when firkin.toml only contains [defaults].
    fs::write(root.join("firkin.toml"), "[defaults]\ncycles = \"error\"\n").unwrap();
    assert!(should_auto_workspace(&root).is_some());

    // Subdirectory inside workspace is not itself a workspace root.
    let sub = root.join("packages/ui");
    fs::create_dir_all(&sub).unwrap();
    assert_eq!(should_auto_workspace(&sub), None);

    // Adding [entries] disables auto-workspace.
    fs::write(root.join("firkin.toml"), "[entries]\nindex = \"src/index.ts\"\n").unwrap();
    assert_eq!(should_auto_workspace(&root), None);

    // Removing [entries] and adding src/ also disables auto-workspace.
    fs::remove_file(root.join("firkin.toml")).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    assert_eq!(should_auto_workspace(&root), None);
}

#[test]
fn check_output_collisions_detects_conflicts_across_projects() {
    let proj_a = Utf8PathBuf::from("/repo/packages/a");
    let proj_b = Utf8PathBuf::from("/repo/packages/b");

    // Disjoint outputs succeed.
    let plan_a = dummy_project_plan(&proj_a, &[proj_a.join("src/index.ts")]);
    let plan_b = dummy_project_plan(&proj_b, &[proj_b.join("src/index.ts")]);
    assert!(check_output_collisions(&[plan_a, plan_b]).is_ok());

    // Shared output path across two projects fails with OutputCollision.
    let shared_a = Utf8PathBuf::from("/repo/packages/shared/index.ts");
    let shared_b = Utf8PathBuf::from("/repo/packages/b/../shared/index.ts");
    let colliding_a = dummy_project_plan(&proj_a, &[shared_a]);
    let colliding_b = dummy_project_plan(&proj_b, std::slice::from_ref(&shared_b));

    let err = check_output_collisions(&[colliding_a, colliding_b]).unwrap_err();
    match err {
        FirkinError::OutputCollision { output, first_project, second_project } => {
            assert_eq!(output, shared_b);
            assert_eq!(first_project, proj_a);
            assert_eq!(second_project, proj_b);
        }
        other => panic!("expected OutputCollision, got {other:?}"),
    }
}
