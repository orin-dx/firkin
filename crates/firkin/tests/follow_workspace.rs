//! `follow = "workspace"`: a bare `export *` of another workspace package is followed to its source, the package's
//! files become the barrel's inputs, and a `--workspace` run reads that package's barrel from its plan.

#![allow(clippy::unwrap_used)]

mod common;

use camino::{Utf8Path, Utf8PathBuf};
use firkin::config::CliOverrides;
use firkin::session::{ExecutionTarget, Session, TargetRequest, resolve_execution_target};
use firkin::types::{Diagnostic, ProjectPlan};

fn write(root: &Utf8Path, rel: &str, content: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn read(root: &Utf8Path, rel: &str) -> String {
    std::fs::read_to_string(root.join(rel)).unwrap()
}

fn plan_workspace(session: &Session, root: &Utf8Path) -> Vec<ProjectPlan> {
    let request = TargetRequest {
        cwd: root,
        workspace: true,
        explicit_root: None,
        explicit_config: None,
        has_explicit_entries: false,
    };
    let target = resolve_execution_target(&request).unwrap();
    let projects = match &target {
        ExecutionTarget::Workspace { projects, .. } => projects.clone(),
        ExecutionTarget::Single { .. } => Vec::new(),
    };
    assert!(!projects.is_empty(), "expected a workspace target at {root}");
    session.plan_workspace(&projects, target.workspace_defaults_ref(), &CliOverrides::default()).unwrap()
}

/// The single entry of the project at `rel` under `root`.
fn entry<'p>(plans: &'p [ProjectPlan], root: &Utf8Path, rel: &str) -> &'p firkin::types::EntryPlan {
    let plan = plans.iter().find(|plan| plan.project_root == root.join(rel)).unwrap();
    assert_eq!(plan.entries.len(), 1);
    &plan.entries[0]
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<&str> {
    diagnostics.iter().map(|diag| diag.code.as_str()).filter(|code| !code.starts_with("derived.")).collect()
}

#[test]
fn workspace_follow_lists_the_other_packages_names_from_its_plan() {
    let (_dir, root) = common::copy_fixture("follow-workspace");
    let plans = plan_workspace(&Session::new(), &root);

    let core = entry(&plans, &root, "packages/core");
    assert_eq!(core.content, read(&root, "expected/core.ts"));
    assert_eq!(core.export_names, vec!["EntityId", "Role", "Timestamped", "createClient"]);
    assert_eq!(codes(&core.diagnostics), Vec::<&str>::new());
    // The stale barrel on disk lists only `EntityId`: the names come from the `types` package's plan.
    assert_eq!(entry(&plans, &root, "packages/types").content, read(&root, "expected/types.ts"));

    for input in ["packages/types/src/index.ts", "packages/types/src/ids.ts", "packages/types/src/roles.ts"] {
        assert!(core.inputs.contains(&root.join(input)), "core inputs lack {input}: {:?}", core.inputs);
    }
    // The `types` barrel's scan directory comes with its plan, so a new file there makes `core` stale too.
    assert!(core.inputs.contains(&root.join("packages/types/src")), "core inputs: {:?}", core.inputs);
}

#[test]
fn one_workspace_generate_leaves_every_barrel_in_sync() {
    let (_dir, root) = common::copy_fixture("follow-workspace");
    let session = Session::new();
    for plan in plan_workspace(&session, &root) {
        session.generate_project(&plan, false).unwrap();
    }
    let fresh = Session::new();
    let in_sync: Vec<bool> = plan_workspace(&fresh, &root)
        .iter()
        .flat_map(|plan| fresh.verify_project(plan).unwrap())
        .map(|result| result.in_sync)
        .collect();
    assert_eq!(in_sync, vec![true, true]);
    assert_eq!(read(&root, "packages/core/src/index.ts"), read(&root, "expected/core.ts"));
}

#[test]
fn never_is_the_default_and_leaves_the_names_out_with_a_hint() {
    let (_dir, root) = common::copy_fixture("follow-workspace");
    std::fs::remove_file(root.join("packages/core/firkin.toml")).unwrap();
    let plans = plan_workspace(&Session::new(), &root);

    let core = entry(&plans, &root, "packages/core");
    assert_eq!(core.content, "export { createClient } from \"./client\";\n");
    let unresolved: Vec<&Diagnostic> = core.diagnostics.iter().filter(|diag| diag.code == "star.unresolved").collect();
    assert_eq!(unresolved.len(), 1);
    assert_eq!(
        unresolved[0].message,
        "`export *` from workspace package `@acme/types` is not followed; set `follow = \"workspace\"` or replace it \
         with explicit named re-exports"
    );
    assert_eq!(unresolved[0].file.as_deref(), Some(root.join("packages/core/src/types.ts").as_path()));
    assert_eq!(unresolved[0].fields.get("specifier").map(String::as_str), Some("@acme/types"));
    assert_eq!(
        unresolved[0].fields.get("resolved").map(String::as_str),
        Some(root.join("packages/types/src/index.ts").as_str())
    );
    assert!(!core.inputs.contains(&root.join("packages/types/src/ids.ts")));
}

/// A single-project run has no plan for the other package, so it reads that package's barrel from disk.
#[test]
fn a_single_project_run_reads_the_other_barrel_from_disk() {
    let (_dir, root) = common::copy_fixture("follow-workspace");
    let plan = Session::new().plan_project(&root.join("packages/core"), None, None, &CliOverrides::default()).unwrap();
    assert_eq!(
        plan.entries[0].content,
        "// Generated by firkin. Do not edit.\nexport { createClient } from \"./client\";\nexport type { EntityId } from \
         \"./types\";\n"
    );
}

#[test]
fn editing_the_other_package_makes_the_barrel_stale() {
    let (_dir, root) = common::copy_fixture("follow-workspace");
    let session = Session::new();
    for plan in plan_workspace(&session, &root) {
        session.generate_project(&plan, false).unwrap();
    }
    write(
        &root,
        "packages/types/src/roles.ts",
        "export enum Role {\n  Admin = \"admin\",\n}\nexport const Guest = 1;\n",
    );

    let plans = plan_workspace(&session, &root);
    let verified = session.verify_project(plans.iter().find(|p| p.project_root.ends_with("core")).unwrap()).unwrap();
    assert!(!verified[0].in_sync);
    assert_eq!(verified[0].missing_exports, vec!["Guest"]);
    assert_eq!(
        entry(&plans, &root, "packages/core").content,
        "export { createClient } from \"./client\";\nexport { Guest, Role } from \"./types\";\nexport type { EntityId, \
         Timestamped } from \"./types\";\n"
    );
}

fn two_package_workspace(root: &Utf8Path) {
    write(root, "pnpm-workspace.yaml", "packages:\n  - \"packages/*\"\n");
    write(root, "package.json", "{ \"private\": true }\n");
    write(root, "firkin.toml", "[defaults]\nheader = false\nfollow = \"workspace\"\n");
    for name in ["a", "b"] {
        write(root, &format!("packages/{name}/package.json"), &format!("{{ \"name\": \"@acme/{name}\" }}\n"));
    }
}

#[test]
fn an_export_star_cycle_across_packages_is_reported_with_its_chain() {
    let (_dir, root) = canonical_temp_root();
    two_package_workspace(&root);
    write(
        &root,
        "packages/a/tsconfig.json",
        "{ \"compilerOptions\": { \"paths\": { \"@acme/b\": [\"../b/src/b.ts\"] } }, \"include\": [\"src\"] }\n",
    );
    write(&root, "packages/b/tsconfig.json", "{ \"include\": [\"src\"] }\n");
    write(&root, "packages/a/src/a.ts", "export const a = 1;\nexport * from \"@acme/b\";\n");
    write(&root, "packages/b/src/b.ts", "export const b = 2;\nexport * from \"../../a/src/a\";\n");

    let plans = plan_workspace(&Session::new(), &root);
    let a = entry(&plans, &root, "packages/a");
    assert_eq!(a.content, "export { a, b } from \"./a\";\n");
    let cycles: Vec<&Diagnostic> = a.diagnostics.iter().filter(|diag| diag.code == "cycle.export-star").collect();
    assert_eq!(cycles.len(), 1, "diagnostics: {:?}", a.diagnostics);
    let b = root.join("packages/b/src/b.ts");
    assert_eq!(
        cycles[0].message,
        format!("export * cycle: {b} -> src/a.ts -> {b}; no exports are collected beyond the cycle cut point")
    );
}

#[test]
fn a_declaration_file_of_another_package_is_not_followed() {
    let (_dir, root) = canonical_temp_root();
    two_package_workspace(&root);
    write(
        &root,
        "packages/a/tsconfig.json",
        "{ \"compilerOptions\": { \"paths\": { \"@acme/b\": [\"../b/dist/index.d.ts\"] } }, \"include\": [\"src\"] }\n",
    );
    write(&root, "packages/b/tsconfig.json", "{ \"include\": [\"src\"] }\n");
    write(&root, "packages/b/src/index.ts", "export const b = 2;\n");
    write(&root, "packages/b/dist/index.d.ts", "export declare const b = 2;\n");
    write(&root, "packages/a/src/a.ts", "export * from \"@acme/b\";\n");

    let plans = plan_workspace(&Session::new(), &root);
    let a = entry(&plans, &root, "packages/a");
    assert_eq!(a.content, "");
    let unresolved: Vec<&Diagnostic> = a.diagnostics.iter().filter(|diag| diag.code == "star.unresolved").collect();
    assert_eq!(unresolved.len(), 1);
    assert_eq!(
        unresolved[0].message,
        format!(
            "`export * from \"@acme/b\"` resolves to declaration file `{}`, the package's build output; point its \
             `exports` `types` condition at source or add a tsconfig `paths` alias",
            root.join("packages/b/dist/index.d.ts")
        )
    );
}

fn canonical_temp_root() -> (tempfile::TempDir, Utf8PathBuf) {
    let dir = tempfile::TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(std::fs::canonicalize(dir.path()).unwrap()).unwrap();
    (dir, root)
}

/// A `follow = "never"` project that reads one member's barrel through a relative `export *` is replanned against the
/// members' plans, and a bare specifier naming another member's barrel still stays unfollowed.
#[test]
fn never_stays_unfollowed_when_a_relative_read_replans_the_project() {
    let (_dir, root) = canonical_temp_root();
    two_package_workspace(&root);
    write(&root, "firkin.toml", "[defaults]\nheader = false\n");
    write(&root, "packages/c/package.json", "{ \"name\": \"@acme/c\" }\n");
    write(
        &root,
        "packages/a/tsconfig.json",
        "{ \"compilerOptions\": { \"paths\": { \"@acme/c\": [\"../c/src/index.ts\"] } }, \"include\": [\"src\"] }\n",
    );
    for name in ["b", "c"] {
        write(&root, &format!("packages/{name}/tsconfig.json"), "{ \"include\": [\"src\"] }\n");
        write(
            &root,
            &format!("packages/{name}/src/{name}.ts"),
            &format!("export const {} = 1;\n", name.to_uppercase()),
        );
    }
    write(&root, "packages/a/src/rel.ts", "export * from \"../../b/src/index\";\n");
    write(&root, "packages/a/src/bare.ts", "export * from \"@acme/c\";\n");

    let session = Session::new();
    for plan in plan_workspace(&session, &root) {
        session.generate_project(&plan, false).unwrap();
    }
    let plans = plan_workspace(&session, &root);
    let a = entry(&plans, &root, "packages/a");
    assert_eq!(a.content, "export { B } from \"./rel\";\n");
    let unresolved: Vec<&str> = a
        .diagnostics
        .iter()
        .filter(|diag| diag.code == "star.unresolved")
        .filter_map(|diag| diag.fields.get("specifier").map(String::as_str))
        .collect();
    assert_eq!(unresolved, vec!["@acme/c"]);
}

/// A member reached through a `node_modules` link and its `exports` is followed once its barrel exists on disk; before
/// that, the warning says how to get there.
#[cfg(unix)]
#[test]
fn an_exports_target_missing_on_disk_is_followed_once_it_exists() {
    let (_dir, root) = canonical_temp_root();
    two_package_workspace(&root);
    write(&root, "packages/b/package.json", "{ \"name\": \"@acme/b\", \"exports\": { \".\": \"./src/index.ts\" } }\n");
    for name in ["a", "b"] {
        write(&root, &format!("packages/{name}/tsconfig.json"), "{ \"include\": [\"src\"] }\n");
    }
    write(&root, "packages/b/src/b.ts", "export const B = 1;\n");
    write(&root, "packages/a/src/a.ts", "export * from \"@acme/b\";\n");
    std::fs::create_dir_all(root.join("packages/a/node_modules/@acme")).unwrap();
    std::os::unix::fs::symlink("../../../b", root.join("packages/a/node_modules/@acme/b")).unwrap();

    let session = Session::new();
    let first = plan_workspace(&session, &root);
    let a = entry(&first, &root, "packages/a");
    assert_eq!(a.content, "");
    let messages: Vec<&str> =
        a.diagnostics.iter().filter(|diag| diag.code == "star.unresolved").map(|diag| diag.message.as_str()).collect();
    assert_eq!(
        messages,
        vec![
            "cannot resolve bare specifier `@acme/b` in `export *`; a workspace package is followed once its `exports` \
             target exists on disk or through a tsconfig `paths` alias, so generate that package first or add an alias"
        ]
    );

    for plan in first {
        session.generate_project(&plan, false).unwrap();
    }
    assert_eq!(entry(&plan_workspace(&session, &root), &root, "packages/a").content, "export { B } from \"./a\";\n");
}

/// Under `follow = "never"`, a relative `export *` into another member's barrel that is not on disk yet reads that
/// barrel from the member's plan, so the first `--workspace` run already lists its names.
#[test]
fn never_reads_a_relative_member_barrel_from_its_plan_before_it_exists() {
    let (_dir, root) = canonical_temp_root();
    two_package_workspace(&root);
    write(&root, "firkin.toml", "[defaults]\nheader = false\n");
    for name in ["a", "b"] {
        write(&root, &format!("packages/{name}/tsconfig.json"), "{ \"include\": [\"src\"] }\n");
    }
    write(&root, "packages/b/src/b.ts", "export const B = 1;\n");
    write(&root, "packages/a/src/rel.ts", "export * from \"../../b/src/index\";\n");
    assert!(!root.join("packages/b/src/index.ts").exists());

    let plans = plan_workspace(&Session::new(), &root);
    let a = entry(&plans, &root, "packages/a");
    assert_eq!(a.content, "export { B } from \"./rel\";\n");
    assert_eq!(codes(&a.diagnostics), Vec::<&str>::new());
}
