//! End-to-end integration tests for the firkin pipeline, tsconfig engine, cycles, monorepo, and CLI.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};
use firkin::config::CliOverrides;
use firkin::error::FirkinError;
use firkin::session::Session;
use firkin::types::{CyclePolicy, DiagnosticLevel, ResolvedExtension, TypeFormat};
use firkin::workspace::{discover_projects, should_auto_workspace};
use tempfile::TempDir;

fn write(root: &Utf8Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn temp_root() -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    (dir, root)
}

#[test]
fn simple_package_declaration_and_modifier_formats() {
    let (_dir, root) = temp_root();
    write(&root, "src/button.ts", "export function Button() { return 1; }\n");
    write(&root, "src/types.ts", "export interface ButtonProps { label: string }\nexport type ButtonSlots = 'root';\n");
    write(&root, "src/utils.ts", "export const clamp = (n: number) => n;\n");

    let session = Session::new();
    let no_header = CliOverrides { header: Some(false), ..CliOverrides::default() };
    let plan = session.plan_project(&root, None, None, &no_header).unwrap();
    assert_eq!(plan.entries.len(), 1);
    assert_eq!(
        plan.entries[0].content,
        "export { Button } from \"./button\";\n\
         export type { ButtonProps, ButtonSlots } from \"./types\";\n\
         export { clamp } from \"./utils\";\n"
    );

    let modifier =
        CliOverrides { type_format: Some(TypeFormat::Modifier), header: Some(false), ..CliOverrides::default() };
    let plan_mod = session.plan_project(&root, None, None, &modifier).unwrap();
    assert_eq!(
        plan_mod.entries[0].content,
        "export { Button } from \"./button\";\n\
         export { type ButtonProps, type ButtonSlots } from \"./types\";\n\
         export { clamp } from \"./utils\";\n"
    );
}

#[test]
fn mixed_exports_overloads_destructured_and_merging() {
    let (_dir, root) = temp_root();
    write(
        &root,
        "src/component.ts",
        "export interface Comp { id: string }\n\
         export const Comp = { id: 'x' };\n\
         export interface CompProps { active?: boolean }\n\
         export enum Size { Sm, Md }\n",
    );
    write(
        &root,
        "src/overloads.ts",
        "export function parse(a: string): string;\n\
         export function parse(a: number): number;\n\
         export function parse(a: string | number) { return a; }\n\
         export const { alpha, beta: renamed } = { alpha: 1, beta: 2 };\n",
    );

    let session = Session::new();
    let cli = CliOverrides { header: Some(false), ..CliOverrides::default() };
    let plan = session.plan_project(&root, None, None, &cli).unwrap();
    assert_eq!(
        plan.entries[0].content,
        "export { Comp, Size } from \"./component\";\n\
         export type { CompProps } from \"./component\";\n\
         export { alpha, parse, renamed } from \"./overloads\";\n"
    );
}

#[test]
fn nodenext_esm_and_directory_modules_emit_js_extensions() {
    let (_dir, root) = temp_root();
    write(&root, "package.json", r#"{ "name": "esm-lib", "type": "module" }"#);
    write(&root, "tsconfig.json", r#"{ "compilerOptions": { "moduleResolution": "nodenext", "module": "nodenext" } }"#);
    write(&root, "firkin.toml", "header = false\n\n[entry.index]\ndepth = \"directory-modules\"\n");
    write(&root, "src/button.ts", "export const Button = 1;\n");
    write(&root, "src/icons/payments/index.tsx", "export const PaypalIcon = 1;\n");
    write(&root, "src/icons/payments/internal.ts", "export const Hidden = 2;\n");

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &CliOverrides::default()).unwrap();
    assert_eq!(plan.settings.specifier_extension.value, ResolvedExtension::Js);
    assert_eq!(
        plan.entries[0].content,
        "export { Button } from \"./button.js\";\n\
         export { PaypalIcon } from \"./icons/payments/index.js\";\n"
    );
}

#[test]
fn tsconfig_strip_internal_and_include_exclude_are_honored() {
    let (_dir, root) = temp_root();
    write(
        &root,
        "tsconfig.json",
        r#"{
            "compilerOptions": { "stripInternal": true, "outDir": "dist" },
            "include": ["src/**/*"],
            "exclude": ["src/excluded/**"]
        }"#,
    );
    write(&root, "src/api.ts", "export const PublicApi = 1;\n/** @internal */\nexport const SecretApi = 2;\n");
    write(&root, "src/excluded/skip.ts", "export const SkipMe = 3;\n");
    write(&root, "dist/api.ts", "export const Built = 4;\n");

    let session = Session::new();
    let cli = CliOverrides { header: Some(false), ..CliOverrides::default() };
    let plan = session.plan_project(&root, None, None, &cli).unwrap();
    assert!(plan.settings.strip_internal.value);
    assert_eq!(plan.entries[0].content, "export { PublicApi } from \"./api\";\n");

    // Explicit CLI override disables strip_internal.
    let cli_override = CliOverrides { strip_internal: Some(false), header: Some(false), ..CliOverrides::default() };
    let plan2 = session.plan_project(&root, None, None, &cli_override).unwrap();
    assert_eq!(plan2.entries[0].content, "export { PublicApi, SecretApi } from \"./api\";\n");
}

#[test]
fn peer_boundaries_are_path_rooted_and_skip_still_blocks() {
    let (_dir, root) = temp_root();
    write(
        &root,
        "firkin.toml",
        "header = false\nskip = [\"hooks\"]\n\n[entries]\nindex = \"src/index.ts\"\nhooks = \"src/hooks/index.ts\"\n",
    );
    write(&root, "src/hooks/useAuth.ts", "export const useAuth = 1;\n");
    write(&root, "src/utils/hooks/legacy.ts", "export const legacyHook = 2;\n");
    write(&root, "src/root.ts", "export const rootVal = 3;\n");

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &CliOverrides::default()).unwrap();
    assert_eq!(plan.entries.len(), 1);
    assert_eq!(plan.entries[0].name, "index");
    assert_eq!(
        plan.entries[0].content,
        "export { rootVal } from \"./root\";\n\
         export { legacyHook } from \"./utils/hooks/legacy\";\n"
    );
}

#[test]
fn cycle_diagnostics_report_export_star_and_barrel_self_import() {
    let (_dir, root) = temp_root();
    write(&root, "src/a.ts", "export const A = 1;\nexport * from \"./b\";\n");
    write(&root, "src/b.ts", "export const B = 2;\nexport * from \"./a\";\n");
    write(&root, "src/button.ts", "import { A } from \"./index\";\nexport const Button = A;\n");
    write(&root, "src/typed.ts", "import type { A } from \"./index\";\nexport type T = typeof A;\n");
    write(&root, "src/index.ts", "// Generated by firkin. Do not edit.\n");

    let session = Session::new();
    let cli = CliOverrides { cycles: Some(CyclePolicy::Error), ..CliOverrides::default() };
    let plan = session.plan_project(&root, None, None, &cli).unwrap();
    let diags = &plan.entries[0].diagnostics;

    assert!(
        diags.iter().any(|d| d.code == "cycle.export-star" && d.level == DiagnosticLevel::Error),
        "expected error cycle.export-star, got: {diags:?}"
    );
    assert!(
        diags.iter().any(|d| {
            d.code == "cycle.barrel-self-import"
                && d.level == DiagnosticLevel::Error
                && d.file.as_deref().and_then(Utf8Path::file_name) == Some("button.ts")
        }),
        "expected runtime barrel self-import error, got: {diags:?}"
    );
    assert!(
        diags.iter().any(|d| {
            d.code == "cycle.barrel-self-import"
                && d.level == DiagnosticLevel::Info
                && d.file.as_deref().and_then(Utf8Path::file_name) == Some("typed.ts")
        }),
        "expected type-only barrel self-import info, got: {diags:?}"
    );
}

/// A re-export of a name that only an `export *` cycle could bring in, with no `export *` of the own barrel anywhere,
/// is counted as an `export *` cycle, not as the own barrel.
#[test]
fn a_reexport_hidden_by_a_plain_star_cycle_is_counted_as_a_star_cycle() {
    let (_dir, root) = temp_root();
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "src/a.ts", "export { Z } from \"./b\";\nexport const A = 1;\n");
    write(&root, "src/b.ts", "export * from \"./c\";\nexport const B = 2;\n");
    write(&root, "src/c.ts", "export * from \"./b\";\nexport const C = 3;\n");
    let cli = CliOverrides { header: Some(false), ..CliOverrides::default() };

    let plan = Session::new().plan_project(&root, None, None, &cli).unwrap();
    let entry = &plan.entries[0];
    assert_eq!(entry.content, "export { A } from \"./a\";\nexport { B } from \"./b\";\nexport { C } from \"./c\";\n");
    assert_eq!(entry.omitted_exports, BTreeMap::from([(firkin::types::OmitReason::StarCycle, 1)]));
    assert_eq!(firkin::types::OmitReason::StarCycle.to_string(), "export * cycle");
}

#[test]
fn safe_overwrite_guard_protects_handwritten_index_unless_forced() {
    let (_dir, root) = temp_root();
    write(&root, "src/a.ts", "export const A = 1;\n");
    write(&root, "src/index.ts", "export function customBoot() { return 42; }\n");

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &CliOverrides::default()).unwrap();

    let err = session.generate_project(&plan, false).unwrap_err();
    assert!(matches!(err, FirkinError::NonBarrelTarget { .. }));

    let ok = session.generate_project(&plan, true).unwrap();
    assert_eq!(ok.len(), 1);
    assert!(ok[0].changed);
}

#[test]
fn generate_then_verify_roundtrip_and_stale_diff() {
    let (_dir, root) = temp_root();
    write(&root, "src/a.ts", "export const Alpha = 1;\n");
    write(&root, "src/b.ts", "export const Beta = 2;\n");

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &CliOverrides::default()).unwrap();
    let generated = session.generate_project(&plan, false).unwrap();
    assert!(generated[0].changed);

    // Second generate writes nothing.
    let generated2 = session.generate_project(&plan, false).unwrap();
    assert!(!generated2[0].changed);

    // Verify is in sync.
    let verified = session.verify_project(&plan).unwrap();
    assert!(verified[0].in_sync);

    // Mutate barrel on disk and verify catches exact missing and extra exports.
    write(&root, "src/index.ts", "// Generated by firkin. Do not edit.\nexport { Alpha, OldThing } from \"./a\";\n");
    let stale = session.verify_project(&plan).unwrap();
    assert!(!stale[0].in_sync);
    assert_eq!(stale[0].missing_exports, vec!["Beta".to_owned()]);
    assert_eq!(stale[0].extra_exports, vec!["OldThing".to_owned()]);
}

#[test]
fn monorepo_workspace_runs_in_one_session_and_auto_detects_root() {
    let (_dir, root) = temp_root();
    write(&root, "pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n");
    write(&root, "firkin.toml", "[defaults]\nheader = false\n");

    for pkg in ["alpha", "beta", "gamma"] {
        write(
            &root,
            &format!("packages/{pkg}/package.json"),
            &format!(r#"{{ "name": "@org/{pkg}", "main": "dist/index.js" }}"#),
        );
        write(&root, &format!("packages/{pkg}/tsconfig.json"), "{}");
        write(&root, &format!("packages/{pkg}/src/thing.ts"), &format!("export const {pkg}Thing = 1;\n"));
    }

    assert!(should_auto_workspace(&root).is_some());
    let discovered = discover_projects(&root, true).unwrap();
    assert_eq!(discovered.projects.len(), 3);

    let session = Session::new();
    let plans = session.plan_workspace(&discovered.projects, None, &CliOverrides::default()).unwrap();
    assert_eq!(plans.len(), 3);
    assert!(plans[0].project_root < plans[1].project_root);
    assert!(plans[1].project_root < plans[2].project_root);

    // Second pass hits the shared Session parse cache.
    let before = session.stats();
    let _plans2 = session.plan_workspace(&discovered.projects, None, &CliOverrides::default()).unwrap();
    let after = session.stats();
    assert!(after.cache_hits > before.cache_hits);
}

#[cfg(feature = "cli")]
#[test]
fn cli_schema_and_init_yes_work_end_to_end() {
    let (_dir, root) = temp_root();
    write(&root, "package.json", r#"{ "name": "demo", "type": "module" }"#);
    write(
        &root,
        "tsconfig.json",
        r#"{ "compilerOptions": { "moduleResolution": "nodenext", "stripInternal": true } }"#,
    );
    write(&root, "src/a.ts", "export const A = 1;\n");

    let mut out = Vec::new();
    let mut err = Vec::new();
    let cli = firkin::cli::Cli {
        command: Some(firkin::cli::Command::Schema),
        generate: firkin::cli::GenerateArgs::default(),
    };
    let code = firkin::cli::execute(cli, &mut out, &mut err);
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    let schema_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert!(schema_json.is_object());

    out.clear();
    err.clear();
    let init_cli = firkin::cli::Cli {
        command: Some(firkin::cli::Command::Init { yes: true, cwd: Some(root.clone()), force: false }),
        generate: firkin::cli::GenerateArgs::default(),
    };
    let code = firkin::cli::execute(init_cli, &mut out, &mut err);
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    assert!(root.join("firkin.toml").exists());

    // Generated firkin.toml parses cleanly.
    let parsed = firkin::config::load_firkin_toml(&root.join("firkin.toml")).unwrap();
    assert!(parsed.is_some());
}

#[test]
fn cli_entry_override_adds_entry_and_rejects_escape() {
    let (_dir, root) = temp_root();
    write(&root, "src/server/handler.ts", "export const handle = 1;\n");

    let mut entries = BTreeMap::new();
    entries.insert("server".to_owned(), "src/server/index.ts".to_owned());
    let cli = CliOverrides { entries, header: Some(false), ..CliOverrides::default() };
    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &cli).unwrap();
    assert_eq!(plan.entries[0].name, "server");
    assert_eq!(plan.entries[0].content, "export { handle } from \"./handler\";\n");

    let mut bad_entries = BTreeMap::new();
    bad_entries.insert("escape".to_owned(), "../outside.ts".to_owned());
    let bad_cli = CliOverrides { entries: bad_entries, ..CliOverrides::default() };
    let err = session.plan_project(&root, None, None, &bad_cli).unwrap_err();
    assert!(matches!(err, FirkinError::EntryPathEscapesRoot { .. }));
}

#[test]
fn unknown_entry_name_in_skip_or_entry_table_is_an_error() {
    let entries = "[entries]\nindex = \"src/index.ts\"\nhooks = \"src/hooks/index.ts\"\n";
    for (config, key, name) in [
        (format!("skip = [\"nope\"]\n\n{entries}"), "skip", "nope"),
        (format!("{entries}\n[entry.typo]\ndepth = \"shallow\"\n"), "[entry.typo]", "typo"),
    ] {
        let (_dir, root) = temp_root();
        write(&root, "firkin.toml", &config);
        write(&root, "src/a.ts", "export const A = 1;\n");

        let err = Session::new().plan_project(&root, None, None, &CliOverrides::default()).unwrap_err();
        assert_eq!(err.code(), "firkin::config::unknown_entry");
        let toml_path = Utf8PathBuf::from_path_buf(std::fs::canonicalize(root.join("firkin.toml")).unwrap()).unwrap();
        assert_eq!(
            err.to_string(),
            format!("unknown entry `{name}` in `{key}` ({toml_path}); entries are: hooks, index"),
            "config: {config}"
        );
        assert!(!root.join("src/index.ts").exists(), "nothing is planned or written");
    }
}

#[test]
fn workspace_planning_checks_override_skip_against_all_projects_and_file_skip_per_project() {
    let (_dir, root) = temp_root();
    write(&root, "core/tsconfig.json", "{}\n");
    write(&root, "core/src/a.ts", "export const A = 1;\n");
    write(&root, "ui/tsconfig.json", "{}\n");
    write(&root, "ui/firkin.toml", "[entries]\nindex = \"src/index.ts\"\nicons = \"src/icons/index.ts\"\n");
    write(&root, "ui/src/a.ts", "export const A = 1;\n");
    let projects = vec![root.join("core"), root.join("ui")];
    let session = Session::new();
    let skip = |name: &str| CliOverrides { skip: Some(vec![name.to_owned()]), ..CliOverrides::default() };

    let plans = session.plan_workspace(&projects, None, &skip("icons")).unwrap();
    let skipped: Vec<(&str, bool)> = plans
        .iter()
        .flat_map(|plan| plan.settings.entries.value.iter().map(|e| (e.name.as_str(), e.skipped)))
        .collect();
    assert_eq!(skipped, vec![("index", false), ("icons", true), ("index", false)]);
    let isolated = session.plan_workspace_isolated(&projects, None, &skip("icons")).unwrap();
    assert_eq!((isolated.plans.len(), isolated.diagnostics.len()), (2, 0));

    for err in [
        session.plan_workspace(&projects, None, &skip("nope")).unwrap_err(),
        session.plan_workspace_isolated(&projects, None, &skip("nope")).unwrap_err(),
    ] {
        assert_eq!(err.to_string(), "unknown entry `nope` in `skip` (CLI flag); entries are: icons, index");
    }

    // A file `skip` list is still checked against its own project only.
    write(&root, "core/firkin.toml", "skip = [\"icons\"]\n");
    let isolated = session.plan_workspace_isolated(&projects, None, &CliOverrides::default()).unwrap();
    assert_eq!(isolated.plans.len(), 1);
    assert!(isolated.has_config_error);
    let core_toml = Utf8PathBuf::from_path_buf(std::fs::canonicalize(root.join("core/firkin.toml")).unwrap()).unwrap();
    assert_eq!(
        isolated.diagnostics[0].message,
        format!("unknown entry `icons` in `skip` ({core_toml}); entries are: index")
    );
}

fn no_header() -> CliOverrides {
    CliOverrides { header: Some(false), ..CliOverrides::default() }
}

/// Nesting the planning threads' stack must survive and a default 2 MiB thread does not: an unoptimized OXC parser
/// spends about 4.5 KiB of stack per level, an optimized one about 0.5 KiB.
const SURVIVABLE_NESTING: usize = if cfg!(debug_assertions) { 1_000 } else { 20_000 };

#[test]
fn planning_survives_a_deeply_nested_source() {
    let (_dir, root) = temp_root();
    write(&root, "tsconfig.json", r#"{ "include": ["src"] }"#);
    let depth = SURVIVABLE_NESTING;
    write(&root, "src/deep.ts", &format!("export const deep = {}1{};\n", "(".repeat(depth), ")".repeat(depth)));
    // The existing barrel is parsed too, by `generate`'s overwrite guard and by `verify`.
    write(&root, "src/index.ts", &format!("export const nested = {}1{};\n", "(".repeat(depth), ")".repeat(depth)));

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &no_header()).unwrap();
    assert_eq!(plan.entries[0].content, "export { deep } from \"./deep\";\n");
    let verified = session.verify_project(&plan).unwrap();
    assert!(!verified[0].in_sync);
    let refused = session.generate_project(&plan, false).unwrap_err();
    assert_eq!(refused.code(), "firkin::write::non_barrel_target");
}

#[test]
fn planning_parses_each_file_at_most_once_per_run() {
    let (_dir, root) = temp_root();
    write(&root, "tsconfig.json", r#"{ "include": ["src"] }"#);
    // A chain, a diamond onto the chain, a three-file ring with a tail into the chain, and a type-only edge.
    for i in 0..50 {
        let body = if i + 1 < 50 {
            format!("export * from \"./c{:02}\";\n", i + 1)
        } else {
            "export const tail = 1;\n".to_owned()
        };
        write(&root, &format!("src/c{i:02}.ts"), &body);
    }
    write(&root, "src/left.ts", "export * from \"./c10\";\nexport const left = 1;\n");
    write(&root, "src/right.ts", "export type * from \"./c10\";\nexport const right = 1;\n");
    write(&root, "src/top.ts", "export * from \"./left\";\nexport * from \"./right\";\n");
    write(&root, "src/ra.ts", "export * from \"./rb\";\nexport const ra = 1;\n");
    write(&root, "src/rb.ts", "export * from \"./rc\";\nexport * from \"./c40\";\n");
    write(&root, "src/rc.ts", "export * from \"./ra\";\nexport const rc = 1;\n");

    let session = Session::new();
    let baseline = session.stats();
    let plan = session.plan_project(&root, None, None, &no_header()).unwrap();
    let stats = session.stats_since(&baseline);
    assert_eq!((stats.files_scanned, stats.files_parsed, stats.cache_hits), (56, 56, 0));
    let cycles: Vec<&str> = plan.entries[0]
        .diagnostics
        .iter()
        .filter(|d| d.code == "cycle.export-star")
        .map(|d| d.fields["chain"].as_str())
        .collect();
    assert_eq!(cycles, vec!["src/ra.ts -> src/rb.ts -> src/rc.ts -> src/ra.ts"]);

    let baseline = session.stats();
    let replanned = session.plan_project(&root, None, None, &no_header()).unwrap();
    let stats = session.stats_since(&baseline);
    assert_eq!((stats.files_parsed, stats.cache_hits), (0, 56));
    assert_eq!(replanned, plan);
}

#[test]
fn shared_session_gives_the_same_barrel_as_a_fresh_one_after_entries_change() {
    let (_dir, root) = temp_root();
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "src/x.ts", "export const X = 1;\nexport * from \"./index\";\n");
    write(&root, "src/index.ts", "export const Y = 1;\n");
    let entries = |output: &str| CliOverrides {
        entries: BTreeMap::from([("main".to_owned(), output.to_owned())]),
        header: Some(false),
        ..CliOverrides::default()
    };

    // With `src/other.ts` as the barrel, `src/index.ts` is a member and `x.ts` re-exports it.
    let session = Session::new();
    let before = session.plan_project(&root, None, None, &entries("src/other.ts")).unwrap();
    assert_eq!(before.entries[0].content, "export { Y } from \"./index\";\nexport { X } from \"./x\";\n");

    // Once `src/index.ts` is the barrel, `x.ts` must not re-export it, whatever the session cached before.
    let after = session.plan_project(&root, None, None, &entries("src/index.ts")).unwrap();
    let fresh = Session::new().plan_project(&root, None, None, &entries("src/index.ts")).unwrap();
    assert_eq!(after, fresh);
    assert_eq!(after.entries[0].content, "export { X } from \"./x\";\n");
    assert_eq!(after.entries[0].omitted_exports, BTreeMap::from([(firkin::types::OmitReason::OwnBarrel, 1)]));
}

#[test]
fn shared_session_reuses_facts_across_strip_internal_settings() {
    let (_dir, root) = temp_root();
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "src/a.ts", "export const A = 1;\n/** @internal */\nexport const Hidden = 2;\n");
    let strip = |on: bool| CliOverrides { strip_internal: Some(on), header: Some(false), ..CliOverrides::default() };

    let session = Session::new();
    let stripped = session.plan_project(&root, None, None, &strip(true)).unwrap();
    let baseline = session.stats();
    let kept = session.plan_project(&root, None, None, &strip(false)).unwrap();
    let stats = session.stats_since(&baseline);

    assert_eq!(stripped.entries[0].content, "export { A } from \"./a\";\n");
    assert_eq!(kept.entries[0].content, "export { A, Hidden } from \"./a\";\n");
    assert_eq!(kept, Session::new().plan_project(&root, None, None, &strip(false)).unwrap());
    assert_eq!((stats.files_parsed, stats.cache_hits), (0, 1));
}

/// Each export resolves to its declaring file and local name. One binding reached through several files is emitted
/// once, from its declaring file, with the declaration's kind; a name two stars bind differently is left out of that
/// module; a named re-export shadows a star.
#[test]
fn type_reexport_identity_barrel_follows_bindings() {
    let (_dir, root) = common::copy_fixture("type-reexport-identity");
    let golden = std::fs::read_to_string(root.join("expected/index.ts")).unwrap();

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &no_header()).unwrap();
    let entry = &plan.entries[0];
    assert_eq!(entry.content, golden);
    assert_eq!(entry.export_count, 7);
    // The message wording is the implementation's choice; the ambiguity is reported once, on the module that leaves
    // the name out.
    let diagnostics: Vec<(DiagnosticLevel, &str, Option<&str>, Option<&str>)> = entry
        .diagnostics
        .iter()
        .map(|d| {
            let file = d.file.as_deref().and_then(|f| f.strip_prefix(&root).ok()).map(Utf8Path::as_str);
            (d.level, d.code.as_str(), file, d.fields.get("symbol").map(String::as_str))
        })
        .collect();
    assert_eq!(diagnostics, vec![(DiagnosticLevel::Warn, "export.duplicate", Some("src/hub.ts"), Some("color"))]);
}

/// Named re-exports resolve through files outside the entry, such as an excluded `internal/` directory, so the kind and
/// the emitting file follow the declaration even when no member declares it.
#[test]
fn named_reexports_resolve_through_files_outside_the_entry() {
    let (_dir, root) = temp_root();
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "src/internal/shape.ts", "export type Shape = { n: number };\nexport const unit = 1;\n");
    write(&root, "src/internal/relay.ts", "export { Shape, unit } from \"./shape\";\n");
    write(&root, "src/a.ts", "export { Shape, unit } from \"./internal/relay\";\n");
    write(&root, "src/b.ts", "import { Shape } from \"./internal/relay\";\nexport { Shape };\n");

    let plan = Session::new().plan_project(&root, None, None, &no_header()).unwrap();
    let entry = &plan.entries[0];
    assert_eq!(entry.content, "export { unit } from \"./a\";\nexport type { Shape } from \"./a\";\n");
    assert_eq!(entry.diagnostics, Vec::new());
}

/// Files that re-export each other's names by name are legal and resolve without a cycle report; an `export *` cycle
/// is still reported.
#[test]
fn named_reexport_cycles_resolve_quietly() {
    let (_dir, root) = temp_root();
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "src/a.ts", "export { b } from \"./b\";\nexport const a = 1;\n");
    write(&root, "src/b.ts", "export { a } from \"./a\";\nexport const b = 2;\n");

    let plan = Session::new().plan_project(&root, None, None, &no_header()).unwrap();
    let entry = &plan.entries[0];
    assert_eq!(entry.content, "export { a } from \"./a\";\nexport { b } from \"./b\";\n");
    assert_eq!(entry.diagnostics, Vec::new());
}

/// A name a file leaves out as ambiguous stays out of every file that reaches it through `export *`, and is reported
/// once, on the file whose stars conflict.
#[test]
fn an_ambiguous_star_name_stays_out_upstream_and_is_reported_once() {
    let (_dir, root) = temp_root();
    let root = Utf8PathBuf::from_path_buf(std::fs::canonicalize(&root).unwrap()).unwrap();
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "src/_red.ts", "export const color = \"red\";\nexport const red = 1;\n");
    write(&root, "src/_blue.ts", "export const color = \"blue\";\n");
    write(&root, "src/hub.ts", "export * from \"./_red\";\nexport * from \"./_blue\";\n");
    write(&root, "src/outer.ts", "export * from \"./hub\";\n");

    let plan = Session::new().plan_project(&root, None, None, &no_header()).unwrap();
    let entry = &plan.entries[0];
    assert_eq!(entry.content, "export { red } from \"./hub\";\n");
    let reported: Vec<[Option<&str>; 4]> = entry
        .diagnostics
        .iter()
        .map(|d| {
            let file = d.file.as_deref().and_then(|f| f.strip_prefix(&root).ok()).map(Utf8Path::as_str);
            [
                Some(d.code.as_str()),
                file,
                d.fields.get("first").map(String::as_str),
                d.fields.get("second").map(String::as_str),
            ]
        })
        .collect();
    assert_eq!(
        reported,
        vec![[Some("export.duplicate"), Some("src/hub.ts"), Some("src/_red.ts"), Some("src/_blue.ts")]]
    );
}

/// A type re-exported through an intermediate file without `type` is still a type in the barrel: named, aliased,
/// through `export *`, through an import re-exported by name, and through an intermediate `export type`. A value, a
/// type merged with a value, and a namespace object stay values.
#[test]
fn type_reexport_kind_follows_the_chain_to_the_declaration() {
    let (_dir, root) = common::copy_fixture("type-reexport-kind");
    let golden = std::fs::read_to_string(root.join("expected/index.ts")).unwrap();

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &no_header()).unwrap();
    let entry = &plan.entries[0];
    assert_eq!(entry.content, golden);
    assert_eq!(entry.diagnostics, Vec::new());

    // The kind is settled on every pass, so a declaration that becomes a value reaches the re-exports of a cached file.
    write(
        &root,
        "src/base.ts",
        "export interface Point { x: number }\nexport const Shape = 1;\nexport const origin = 0;\nexport const Both = 1;\n",
    );
    let replanned = session.plan_project(&root, None, None, &no_header()).unwrap();
    assert_eq!(
        replanned.entries[0].content,
        "export { Both, origin, Shape } from \"./base\";\n\
         export type { Point } from \"./base\";\n\
         export { facadeOrigin, FacadeShape } from \"./facade\";\n\
         export { ImportedShape } from \"./imported\";\n\
         export { shapes } from \"./ns\";\n\
         export type { TypedPoint, TypedShape } from \"./typed\";\n\
         export { nsAgain } from \"./via-ns\";\n\
         export { StarBoth } from \"./via-star\";\n\
         export type { StarPoint } from \"./via-star\";\n\
         export type { ChainPoint, ChainShape } from \"./via-typed\";\n"
    );
}

/// A project inherits settings through a two-file `extends` chain: each key comes from the nearest file that sets it,
/// and a list replaces the inherited one. The extended files are plan inputs, so an edit to one replans the project.
#[test]
fn firkin_toml_extends_chain_sets_the_barrel_and_an_edit_to_a_base_replans() {
    let (_dir, root) = common::copy_fixture("firkin-toml-extends");
    let app = root.join("app");
    let golden = std::fs::read_to_string(app.join("expected/index.ts")).unwrap();

    let session = Session::new();
    let plan = session.plan_project(&app, None, None, &CliOverrides::default()).unwrap();
    assert_eq!(plan.entries[0].content, golden);
    assert_eq!(plan.settings.type_format.source.to_string(), format!("extended config ({root}/shared/root.toml)"));
    assert_eq!(plan.settings.header.source.to_string(), format!("extended config ({root}/shared/base.toml)"));
    let inputs = &plan.entries[0].inputs;
    for base in ["shared/base.toml", "shared/root.toml"] {
        assert!(inputs.contains(&root.join(base)), "{base} is not a plan input: {inputs:?}");
    }

    write(&root, "shared/base.toml", "extends = \"./root.toml\"\nheader = false\nexclude = []\n");
    let replanned = session.plan_project(&app, None, None, &CliOverrides::default()).unwrap();
    assert_eq!(
        replanned.entries[0].content,
        "export { type A, a } from \"./a\";\nexport { generated } from \"./b.gen\";\nexport { c } from \"./internal/c\";\n"
    );
}
