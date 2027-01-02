use std::collections::BTreeMap;

use tempfile::TempDir;

use super::*;
use crate::types::{
    CyclePolicy, EntryPlan, FollowPolicy, ProjectSettings, Provenanced, ResolvedExtension, TypeFormat, ValueSource,
};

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
            export_names: Vec::new(),
            inputs: Vec::new(),
            matched_files: Vec::new(),
            excluded_counts: BTreeMap::new(),
            file_decisions: Vec::new(),
            diagnostics: Vec::new(),
            omitted_exports: BTreeMap::new(),
        })
        .collect();

    ProjectPlan {
        project_root: project_root.to_owned(),
        settings: ProjectSettings {
            project_root: project_root.to_owned(),
            tsconfig_path: Provenanced::new(None, ValueSource::Default),
            enabled: Provenanced::new(true, ValueSource::Default),
            tsconfig_extends: Vec::new(),
            type_format: Provenanced::new(TypeFormat::Declaration, ValueSource::Default),
            strip_internal: Provenanced::new(false, ValueSource::Default),
            specifier_extension: Provenanced::new(ResolvedExtension::None, ValueSource::Default),
            cycles: Provenanced::new(CyclePolicy::Warn, ValueSource::Default),
            follow: Provenanced::new(FollowPolicy::Never, ValueSource::Default),
            header: Provenanced::new(true, ValueSource::Default),
            exclude: Provenanced::new(Vec::new(), ValueSource::Default),
            entries: Provenanced::new(Vec::new(), ValueSource::Default),
            omit: Provenanced::new(Vec::new(), ValueSource::Default),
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

    // Invalid or empty workspaces shapes (`false`, `[]`, `{}`, `{ "packages": [] }`) are rejected.
    for invalid in [
        r#"{ "workspaces": false }"#,
        r#"{ "workspaces": [] }"#,
        r#"{ "workspaces": {} }"#,
        r#"{ "workspaces": { "packages": [] } }"#,
    ] {
        fs::write(solo_root.join("package.json"), invalid).unwrap();
        assert_eq!(find_workspace_root(&solo_root), None, "should reject {invalid}");
    }

    // Yarn object `{ "packages": ["packages/*"] }` is accepted.
    fs::write(solo_root.join("package.json"), r#"{ "workspaces": { "packages": ["packages/*"] } }"#).unwrap();
    let yarn_ws = find_workspace_root(&solo_root).unwrap();
    assert_eq!(yarn_ws.kind, WorkspaceKind::PackageJson);
}

#[test]
fn discover_projects_respects_manifest_member_globs_exclusions_and_custom_tsconfig() {
    let (_tmp, root) = temp_utf8_dir();
    fs::write(
        root.join("pnpm-workspace.yaml"),
        "# workspace packages\npackages:\n  - 'packages/*'\n  - '!packages/ignored'\n",
    )
    .unwrap();

    // Included member with custom tsconfig filename (no literal `tsconfig.json`), enabled via `firkin.toml`.
    let custom_ts = root.join("packages/custom-ts");
    fs::create_dir_all(custom_ts.join("src")).unwrap();
    fs::write(custom_ts.join("package.json"), r#"{ "name": "custom-ts" }"#).unwrap();
    fs::write(custom_ts.join("tsconfig.build.json"), "{}\n").unwrap();
    fs::write(custom_ts.join("firkin.toml"), "tsconfig = \"tsconfig.build.json\"\n").unwrap();

    // Excluded by `!packages/ignored` in pnpm-workspace.yaml.
    let ignored = root.join("packages/ignored");
    create_base_project(&ignored, r#"{ "name": "ignored", "main": "dist/index.js" }"#);
    fs::create_dir_all(ignored.join("src")).unwrap();

    // Outside member globs (`examples/demo` is not in `packages/*`).
    let example = root.join("examples/demo");
    create_base_project(&example, r#"{ "name": "demo", "main": "dist/index.js" }"#);
    fs::create_dir_all(example.join("src")).unwrap();

    let discovered = discover_projects(&root, false).unwrap();
    assert_eq!(discovered.projects, vec![custom_ts]);
    assert_eq!(discovered.skipped_disabled, 0);
    assert_eq!(discovered.skipped_non_library, 0);
    assert_eq!(discovered.diagnostics, Vec::new());

    // Invalid glob pattern in pnpm-workspace.yaml surfaces a diagnostic instead of failing silently.
    fs::write(root.join("pnpm-workspace.yaml"), "packages:\n  - 'packages/*'\n  - '[unclosed'\n").unwrap();
    let with_bad_glob = discover_projects(&root, false).unwrap();
    assert_eq!(with_bad_glob.diagnostics.len(), 1);
    assert_eq!(with_bad_glob.diagnostics[0].code, "workspace.invalid-glob");
}

#[test]
fn discover_projects_parses_inline_pnpm_yaml_and_moon_map_and_complex_fallback() {
    // 1. Inline array + comments + trailing unrelated section in pnpm-workspace.yaml.
    let (_tmp, pnpm_root) = temp_utf8_dir();
    fs::write(
        pnpm_root.join("pnpm-workspace.yaml"),
        "packages: ['libs/*', \"!libs/excluded\"] # inline comment\ncatalog:\n  react: ^19.0.0\n",
    )
    .unwrap();
    let kept = pnpm_root.join("libs/core");
    create_base_project(&kept, r#"{ "name": "core", "types": "./dist/index.d.ts" }"#);
    fs::create_dir_all(kept.join("src")).unwrap();
    let excluded = pnpm_root.join("libs/excluded");
    create_base_project(&excluded, r#"{ "name": "excluded", "main": "./dist/index.js" }"#);
    fs::create_dir_all(excluded.join("src")).unwrap();
    let outside = pnpm_root.join("apps/web");
    create_base_project(&outside, r#"{ "name": "web", "main": "./dist/index.js" }"#);
    fs::create_dir_all(outside.join("src")).unwrap();

    let pnpm_disc = discover_projects(&pnpm_root, false).unwrap();
    assert_eq!(pnpm_disc.projects, vec![kept]);

    // 2. `.moon/workspace.yml` key-to-path project map constrains discovery to declared paths.
    let (_tmp2, moon_root) = temp_utf8_dir();
    fs::create_dir_all(moon_root.join(".moon")).unwrap();
    fs::write(
        moon_root.join(".moon/workspace.yml"),
        "# moon workspace\nprojects:\n  ui: 'packages/ui' # UI library\n  sdk: \"packages/sdk\"\n",
    )
    .unwrap();
    let ui = moon_root.join("packages/ui");
    create_base_project(&ui, r#"{ "name": "ui", "main": "dist/index.js" }"#);
    fs::create_dir_all(ui.join("src")).unwrap();
    let extra = moon_root.join("packages/unlisted");
    create_base_project(&extra, r#"{ "name": "unlisted", "main": "dist/index.js" }"#);
    fs::create_dir_all(extra.join("src")).unwrap();

    let moon_map_disc = discover_projects(&moon_root, false).unwrap();
    assert_eq!(moon_map_disc.projects, vec![ui.clone()]);

    // 3. `.moon/workspace.yml` structured `globs:` / `sources:` falls back safely to full walk without dropping `sources:`.
    let web = moon_root.join("apps/web");
    create_base_project(&web, r#"{ "name": "web", "main": "dist/index.js" }"#);
    fs::create_dir_all(web.join("src")).unwrap();
    fs::write(
        moon_root.join(".moon/workspace.yml"),
        "projects:\n  globs:\n    - 'packages/*'\n  sources:\n    web: 'apps/web'\n",
    )
    .unwrap();
    let moon_fallback_disc = discover_projects(&moon_root, false).unwrap();
    assert_eq!(moon_fallback_disc.projects, vec![web, ui, extra]);

    // 4. Zero-indent YAML sequence in `pnpm-workspace.yaml` still applies `!` negation globs.
    let (_tmp3, zero_indent_root) = temp_utf8_dir();
    fs::write(zero_indent_root.join("pnpm-workspace.yaml"), "packages:\n- 'packages/*'\n- '!packages/excluded'\n")
        .unwrap();
    let pkg_ok = zero_indent_root.join("packages/ok");
    create_base_project(&pkg_ok, r#"{ "name": "ok", "main": "dist/index.js" }"#);
    fs::create_dir_all(pkg_ok.join("src")).unwrap();
    let pkg_ex = zero_indent_root.join("packages/excluded");
    create_base_project(&pkg_ex, r#"{ "name": "excluded", "main": "dist/index.js" }"#);
    fs::create_dir_all(pkg_ex.join("src")).unwrap();
    let zero_indent_disc = discover_projects(&zero_indent_root, false).unwrap();
    assert_eq!(zero_indent_disc.projects, vec![pkg_ok]);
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
        FirkinError::OutputCollision { output, first_project, first_entry, second_project, second_entry } => {
            assert_eq!(output, shared_b);
            assert_eq!(first_project, proj_a);
            assert_eq!(first_entry, "entry-0");
            assert_eq!(second_project, proj_b);
            assert_eq!(second_entry, "entry-0");
        }
        other => panic!("expected OutputCollision, got {other:?}"),
    }
}

#[test]
fn check_output_collisions_detects_case_only_conflicts_within_one_project() {
    let proj = Utf8PathBuf::from("/nonexistent/repo/packages/a");
    let lower = proj.join("src/a/index.ts");
    let upper = proj.join("src/A/index.ts");
    let plan = dummy_project_plan(&proj, &[lower, upper.clone()]);

    let err = check_output_collisions(std::slice::from_ref(&plan)).unwrap_err();
    match err {
        FirkinError::OutputCollision { output, first_project, first_entry, second_project, second_entry } => {
            assert_eq!(output, upper);
            assert_eq!(first_project, proj);
            assert_eq!(first_entry, "entry-0");
            assert_eq!(second_project, proj);
            assert_eq!(second_entry, "entry-1");
        }
        other => panic!("expected OutputCollision, got {other:?}"),
    }

    let case_named = dummy_project_plan(&proj, &[proj.join("src/index.ts"), proj.join("src/INDEX.ts")]);
    assert_eq!(check_output_collisions(&[case_named]).unwrap_err().code(), "firkin::workspace::output_collision");

    let distinct = dummy_project_plan(&proj, &[proj.join("src/index.ts"), proj.join("src/server.ts")]);
    assert!(check_output_collisions(&[distinct]).is_ok());
}

#[cfg(unix)]
#[test]
fn check_output_collisions_resolves_symlinked_parents_across_projects() {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    fs::create_dir_all(root.join("a/src")).unwrap();
    fs::create_dir_all(root.join("b")).unwrap();
    std::os::unix::fs::symlink(root.join("a/src"), root.join("b/src")).unwrap();

    let plan_a = dummy_project_plan(&root.join("a"), &[root.join("a/src/index.ts")]);
    let plan_b = dummy_project_plan(&root.join("b"), &[root.join("b/src/index.ts")]);
    let err = check_output_collisions(&[plan_a, plan_b]).unwrap_err();
    match err {
        FirkinError::OutputCollision { output, first_project, second_project, .. } => {
            assert_eq!(output, root.join("b/src/index.ts"));
            assert_eq!(first_project, root.join("a"));
            assert_eq!(second_project, root.join("b"));
        }
        other => panic!("expected OutputCollision, got {other:?}"),
    }
}
