//! Plan inputs and peer barrels: a file outside a plan's inputs cannot change it, and one `generate` leaves `verify`
//! in sync, including entries whose barrels re-export each other.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};
use firkin::config::CliOverrides;
use firkin::session::Session;
use firkin::types::ProjectPlan;
use proptest::prelude::*;
use tempfile::TempDir;

fn write(root: &Utf8Path, rel: &str, content: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn canonical_temp_root() -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(std::fs::canonicalize(dir.path()).unwrap()).unwrap();
    (dir, root)
}

fn entries(pairs: &[(&str, &str)]) -> CliOverrides {
    let entries: BTreeMap<String, String> =
        pairs.iter().map(|(name, path)| ((*name).to_owned(), (*path).to_owned())).collect();
    CliOverrides { entries, header: Some(false), ..CliOverrides::default() }
}

fn plan(root: &Utf8Path, overrides: &CliOverrides) -> ProjectPlan {
    Session::new().plan_project(root, None, None, overrides).unwrap()
}

/// Generates with one session and verifies with a fresh one, returning each entry's name and whether it is in sync.
fn generate_then_verify(root: &Utf8Path, overrides: &CliOverrides) -> Vec<(String, bool)> {
    let session = Session::new();
    let planned = session.plan_project(root, None, None, overrides).unwrap();
    session.generate_project(&planned, true).unwrap();
    let fresh = Session::new();
    let replanned = fresh.plan_project(root, None, None, overrides).unwrap();
    fresh.verify_project(&replanned).unwrap().into_iter().map(|result| (result.name, result.in_sync)).collect()
}

#[test]
fn entry_inputs_list_every_path_the_plan_read() {
    let (_dir, root) = canonical_temp_root();
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "src/a.ts", "export * from \"../lib/impl\";\nexport { q } from \"./gone\";\n");
    write(&root, "src/a.test.ts", "export const t = 1;\n");
    write(&root, "src/nested/b.ts", "export const b = 1;\n");
    write(&root, "lib/impl.ts", "export const one = 1;\n");
    write(&root, "lib/unrelated.ts", "export const two = 2;\n");

    let plan = plan(&root, &entries(&[("index", "src/index.ts")]));
    let inputs: Vec<&str> =
        plan.entries[0].inputs.iter().map(|path| path.strip_prefix(&root).unwrap().as_str()).collect();
    assert_eq!(
        inputs,
        vec![
            "firkin.toml",
            "lib/impl.ts",
            "package.json",
            "src",
            "src/a.ts",
            "src/gone",
            "src/nested",
            "src/nested/b.ts",
            "tsconfig.json",
        ]
    );
}

/// A pruned directory whose contents decided the pruning is an input, so removing a nested project's marker or adding
/// a directory module's `index.tsx` is a change inside an input directory.
#[test]
fn nested_projects_and_directory_modules_are_input_directories() {
    let (_dir, root) = canonical_temp_root();
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "firkin.toml", "header = false\n\n[entry.index]\ndepth = \"directory-modules\"\n");
    write(&root, "src/a.ts", "export const a = 1;\n");
    write(&root, "src/pkg/package.json", "{}\n");
    write(&root, "src/pkg/tsconfig.json", "{}\n");
    write(&root, "src/pkg/p.ts", "export const p = 1;\n");
    write(&root, "src/button/index.ts", "export const Button = 1;\n");

    let before = plan(&root, &CliOverrides::default());
    let inputs: Vec<&str> =
        before.entries[0].inputs.iter().map(|path| path.strip_prefix(&root).unwrap().as_str()).collect();
    assert_eq!(
        inputs,
        vec![
            "firkin.toml",
            "package.json",
            "src",
            "src/a.ts",
            "src/button",
            "src/button/index.ts",
            "src/pkg",
            "tsconfig.json",
        ]
    );

    std::fs::remove_file(root.join("src/pkg/package.json")).unwrap();
    assert_eq!(plan(&root, &CliOverrides::default()).entries[0].export_names, vec!["Button", "a", "p"]);
}

/// A peer barrel named through a tsconfig `paths` alias is taken from its plan before its file exists.
#[test]
fn a_peer_barrel_named_through_a_paths_alias_converges_in_one_generate() {
    let (_dir, root) = canonical_temp_root();
    write(&root, "tsconfig.json", r#"{ "compilerOptions": { "baseUrl": ".", "paths": { "@/*": ["src/*"] } } }"#);
    write(&root, "src/a/via-b.ts", "export * from \"@/b\";\n");
    write(&root, "src/a/x.ts", "export const x = 1;\n");
    write(&root, "src/b/y.ts", "export const y = 2;\n");
    let overrides = entries(&[("a", "src/a/index.ts"), ("b", "src/b/index.ts")]);

    let planned = plan(&root, &overrides);
    assert_eq!(planned.entries[0].content, "export { y } from \"./via-b\";\nexport { x } from \"./x\";\n");
    assert_eq!(generate_then_verify(&root, &overrides), vec![("a".to_owned(), true), ("b".to_owned(), true)]);
}

/// `verify` takes the expected names from the plan, not from parsing the planned text.
#[test]
fn verify_compares_the_planned_export_names() {
    let (_dir, root) = canonical_temp_root();
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "src/a.ts", "export const A = 1;\nexport const B = 2;\n");
    write(&root, "src/index.ts", "export { A, Stale } from \"./a\";\n");

    let session = Session::new();
    let mut planned = session.plan_project(&root, None, None, &entries(&[("index", "src/index.ts")])).unwrap();
    assert_eq!(planned.entries[0].export_names, vec!["A", "B"]);
    planned.entries[0].export_names.push("OnlyInPlan".to_owned());
    let verified = session.verify_project(&planned).unwrap();
    assert_eq!(verified[0].missing_exports, vec!["B", "OnlyInPlan"]);
    assert_eq!(verified[0].extra_exports, vec!["Stale"]);
}

/// Two entries whose barrels re-export each other converge in one `generate`: each takes the other's exports from its
/// plan, not from the file on disk.
#[test]
fn peer_barrels_converge_in_one_generate() {
    let (_dir, root) = common::copy_fixture("peer-barrels-converge");
    let no_overrides = CliOverrides::default();

    let planned = plan(&root, &no_overrides);
    let contents: Vec<(&str, &str)> =
        planned.entries.iter().map(|entry| (entry.name.as_str(), entry.content.as_str())).collect();
    let golden_a = std::fs::read_to_string(root.join("expected/a.ts")).unwrap();
    let golden_b = std::fs::read_to_string(root.join("expected/b.ts")).unwrap();
    assert_eq!(contents, vec![("a", golden_a.as_str()), ("b", golden_b.as_str())]);
    assert_eq!(planned.entries[0].export_names, vec!["ax", "x", "y"]);
    let codes: Vec<&str> = planned.diagnostics.iter().map(|diag| diag.code.as_str()).collect();
    assert!(!codes.contains(&"plan.peers-unsettled"), "converged barrels reported unsettled: {codes:?}");
    // `a` reads `b`'s barrel, so it also reads everything `b`'s plan read.
    assert!(planned.entries[0].inputs.contains(&root.join("src/b/y.ts")));

    assert_eq!(generate_then_verify(&root, &no_overrides), vec![("a".to_owned(), true), ("b".to_owned(), true)]);
}

/// Three entries whose barrels re-export each other in a cycle settle without a warning, and a name that comes back
/// around the cycle is re-exported from the member that declares it, with no `export.duplicate`.
#[test]
fn a_cycle_of_peer_barrels_settles_and_reexports_each_name_from_its_declaring_member() {
    let (_dir, root) = canonical_temp_root();
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "src/e0/f0.ts", "export * from \"../e2\";\n");
    write(&root, "src/e0/f1.ts", "export const z = 3;\n");
    write(&root, "src/e0/sub/s1.ts", "export * from \"../../e1\";\n");
    write(&root, "src/e1/f1.ts", "export * from \"../e0\";\nexport * from \"./sub/s1\";\n");
    write(&root, "src/e1/sub/s1.ts", "export * from \"../../e2\";\n");
    write(&root, "src/e2/sub/s1.ts", "export * from \"../../e1\";\n");
    let overrides = entries(&[("e0", "src/e0/index.ts"), ("e1", "src/e1/index.ts"), ("e2", "src/e2/index.ts")]);

    let planned = plan(&root, &overrides);
    let contents: Vec<(&str, &str)> =
        planned.entries.iter().map(|entry| (entry.name.as_str(), entry.content.as_str())).collect();
    assert_eq!(
        contents,
        vec![
            ("e0", "export { z } from \"./f1\";\n"),
            ("e1", "export { z } from \"./f1\";\n"),
            ("e2", "export { z } from \"./sub/s1\";\n"),
        ]
    );
    let codes: Vec<&str> = planned
        .diagnostics
        .iter()
        .chain(planned.entries.iter().flat_map(|entry| &entry.diagnostics))
        .map(|diag| diag.code.as_str())
        .filter(|code| *code != "cycle.peer-barrel-import" && !code.starts_with("derived."))
        .collect();
    assert_eq!(codes, Vec::<&str>::new());
    assert_eq!(
        generate_then_verify(&root, &overrides),
        vec![("e0".to_owned(), true), ("e1".to_owned(), true), ("e2".to_owned(), true)]
    );
}

/// An `export *` that comes back to its entry through a peer barrel binds the name to the entry's own declaration, so
/// it agrees with the declaration and the plans settle.
#[test]
fn a_star_back_through_a_peer_barrel_agrees_with_the_declaration_in_its_entry() {
    let (_dir, root) = canonical_temp_root();
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "src/a/internal/l1.ts", "export const x = 1;\n");
    write(&root, "src/a/internal/l2.ts", "export * from \"../../b\";\n");
    write(&root, "src/a/hub.ts", "export * from \"./internal/l1\";\nexport * from \"./internal/l2\";\n");
    write(&root, "src/b/via-a.ts", "export * from \"../a\";\n");
    let overrides = entries(&[("a", "src/a/index.ts"), ("b", "src/b/index.ts")]);

    let planned = plan(&root, &overrides);
    let contents: Vec<(&str, &str)> =
        planned.entries.iter().map(|entry| (entry.name.as_str(), entry.content.as_str())).collect();
    assert_eq!(contents, vec![("a", "export { x } from \"./hub\";\n"), ("b", "export { x } from \"./via-a\";\n")]);
    assert_eq!(unsettled(&planned), Vec::<(&str, Option<&str>)>::new());
    assert_eq!(generate_then_verify(&root, &overrides), vec![("a".to_owned(), true), ("b".to_owned(), true)]);
}

fn unsettled(planned: &ProjectPlan) -> Vec<(&str, Option<&str>)> {
    planned
        .diagnostics
        .iter()
        .filter(|diag| diag.code == "plan.peers-unsettled")
        .map(|diag| (diag.code.as_str(), diag.fields.get("entries").map(String::as_str)))
        .collect()
}

/// Three entries that each export `x` only when the previous one does not have no stable plan: the passes come back
/// to an earlier state, and the warning names the entries that changed in the last pass.
#[test]
fn peer_barrels_that_never_settle_are_reported() {
    let (_dir, root) = canonical_temp_root();
    write(&root, "tsconfig.json", "{}\n");
    for (entry, previous) in [("a", "c"), ("b", "a"), ("c", "b")] {
        write(&root, &format!("src/{entry}/internal/l.ts"), &format!("export const x = \"{entry}\";\n"));
        write(
            &root,
            &format!("src/{entry}/hub.ts"),
            &format!("export * from \"./internal/l\";\nexport * from \"../{previous}\";\n"),
        );
    }
    let overrides = entries(&[("a", "src/a/index.ts"), ("b", "src/b/index.ts"), ("c", "src/c/index.ts")]);

    let planned = plan(&root, &overrides);
    assert_eq!(unsettled(&planned), vec![("plan.peers-unsettled", Some("a,b"))]);
    assert_eq!(planned, plan(&root, &overrides));
    assert_eq!(
        generate_then_verify(&root, &overrides),
        vec![("a".to_owned(), true), ("b".to_owned(), true), ("c".to_owned(), true)]
    );
}

/// Files a random project is built from: two entry directories and two directories outside every entry.
const FILES: &[&str] = &["src/a/one.ts", "src/a/two.ts", "src/b/three.ts", "lib/x.ts", "lib/deep/y.ts", "other/z.ts"];

/// Paths an edit, addition or removal may touch, the project's own files among them.
const TOUCHED: &[&str] = &[
    "src/a/one.ts",
    "src/b/three.ts",
    "lib/x.ts",
    "lib/deep/y.ts",
    "other/z.ts",
    "lib/new.ts",
    "lib/deep/new.ts",
    "other/new.ts",
    "src/a/new.ts",
];

/// Statements a file is built from: locals, stars and named re-exports into and out of the entries, peer barrels, and
/// targets that may be missing. Specifiers are relative to any of the files above, so some name nothing.
const STATEMENTS: &[&str] = &[
    "export const Alpha = 1;",
    "export const Beta = 2;",
    "export * from \"../../lib/x\";",
    "export * from \"../lib/deep/y\";",
    "export * from \"./deep/y\";",
    "export { Alpha as Gamma } from \"../x\";",
    "export * from \"../b\";",
    "export * from \"../a\";",
    "export { Alpha as Delta } from \"../a\";",
    "export * from \"./new\";",
    "export * from \"../../other/z\";",
];

fn file_strategy() -> impl Strategy<Value = Vec<Vec<usize>>> {
    prop::collection::vec(prop::collection::vec(0..STATEMENTS.len(), 0..=3), FILES.len())
}

fn build(root: &Utf8Path, bodies: &[Vec<usize>]) {
    write(root, "tsconfig.json", "{}\n");
    for (rel, statements) in FILES.iter().zip(bodies) {
        let body = statements.iter().map(|&s| STATEMENTS[s]).collect::<Vec<_>>().join("\n");
        write(root, rel, &body);
    }
}

fn is_input(plan: &ProjectPlan, path: &Utf8Path) -> bool {
    plan.entries.iter().any(|entry| entry.inputs.iter().any(|input| input == path))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Editing, adding or removing a file that is not among a plan's inputs, in a directory that is not among them
    /// either, leaves the plan unchanged.
    #[test]
    fn a_change_outside_the_inputs_leaves_the_plan_unchanged(
        bodies in file_strategy(),
        touched in 0..TOUCHED.len(),
        new_body in prop::collection::vec(0..STATEMENTS.len(), 0..=3),
        remove in any::<bool>(),
    ) {
        let (_dir, root) = canonical_temp_root();
        build(&root, &bodies);
        let overrides = entries(&[("a", "src/a/index.ts"), ("b", "src/b/index.ts")]);
        let before = plan(&root, &overrides);

        let path = root.join(TOUCHED[touched]);
        let parent = path.parent().unwrap().to_owned();
        prop_assume!(!is_input(&before, &path) && !is_input(&before, &parent));
        if remove {
            drop(std::fs::remove_file(&path));
        } else {
            let body = new_body.iter().map(|&s| STATEMENTS[s]).collect::<Vec<_>>().join("\n");
            write(&root, TOUCHED[touched], &body);
        }
        prop_assert_eq!(plan(&root, &overrides), before);
    }

    /// After one `generate`, `verify` is in sync, whatever the entries re-export from each other.
    #[test]
    fn one_generate_leaves_verify_in_sync(bodies in file_strategy()) {
        let (_dir, root) = canonical_temp_root();
        build(&root, &bodies);
        let overrides = entries(&[("a", "src/a/index.ts"), ("b", "src/b/index.ts")]);
        let results = generate_then_verify(&root, &overrides);
        prop_assert_eq!(results, vec![("a".to_owned(), true), ("b".to_owned(), true)]);
    }
}
