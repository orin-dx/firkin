//! TypeScript compiler oracle and fixture integration tests for barrel parity, tsconfig resolution, and monorepos.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use firkin::config::{CliOverrides, load_firkin_toml};
use firkin::session::Session;
use firkin::tsconfig::load_tsconfig;
use firkin::types::{Diagnostic, DiagnosticLevel, ResolvedExtension, TypeFormat};
use firkin::workspace::{WorkspaceKind, discover_projects, find_workspace_root, should_auto_workspace};
use serde_json::Value as JsonValue;
use tempfile::TempDir;

fn temp_root() -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let canonical = std::fs::canonicalize(dir.path()).unwrap();
    let root = Utf8PathBuf::from_path_buf(canonical).unwrap();
    (dir, root)
}

fn write(root: &Utf8Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn is_working_tsc(bin: &Path) -> bool {
    Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[allow(clippy::print_stderr)]
fn find_tsc() -> Option<PathBuf> {
    static CACHED: OnceLock<Option<PathBuf>> = OnceLock::new();
    let found = CACHED.get_or_init(|| {
        if let Some(env_bin) = std::env::var_os("FIRKIN_TSC_BIN")
            && !env_bin.is_empty()
        {
            let candidate = PathBuf::from(env_bin);
            if is_working_tsc(&candidate) {
                return Some(candidate);
            }
        }

        for bin in ["tsgo", "tsc"] {
            let candidate = PathBuf::from(bin);
            if is_working_tsc(&candidate) {
                return Some(candidate);
            }
        }

        if std::env::var_os("CI").is_none() {
            eprintln!("SKIP: TypeScript oracle (tsgo/tsc) not found on PATH; skipping tsc verification");
        }

        None
    });

    if found.is_none() {
        assert!(
            std::env::var_os("CI").is_none(),
            "TypeScript oracle required in CI, but neither `tsgo` nor `tsc` was found on PATH or FIRKIN_TSC_BIN"
        );
    }

    found.clone()
}

fn run_tsc(tsc: &Path, project_dir: &Utf8Path, args: &[&str]) -> String {
    let output =
        Command::new(tsc).args(args).current_dir(project_dir.as_std_path()).stdin(Stdio::null()).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let code = output.status.code();
    assert!(
        output.status.success(),
        "tsc {args:?} failed in {project_dir} (exit={code:?})\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    stdout
}

fn assert_tsc_no_emit(project_dir: &Utf8Path) {
    let Some(tsc) = find_tsc() else {
        return;
    };
    let _stdout = run_tsc(&tsc, project_dir, &["--noEmit", "-p", "tsconfig.json"]);
}

fn resolve_and_normalize(base: &Utf8Path, raw: &Utf8Path) -> Utf8PathBuf {
    let joined = if raw.is_absolute() { raw.to_path_buf() } else { base.join(raw) };
    let mut out = Utf8PathBuf::new();
    for comp in joined.components() {
        match comp {
            Utf8Component::Prefix(prefix) => out.push(prefix.as_str()),
            Utf8Component::RootDir => out.push(comp.as_str()),
            Utf8Component::CurDir => {}
            Utf8Component::ParentDir => {
                let _popped = out.pop();
            }
            Utf8Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn collect_tsc_project_files(tsc: &Path, project_dir: &Utf8Path) -> BTreeSet<Utf8PathBuf> {
    let stdout = run_tsc(tsc, project_dir, &["--listFilesOnly", "-p", "tsconfig.json"]);
    let mut files = BTreeSet::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        let utf8 = Utf8PathBuf::from_path_buf(canonical).unwrap();
        if utf8.starts_with(project_dir) {
            files.insert(utf8);
        }
    }
    files
}

fn no_header() -> CliOverrides {
    CliOverrides { header: Some(false), ..CliOverrides::default() }
}

#[test]
fn parity_type_only_and_enum_package() {
    let (_dir, root) = temp_root();
    write(&root, "tsconfig.json", r#"{ "compilerOptions": { "strict": true, "noEmit": true, "skipLibCheck": true } }"#);
    write(&root, "src/enums.ts", "export enum Status {\n  Active = \"active\",\n  Inactive = \"inactive\",\n}\n");
    write(
        &root,
        "src/interfaces.ts",
        "export interface Foo {\n  id: string;\n}\nexport type Baz = Foo & { label: string };\n",
    );

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &no_header()).unwrap();
    assert_eq!(plan.entries.len(), 1);
    assert_eq!(plan.entries[0].export_count, 3);
    assert_eq!(plan.entries[0].diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        plan.entries[0].content,
        "export { Status } from \"./enums\";\n\
         export type { Baz, Foo } from \"./interfaces\";\n"
    );

    let modifier = CliOverrides { type_format: Some(TypeFormat::Modifier), ..no_header() };
    let plan_mod = session.plan_project(&root, None, None, &modifier).unwrap();
    assert_eq!(
        plan_mod.entries[0].content,
        "export { Status } from \"./enums\";\n\
         export { type Baz, type Foo } from \"./interfaces\";\n"
    );

    let generated = session.generate_project(&plan, false).unwrap();
    assert_eq!(generated.len(), 1);
    assert!(generated[0].changed);
    assert_tsc_no_emit(&root);
}

#[test]
fn parity_reexports_and_star_reexport_dedup() {
    // Re-export alias and type re-export deduplication: `BaseProps` in facade.ts is the same binding as in base.ts, so
    // base.ts keeps it without an `export.duplicate` warning.
    let (_dir_re, re_root) = temp_root();
    write(
        &re_root,
        "tsconfig.json",
        r#"{ "compilerOptions": { "strict": true, "noEmit": true, "skipLibCheck": true } }"#,
    );
    write(&re_root, "src/base.ts", "export const Base = 1;\nexport interface BaseProps { id: string }\n");
    write(
        &re_root,
        "src/facade.ts",
        "export { Base as Alias } from \"./base\";\nexport type { BaseProps } from \"./base\";\n",
    );

    let session = Session::new();
    let re_plan = session.plan_project(&re_root, None, None, &no_header()).unwrap();
    assert_eq!(
        re_plan.entries[0].content,
        "export { Base } from \"./base\";\n\
         export type { BaseProps } from \"./base\";\n\
         export { Alias } from \"./facade\";\n"
    );
    assert_eq!(re_plan.entries[0].diagnostics, Vec::new());

    let _written = session.generate_project(&re_plan, false).unwrap();
    assert_tsc_no_emit(&re_root);

    // `facade.ts` reaches `helpers.ts`'s bindings through `export *`: they are emitted once, from the declaring file,
    // with no `export.duplicate`.
    let (_dir_star, star_root) = temp_root();
    write(
        &star_root,
        "tsconfig.json",
        r#"{ "compilerOptions": { "strict": true, "noEmit": true, "skipLibCheck": true } }"#,
    );
    write(&star_root, "src/facade.ts", "export * from \"./helpers\";\nexport const ownValue = 1;\n");
    write(&star_root, "src/helpers.ts", "export const helperA = \"a\";\nexport type HelperB = number;\n");

    let star_plan = session.plan_project(&star_root, None, None, &no_header()).unwrap();
    assert_eq!(
        star_plan.entries[0].content,
        "export { ownValue } from \"./facade\";\n\
         export { helperA } from \"./helpers\";\n\
         export type { HelperB } from \"./helpers\";\n"
    );
    assert_eq!(star_plan.entries[0].diagnostics, Vec::new());

    let _written_star = session.generate_project(&star_plan, false).unwrap();
    assert_tsc_no_emit(&star_root);
}

#[test]
fn parity_minimal_tsconfig_defaults() {
    let (_dir, root) = temp_root();
    write(&root, "tsconfig.json", "{}");
    write(&root, "src/alpha.ts", "export const alpha = 1;\nexport type AlphaKind = \"a\";\n");
    write(&root, "src/alpha.test.ts", "export const testOnly = 2;\n");
    write(&root, "src/alpha.stories.ts", "export const Story = 3;\n");
    write(&root, "src/alpha.spec.ts", "export const Spec = 4;\n");
    write(&root, "src/ambient.d.ts", "export type Ambient = string;\n");
    write(&root, "node_modules/dep/index.ts", "export const dep = 5;\n");

    let (loaded, _resolver) = load_tsconfig(&root.join("tsconfig.json")).unwrap();
    assert!(!loaded.has_files_or_include);
    assert_eq!(loaded.strip_internal, None);
    assert_eq!(loaded.module_resolution, None);
    assert_eq!(loaded.module, None);
    assert_eq!(loaded.out_dir, None);
    assert_eq!(loaded.root_dir, Some(root.clone()));

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &CliOverrides::default()).unwrap();
    assert_eq!(plan.settings.type_format.value, TypeFormat::Declaration);
    assert!(plan.settings.strip_internal.value);
    assert_eq!(plan.settings.specifier_extension.value, ResolvedExtension::None);
    assert!(plan.settings.header.value);
    assert_eq!(plan.entries.len(), 1);
    assert_eq!(plan.entries[0].name, "index");
    assert_eq!(
        plan.entries[0].content,
        "// Generated by firkin. Do not edit.\n\
         export { alpha } from \"./alpha\";\n\
         export type { AlphaKind } from \"./alpha\";\n"
    );

    let body_only = session.plan_project(&root, None, None, &no_header()).unwrap();
    assert_eq!(
        body_only.entries[0].content,
        "export { alpha } from \"./alpha\";\n\
         export type { AlphaKind } from \"./alpha\";\n"
    );
}

#[test]
fn tsconfig_extends_chain_and_array_precedence() {
    let (_dir, root) = temp_root();

    // Package-style base inside node_modules, extended by a shared config declaring relative include and paths.
    write(&root, "node_modules/@org/tsconfig/package.json", r#"{ "name": "@org/tsconfig", "version": "1.0.0" }"#);
    write(
        &root,
        "node_modules/@org/tsconfig/base.json",
        r#"{
            "compilerOptions": {
                "stripInternal": true,
                "moduleResolution": "bundler",
                "module": "esnext"
            }
        }"#,
    );
    write(
        &root,
        "configs/mid.json",
        r#"{
            "extends": "@org/tsconfig/base.json",
            "compilerOptions": {
                "allowImportingTsExtensions": true,
                "paths": {
                    "@shared/*": ["../packages/app/shared/*"]
                }
            },
            "include": ["../packages/app/src/**/*"]
        }"#,
    );
    write(&root, "packages/app/tsconfig.json", r#"{ "extends": "../../configs/mid.json" }"#);
    write(&root, "packages/app/shared/util.ts", "export const SharedUtil = 1;\n");
    write(
        &root,
        "packages/app/src/api.ts",
        "export * from \"@shared/util\";\nexport const PublicApi = 2;\n/** @internal */\nexport const InternalApi = 3;\n",
    );
    write(&root, "packages/app/extra/ignored.ts", "export const Ignored = 4;\n");

    let app_root = root.join("packages/app");
    let (loaded, _resolver) = load_tsconfig(&app_root.join("tsconfig.json")).unwrap();
    assert_eq!(
        loaded.extended_paths,
        vec![root.join("configs/mid.json"), root.join("node_modules/@org/tsconfig/base.json")]
    );
    assert_eq!(loaded.strip_internal, Some(true));
    assert_eq!(loaded.module_resolution.as_deref(), Some("bundler"));
    assert_eq!(loaded.module.as_deref(), Some("esnext"));
    assert_eq!(loaded.allow_importing_ts_extensions, Some(true));
    assert!(loaded.includes_file(&app_root.join("src/api.ts")));
    assert!(!loaded.includes_file(&app_root.join("extra/ignored.ts")));

    let session = Session::new();
    let app_plan = session.plan_project(&app_root, None, None, &no_header()).unwrap();
    assert!(app_plan.settings.strip_internal.value);
    assert_eq!(app_plan.entries[0].content, "export { PublicApi, SharedUtil } from \"./api\";\n");

    // Array extends: later entries override earlier ones while preserving non-overridden fields.
    let array_root = root.join("array-precedence");
    write(
        &array_root,
        "tsconfig.first.json",
        r#"{
            "compilerOptions": {
                "stripInternal": false,
                "moduleResolution": "bundler",
                "allowImportingTsExtensions": true
            }
        }"#,
    );
    write(
        &array_root,
        "tsconfig.second.json",
        r#"{
            "compilerOptions": {
                "stripInternal": true,
                "moduleResolution": "nodenext",
                "module": "nodenext"
            }
        }"#,
    );
    write(&array_root, "tsconfig.json", r#"{ "extends": ["./tsconfig.first.json", "./tsconfig.second.json"] }"#);

    let (array_loaded, _array_resolver) = load_tsconfig(&array_root.join("tsconfig.json")).unwrap();
    assert_eq!(array_loaded.strip_internal, Some(true));
    assert_eq!(array_loaded.module_resolution.as_deref(), Some("nodenext"));
    assert_eq!(array_loaded.module.as_deref(), Some("nodenext"));
    assert_eq!(array_loaded.allow_importing_ts_extensions, Some(true));
}

#[test]
fn tsconfig_extends_replaces_include_and_configdir() {
    let (_dir, root) = temp_root();
    write(
        &root,
        "configs/base.json",
        r#"{
            "compilerOptions": {
                "outDir": "${configDir}/src/compiled",
                "rootDir": "${configDir}/src",
                "noEmit": true,
                "skipLibCheck": true
            },
            "include": ["${configDir}/src/**/*"]
        }"#,
    );

    // Extending config overrides `include`, replacing the base list rather than merging.
    let replaces_root = root.join("packages/replaces");
    write(
        &replaces_root,
        "tsconfig.json",
        r#"{
            "extends": "../../configs/base.json",
            "include": ["src/public/**/*"]
        }"#,
    );
    write(&replaces_root, "src/public/api.ts", "export const PublicApi = 1;\n");
    write(&replaces_root, "src/private/secret.ts", "export const Secret = 2;\n");
    write(&replaces_root, "src/compiled/out.ts", "export const Compiled = 3;\n");

    let (replaces_ts, _replaces_resolver) = load_tsconfig(&replaces_root.join("tsconfig.json")).unwrap();
    assert_eq!(replaces_ts.out_dir, Some(replaces_root.join("src/compiled")));
    assert_eq!(replaces_ts.root_dir, Some(replaces_root.join("src")));
    assert!(replaces_ts.includes_file(&replaces_root.join("src/public/api.ts")));
    assert!(!replaces_ts.includes_file(&replaces_root.join("src/private/secret.ts")));
    assert!(!replaces_ts.includes_file(&replaces_root.join("src/compiled/out.ts")));

    let session = Session::new();
    let replaces_plan = session.plan_project(&replaces_root, None, None, &no_header()).unwrap();
    assert_eq!(replaces_plan.entries[0].content, "export { PublicApi } from \"./public/api\";\n");

    // Inherited `${configDir}` resolves to the extending config directory, and `outDir` is excluded by default.
    let inherited_root = root.join("packages/inherited");
    write(&inherited_root, "tsconfig.json", r#"{ "extends": "../../configs/base.json" }"#);
    write(&inherited_root, "src/keep.ts", "export const Keep = 1;\n");
    write(&inherited_root, "src/compiled/emitted.ts", "export const Emitted = 2;\n");
    write(&root, "configs/src/wrong.ts", "export const Wrong = 3;\n");

    let (inherited_ts, _inherited_resolver) = load_tsconfig(&inherited_root.join("tsconfig.json")).unwrap();
    assert_eq!(inherited_ts.out_dir, Some(inherited_root.join("src/compiled")));
    assert!(inherited_ts.includes_file(&inherited_root.join("src/keep.ts")));
    assert!(!inherited_ts.includes_file(&inherited_root.join("src/compiled/emitted.ts")));
    assert!(!inherited_ts.includes_file(&root.join("configs/src/wrong.ts")));

    let inherited_plan = session.plan_project(&inherited_root, None, None, &no_header()).unwrap();
    assert_eq!(inherited_plan.entries[0].content, "export { Keep } from \"./keep\";\n");
    let _written = session.generate_project(&inherited_plan, false).unwrap();
    assert_tsc_no_emit(&inherited_root);
}

fn verify_specifier_fixture(
    root: &Utf8Path,
    package_json: &str,
    tsconfig_json: &str,
    expected_ext: ResolvedExtension,
    expected_barrel: &str,
) {
    write(root, "package.json", package_json);
    write(root, "tsconfig.json", tsconfig_json);
    write(root, "src/button.ts", "export const Button = 1;\nexport type ButtonProps = { label: string };\n");

    let session = Session::new();
    let plan = session.plan_project(root, None, None, &no_header()).unwrap();
    assert_eq!(plan.settings.specifier_extension.value, expected_ext);
    assert_eq!(plan.entries[0].content, expected_barrel);
    let _written = session.generate_project(&plan, false).unwrap();
    assert_tsc_no_emit(root);
}

#[test]
fn tsconfig_nodenext_esm_and_cjs_and_bundler_oracle() {
    let (_dir, root) = temp_root();

    let nodenext_tsconfig = r#"{
        "compilerOptions": {
            "module": "nodenext",
            "moduleResolution": "nodenext",
            "strict": true,
            "noEmit": true,
            "skipLibCheck": true
        },
        "include": ["src/**/*"]
    }"#;

    // 1. nodenext + type: module -> .js extensions
    verify_specifier_fixture(
        &root.join("nodenext-esm"),
        r#"{ "name": "nodenext-esm", "type": "module" }"#,
        nodenext_tsconfig,
        ResolvedExtension::Js,
        "export { Button } from \"./button.js\";\nexport type { ButtonProps } from \"./button.js\";\n",
    );

    // 2. nodenext + type: commonjs -> extensionless
    verify_specifier_fixture(
        &root.join("nodenext-cjs"),
        r#"{ "name": "nodenext-cjs", "type": "commonjs" }"#,
        nodenext_tsconfig,
        ResolvedExtension::None,
        "export { Button } from \"./button\";\nexport type { ButtonProps } from \"./button\";\n",
    );

    // 3. bundler -> extensionless
    verify_specifier_fixture(
        &root.join("bundler"),
        r#"{ "name": "bundler-lib", "type": "module" }"#,
        r#"{
            "compilerOptions": {
                "module": "esnext",
                "moduleResolution": "bundler",
                "strict": true,
                "noEmit": true,
                "skipLibCheck": true
            },
            "include": ["src/**/*"]
        }"#,
        ResolvedExtension::None,
        "export { Button } from \"./button\";\nexport type { ButtonProps } from \"./button\";\n",
    );

    // 4. nodenext + type: module + directory-modules -> ./icons/payments/index.js
    let dir_mods_root = root.join("nodenext-dir-modules");
    write(&dir_mods_root, "package.json", r#"{ "name": "nodenext-dir-mods", "type": "module" }"#);
    write(&dir_mods_root, "tsconfig.json", nodenext_tsconfig);
    write(&dir_mods_root, "firkin.toml", "header = false\n\n[entry.index]\ndepth = \"directory-modules\"\n");
    write(&dir_mods_root, "src/button.ts", "export const Button = 1;\n");
    write(&dir_mods_root, "src/icons/payments/index.ts", "export const PaypalIcon = \"paypal\";\n");
    write(&dir_mods_root, "src/icons/payments/internal.ts", "export const Hidden = 2;\n");

    let session = Session::new();
    let plan = session.plan_project(&dir_mods_root, None, None, &CliOverrides::default()).unwrap();
    assert_eq!(plan.settings.specifier_extension.value, ResolvedExtension::Js);
    assert_eq!(
        plan.entries[0].content,
        "export { Button } from \"./button.js\";\n\
         export { PaypalIcon } from \"./icons/payments/index.js\";\n"
    );
    let _written = session.generate_project(&plan, false).unwrap();
    assert_tsc_no_emit(&dir_mods_root);
}

fn assert_file_set_matches_oracle(project_dir: &Utf8Path, all_rel_files: &[&str], expected_rel: &[&str]) {
    let (loaded, _resolver) = load_tsconfig(&project_dir.join("tsconfig.json")).unwrap();
    let firkin_set: BTreeSet<Utf8PathBuf> =
        all_rel_files.iter().map(|rel| project_dir.join(rel)).filter(|abs| loaded.includes_file(abs)).collect();
    let expected_set: BTreeSet<Utf8PathBuf> = expected_rel.iter().map(|rel| project_dir.join(rel)).collect();
    assert_eq!(firkin_set, expected_set);

    if let Some(tsc) = find_tsc() {
        let tsc_set = collect_tsc_project_files(&tsc, project_dir);
        assert_eq!(firkin_set, tsc_set);
    }
}

#[test]
fn tsconfig_file_set_matches_tsc_list_files_only() {
    let (_dir, root) = temp_root();

    // Explicit include, exclude, and files (where files beats exclude).
    let explicit_root = root.join("include-exclude-files");
    write(
        &explicit_root,
        "tsconfig.json",
        r#"{
            "compilerOptions": { "noEmit": true, "skipLibCheck": true },
            "files": ["src/excluded/forced.ts"],
            "include": ["src/**/*", "extra/*.ts"],
            "exclude": ["src/excluded/**/*", "**/*.ignore.ts"]
        }"#,
    );
    let explicit_files = [
        "src/keep.ts",
        "src/nested/deep.ts",
        "src/excluded/drop.ts",
        "src/excluded/forced.ts",
        "src/skip.ignore.ts",
        "extra/top.ts",
        "extra/nested/nope.ts",
        "outside/other.ts",
    ];
    for rel in explicit_files {
        write(&explicit_root, rel, "export const marker = 1;\n");
    }
    assert_file_set_matches_oracle(
        &explicit_root,
        &explicit_files,
        &["src/keep.ts", "src/nested/deep.ts", "src/excluded/forced.ts", "extra/top.ts"],
    );

    // Default exclusions exclude outDir and node_modules when exclude is omitted.
    let outdir_root = root.join("outdir-default-exclude");
    write(
        &outdir_root,
        "tsconfig.json",
        r#"{
            "compilerOptions": { "outDir": "build-out", "noEmit": true, "skipLibCheck": true },
            "include": ["**/*"]
        }"#,
    );
    let outdir_files = ["src/a.ts", "build-out/a.ts", "node_modules/pkg/index.ts"];
    for rel in outdir_files {
        write(&outdir_root, rel, "export const marker = 1;\n");
    }
    assert_file_set_matches_oracle(&outdir_root, &outdir_files, &["src/a.ts"]);

    // An include entry is a directory only when its last segment has no `.`, `*` or `?`.
    let wildcard_root = root.join("include-wildcard-last-segment");
    write(
        &wildcard_root,
        "tsconfig.json",
        r#"{
            "compilerOptions": { "noEmit": true, "skipLibCheck": true },
            "include": ["src/*", "packages/*", "**/.generated", "lib"],
            "exclude": ["packages/ignored/*"]
        }"#,
    );
    let wildcard_files = [
        "src/a.ts",
        "src/sub/b.ts",
        "packages/top.ts",
        "packages/core/src/index.ts",
        "packages/ignored/x.ts",
        "deep/.generated/types.ts",
        "lib/x.ts",
        "lib/deep/y.ts",
    ];
    for rel in wildcard_files {
        write(&wildcard_root, rel, "export const marker = 1;\n");
    }
    assert_file_set_matches_oracle(
        &wildcard_root,
        &wildcard_files,
        &["src/a.ts", "packages/top.ts", "lib/x.ts", "lib/deep/y.ts"],
    );

    // An exclude entry also excludes everything beneath it, even when its last segment ends in a TS extension.
    let ext_dir_root = root.join("exclude-extension-named-directory");
    write(
        &ext_dir_root,
        "tsconfig.json",
        r#"{
            "compilerOptions": { "noEmit": true, "skipLibCheck": true },
            "include": ["src"],
            "exclude": ["src/foo.ts", "src/gen.d.ts"]
        }"#,
    );
    let ext_dir_files = ["src/keep.ts", "src/foo.ts/bar.ts", "src/gen.d.ts/x.ts"];
    for rel in ext_dir_files {
        write(&ext_dir_root, rel, "export const marker = 1;\n");
    }
    assert_file_set_matches_oracle(&ext_dir_root, &ext_dir_files, &["src/keep.ts"]);
}

#[test]
fn tsconfig_show_config_matches_derived_fields() {
    let (_dir, root) = temp_root();
    write(
        &root,
        "tsconfig.base.json",
        r#"{
            "compilerOptions": {
                "stripInternal": true,
                "module": "nodenext",
                "moduleResolution": "nodenext",
                "outDir": "./dist/base",
                "skipLibCheck": true
            }
        }"#,
    );
    write(
        &root,
        "tsconfig.json",
        r#"{
            "extends": "./tsconfig.base.json",
            "compilerOptions": {
                "outDir": "./dist/app"
            },
            "include": ["src/**/*"]
        }"#,
    );
    write(&root, "src/index.ts", "export const version = 1;\n");

    let (loaded, _resolver) = load_tsconfig(&root.join("tsconfig.json")).unwrap();
    assert_eq!(loaded.strip_internal, Some(true));
    assert_eq!(loaded.module_resolution.as_deref(), Some("nodenext"));
    assert_eq!(loaded.module.as_deref(), Some("nodenext"));
    assert_eq!(loaded.out_dir, Some(root.join("dist/app")));

    let Some(tsc) = find_tsc() else {
        return;
    };
    let stdout = run_tsc(&tsc, &root, &["--showConfig", "-p", "tsconfig.json"]);
    let config: JsonValue = serde_json::from_str(&stdout).unwrap();
    let opts = config.get("compilerOptions").and_then(JsonValue::as_object).unwrap();

    assert_eq!(opts.get("stripInternal").and_then(JsonValue::as_bool), loaded.strip_internal);

    let tsc_mr = opts.get("moduleResolution").and_then(JsonValue::as_str).unwrap();
    let firkin_mr = loaded.module_resolution.as_deref().unwrap();
    assert!(tsc_mr.eq_ignore_ascii_case(firkin_mr), "moduleResolution mismatch: tsc={tsc_mr} firkin={firkin_mr}");

    let tsc_mod = opts.get("module").and_then(JsonValue::as_str).unwrap();
    let firkin_mod = loaded.module.as_deref().unwrap();
    assert!(tsc_mod.eq_ignore_ascii_case(firkin_mod), "module mismatch: tsc={tsc_mod} firkin={firkin_mod}");

    let tsc_out_raw = opts.get("outDir").and_then(JsonValue::as_str).unwrap();
    let tsc_out = resolve_and_normalize(&loaded.directory, Utf8Path::new(tsc_out_raw));
    assert_eq!(Some(tsc_out), loaded.out_dir);
}

#[test]
fn paths_alias_star_reexport_and_bare_specifier_warning() {
    let (_dir, root) = temp_root();

    // Alias star re-export resolves through tsconfig paths and passes tsc --noEmit.
    let alias_root = root.join("alias-star");
    write(
        &alias_root,
        "tsconfig.json",
        r#"{
            "compilerOptions": {
                "paths": {
                    "@/shared": ["./shared/index.ts"]
                },
                "strict": true,
                "noEmit": true,
                "skipLibCheck": true
            },
            "include": ["src/**/*"]
        }"#,
    );
    write(
        &alias_root,
        "shared/index.ts",
        "export const sharedValue = 42;\nexport type SharedConfig = { enabled: boolean };\n",
    );
    write(&alias_root, "src/facade.ts", "export * from \"@/shared\";\nexport const localValue = 1;\n");

    let session = Session::new();
    let alias_plan = session.plan_project(&alias_root, None, None, &no_header()).unwrap();
    assert_eq!(alias_plan.entries[0].diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        alias_plan.entries[0].content,
        "export { localValue, sharedValue } from \"./facade\";\n\
         export type { SharedConfig } from \"./facade\";\n"
    );
    let _written = session.generate_project(&alias_plan, false).unwrap();
    assert_tsc_no_emit(&alias_root);

    // Unresolvable bare specifier emits a star.unresolved warning instead of silent empty output.
    let bare_root = root.join("bare-star");
    write(&bare_root, "tsconfig.json", r#"{ "include": ["src/**/*"] }"#);
    write(&bare_root, "src/external.ts", "export * from \"pkg\";\nexport const wrapper = \"ok\";\n");

    let bare_plan = session.plan_project(&bare_root, None, None, &no_header()).unwrap();
    assert_eq!(bare_plan.entries[0].content, "export { wrapper } from \"./external\";\n");
    assert_eq!(bare_plan.entries[0].diagnostics.len(), 1);
    assert_eq!(bare_plan.entries[0].diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(bare_plan.entries[0].diagnostics[0].code, "star.unresolved");
    assert_eq!(bare_plan.entries[0].diagnostics[0].file, Some(bare_root.join("src/external.ts")));
    assert_eq!(bare_plan.entries[0].diagnostics[0].fields.get("specifier").map(String::as_str), Some("pkg"));
}

fn setup_moon_monorepo(root: &Utf8Path) {
    write(root, ".moon/workspace.yml", "projects:\n  - \"packages/*\"\n");
    write(root, "firkin.toml", "[defaults]\nheader = false\n");

    // 1. Shared types package
    write(root, "packages/shared-types/package.json", r#"{ "name": "@acme/shared-types", "main": "dist/index.js" }"#);
    write(root, "packages/shared-types/tsconfig.json", r#"{ "include": ["src/**/*"] }"#);
    write(
        root,
        "packages/shared-types/src/ids.ts",
        "export type EntityId = string;\nexport interface Timestamped { createdAt: number }\n",
    );
    write(root, "packages/shared-types/src/roles.ts", "export enum Role { Admin = \"admin\", User = \"user\" }\n");

    // 2. Core package referencing shared types via paths
    write(root, "packages/core/package.json", r#"{ "name": "@acme/core", "main": "dist/index.js" }"#);
    write(
        root,
        "packages/core/tsconfig.json",
        r#"{
            "compilerOptions": {
                "paths": {
                    "@acme/shared-types": ["../shared-types/src/ids.ts"]
                }
            },
            "include": ["src/**/*"]
        }"#,
    );
    write(
        root,
        "packages/core/src/client.ts",
        "import type { EntityId } from \"@acme/shared-types\";\nexport function createClient(id: EntityId) { return id; }\n",
    );
    write(root, "packages/core/src/reexport.ts", "export * from \"@acme/shared-types\";\n");

    // 3. UI package with two entries (index and server)
    write(root, "packages/ui/package.json", r#"{ "name": "@acme/ui", "main": "dist/index.js" }"#);
    write(root, "packages/ui/tsconfig.json", r#"{ "include": ["src/**/*"] }"#);
    write(root, "packages/ui/firkin.toml", "[entries]\nindex = \"src/index.ts\"\nserver = \"src/server/index.ts\"\n");
    write(root, "packages/ui/src/button.ts", "export const Button = \"button\";\n");
    write(root, "packages/ui/src/server/render.ts", "export const renderToString = () => \"\";\n");
    write(root, "packages/ui/src/server/types.ts", "export interface RenderOptions { ssr: boolean }\n");
}

#[test]
fn monorepo_moon_three_projects_and_multi_entry() {
    let (_dir, root) = temp_root();
    setup_moon_monorepo(&root);

    let ws_auto = should_auto_workspace(&root).unwrap();
    assert_eq!(ws_auto.kind, WorkspaceKind::Moon);
    assert_eq!(ws_auto.root, root);
    assert_eq!(ws_auto.marker_path, root.join(".moon/workspace.yml"));

    let ws_found = find_workspace_root(&root.join("packages/ui/src")).unwrap();
    assert_eq!(ws_found, ws_auto);

    let discovered = discover_projects(&root, true).unwrap();
    assert_eq!(
        discovered.projects,
        vec![root.join("packages/core"), root.join("packages/shared-types"), root.join("packages/ui")]
    );
    assert_eq!(discovered.skipped_disabled, 0);
    assert_eq!(discovered.skipped_non_library, 0);

    let ws_cfg_path = root.join("firkin.toml");
    let ws_toml = load_firkin_toml(&ws_cfg_path).unwrap().unwrap();
    let defaults = ws_toml.defaults.as_ref().unwrap();
    let ws_defaults = Some((ws_cfg_path.as_path(), defaults));

    let pool_one = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let plans_one = pool_one
        .install(|| Session::new().plan_workspace(&discovered.projects, ws_defaults, &CliOverrides::default()))
        .unwrap();

    let n_threads = std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get).max(2);
    let pool_many = rayon::ThreadPoolBuilder::new().num_threads(n_threads).build().unwrap();
    let plans_many = pool_many
        .install(|| Session::new().plan_workspace(&discovered.projects, ws_defaults, &CliOverrides::default()))
        .unwrap();

    assert_eq!(plans_one, plans_many);
    assert_eq!(plans_one.len(), 3);

    // packages/core: cross-package `export * from "@acme/shared-types"` is not followed (`follow = "never"`).
    assert_eq!(plans_one[0].project_root, root.join("packages/core"));
    assert_eq!(plans_one[0].entries.len(), 1);
    assert_eq!(plans_one[0].entries[0].content, "export { createClient } from \"./client\";\n");
    assert!(
        plans_one[0].entries[0].diagnostics.iter().any(|d| d.code == "star.unresolved"
            && d.fields.get("specifier").map(String::as_str) == Some("@acme/shared-types")),
        "expected star.unresolved for cross-package export *, got: {:?}",
        plans_one[0].entries[0].diagnostics
    );

    // packages/shared-types
    assert_eq!(plans_one[1].project_root, root.join("packages/shared-types"));
    assert_eq!(plans_one[1].entries.len(), 1);
    assert_eq!(
        plans_one[1].entries[0].content,
        "export type { EntityId, Timestamped } from \"./ids\";\n\
         export { Role } from \"./roles\";\n"
    );

    // packages/ui (2 entries with peer boundary isolation)
    assert_eq!(plans_one[2].project_root, root.join("packages/ui"));
    assert_eq!(plans_one[2].entries.len(), 2);
    assert_eq!(plans_one[2].entries[0].name, "index");
    assert_eq!(plans_one[2].entries[0].content, "export { Button } from \"./button\";\n");
    assert_eq!(plans_one[2].entries[1].name, "server");
    assert_eq!(
        plans_one[2].entries[1].content,
        "export { renderToString } from \"./render\";\n\
         export type { RenderOptions } from \"./types\";\n"
    );
}

#[test]
fn oracle_modifier_format_with_verbatim_module_syntax() {
    let (_dir, root) = temp_root();
    write(
        &root,
        "tsconfig.json",
        r#"{
            "compilerOptions": {
                "module": "esnext",
                "moduleResolution": "bundler",
                "verbatimModuleSyntax": true,
                "strict": true,
                "noEmit": true,
                "skipLibCheck": true
            },
            "include": ["src/**/*"]
        }"#,
    );
    write(
        &root,
        "src/widget.ts",
        "export interface WidgetProps { id: string }\nexport type Size = \"sm\" | \"lg\";\nexport const Widget = (p: WidgetProps) => p.id;\n",
    );

    let session = Session::new();
    let cli = CliOverrides { type_format: Some(TypeFormat::Modifier), ..no_header() };
    let plan = session.plan_project(&root, None, None, &cli).unwrap();
    assert_eq!(plan.entries[0].content, "export { type Size, Widget, type WidgetProps } from \"./widget\";\n");

    let _written = session.generate_project(&plan, false).unwrap();
    assert_tsc_no_emit(&root);
}

#[test]
fn oracle_mts_and_cts_under_nodenext() {
    let (_dir, root) = temp_root();
    write(&root, "package.json", r#"{ "name": "mixed-ext", "type": "module" }"#);
    write(
        &root,
        "tsconfig.json",
        r#"{
            "compilerOptions": {
                "module": "nodenext",
                "moduleResolution": "nodenext",
                "strict": true,
                "noEmit": true,
                "skipLibCheck": true
            },
            "include": ["src/**/*"]
        }"#,
    );
    write(&root, "src/esm.mts", "export const esmVal = 1;\nexport type EsmType = number;\n");
    write(&root, "src/cjs.cts", "export const cjsVal = 2;\nexport type CjsType = string;\n");

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &no_header()).unwrap();
    assert_eq!(plan.settings.specifier_extension.value, ResolvedExtension::Js);
    assert_eq!(
        plan.entries[0].content,
        "export { cjsVal } from \"./cjs.cjs\";\n\
         export type { CjsType } from \"./cjs.cjs\";\n\
         export { esmVal } from \"./esm.mjs\";\n\
         export type { EsmType } from \"./esm.mjs\";\n"
    );

    let _written = session.generate_project(&plan, false).unwrap();
    assert_tsc_no_emit(&root);
}

#[test]
fn oracle_strip_internal_syntax_parity_with_tsc_declaration_emit() {
    let (_dir, root) = temp_root();
    write(
        &root,
        "tsconfig.json",
        r#"{
            "compilerOptions": {
                "module": "esnext",
                "moduleResolution": "bundler",
                "declaration": true,
                "emitDeclarationOnly": true,
                "rootDir": "src",
                "outDir": "dist",
                "stripInternal": true,
                "strict": true,
                "skipLibCheck": true
            },
            "include": ["src/**/*"]
        }"#,
    );
    write(
        &root,
        "src/api.ts",
        r"
/** @internal */
// lint suppression comment between JSDoc and declaration
export const stackedHidden = 1;

/** Mentions `@internal` in prose; must remain public. */
export const prosePublic = 2;

/** @internal */
export function overloadedHidden(x: string): string;
/** @internal */
export function overloadedHidden(x: number): number;
export function overloadedHidden(x: string | number) { return x; }

/** @internal */
const localSecret = 3;
const localPublic = 4;
export { localSecret, localPublic };
",
    );

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &no_header()).unwrap();
    assert!(plan.settings.strip_internal.value);
    assert_eq!(plan.entries[0].content, "export { localPublic, prosePublic } from \"./api\";\n");

    let _written = session.generate_project(&plan, false).unwrap();
    if let Some(tsc) = find_tsc() {
        let _stdout = run_tsc(&tsc, &root, &["-p", "tsconfig.json"]);
        let emitted_dts = std::fs::read_to_string(root.join("dist/index.d.ts")).unwrap();
        assert!(emitted_dts.contains("localPublic"));
        assert!(emitted_dts.contains("prosePublic"));
        assert!(!emitted_dts.contains("stackedHidden"));
        assert!(!emitted_dts.contains("overloadedHidden"));
        assert!(!emitted_dts.contains("localSecret"));
    }
}

#[test]
fn oracle_string_literal_export_names_and_uninstantiated_namespaces_and_index_disambiguation() {
    let (_dir, root) = temp_root();
    write(
        &root,
        "tsconfig.json",
        r#"{
            "compilerOptions": {
                "module": "esnext",
                "moduleResolution": "bundler",
                "verbatimModuleSyntax": true,
                "strict": true,
                "noEmit": true,
                "skipLibCheck": true
            },
            "include": ["src/**/*"]
        }"#,
    );
    write(&root, "src/weird.ts", "const h = 1;\nexport { h as \"foo-bar\" };\n");
    write(
        &root,
        "src/ns.ts",
        "export namespace TypeOnlyNs { export type Id = string; }\n\
         export namespace MergedNs { export type Opts = { flag: boolean }; }\n\
         export const MergedNs = { flag: true };\n",
    );
    write(&root, "src/foo.ts", "export const fromFooFile = 1;\n");
    write(&root, "src/foo/index.ts", "export const fromFooIndex = 2;\n");

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &no_header()).unwrap();
    assert_eq!(
        plan.entries[0].content,
        "export { fromFooFile } from \"./foo\";\n\
         export { fromFooIndex } from \"./foo/index\";\n\
         export { MergedNs } from \"./ns\";\n\
         export type { TypeOnlyNs } from \"./ns\";\n\
         export { \"foo-bar\" } from \"./weird\";\n"
    );

    let _written = session.generate_project(&plan, false).unwrap();
    assert_tsc_no_emit(&root);
}

#[test]
fn star_chain_deep_fixture_exports_the_last_link_and_parses_each_file_once() {
    const LINKS: usize = 2_000;
    let (_dir, root) = temp_root();
    write(
        &root,
        "tsconfig.json",
        r#"{ "compilerOptions": { "strict": true, "noEmit": true, "skipLibCheck": true }, "include": ["src"] }"#,
    );
    // Only the head is scanned; the 2,000 links live outside the entry and are reached through `export *` alone.
    write(&root, "src/head.ts", "export * from \"../chain/c0000\";\n");
    for i in 0..LINKS {
        let body = if i + 1 < LINKS {
            format!("export * from \"./c{:04}\";\n", i + 1)
        } else {
            "export const last = 1;\nexport type Last = number;\n".to_owned()
        };
        write(&root, &format!("chain/c{i:04}.ts"), &body);
    }

    let session = Session::new();
    let baseline = session.stats();
    let plan = session.plan_project(&root, None, None, &no_header()).unwrap();
    let stats = session.stats_since(&baseline);
    assert_eq!(plan.entries[0].diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(plan.entries[0].content, "export { last } from \"./head\";\nexport type { Last } from \"./head\";\n");
    assert_eq!((stats.files_scanned, stats.files_parsed), (1, LINKS + 1));

    let _written = session.generate_project(&plan, false).unwrap();
    assert_tsc_no_emit(&root);
}

#[test]
fn tsconfig_extends_too_deep_fixture_is_an_extends_depth_error_not_an_abort() {
    let (_dir, root) = temp_root();
    // `tsconfig.json` plus 64 bases: 65 configs on one chain.
    write(&root, "tsconfig.json", r#"{ "extends": "./configs/c00.json", "include": ["src"] }"#);
    for i in 0..64 {
        let body = if i + 1 < 64 { format!(r#"{{ "extends": "./c{:02}.json" }}"#, i + 1) } else { "{}".to_owned() };
        write(&root, &format!("configs/c{i:02}.json"), &body);
    }
    write(&root, "src/a.ts", "export const a = 1;\n");

    let err = Session::new().plan_project(&root, None, None, &no_header()).unwrap_err();
    assert_eq!(err.code(), "firkin::tsconfig::extends_depth");
    assert_eq!(
        err.to_string(),
        format!("tsconfig `extends` chain from {} is deeper than 64 configs", root.join("tsconfig.json"))
    );

    // One base fewer is 64 configs, which loads, and `tsc` agrees the chain is valid.
    write(&root, "configs/c62.json", "{}");
    let plan = Session::new().plan_project(&root, None, None, &no_header()).unwrap();
    assert_eq!(plan.entries[0].content, "export { a } from \"./a\";\n");
    assert_tsc_no_emit(&root);
}

#[test]
fn export_intent_defaults_publish_only_the_declared_api_and_compile() {
    let (_dir, root) = temp_root();
    write(
        &root,
        "package.json",
        r#"{
  "name": "@acme/intent",
  "sideEffects": false,
  "exports": {
    ".": "./dist/index.js",
    "./hash": "./dist/hash.js",
    "./forms": "./dist/forms/index.js"
  }
}"#,
    );
    write(
        &root,
        "tsconfig.json",
        r#"{ "compilerOptions": { "strict": true, "noEmit": true, "skipLibCheck": true, "outDir": "dist", "rootDir": "src" } }"#,
    );
    write(&root, "firkin.toml", "header = false\nomit = [\"legacy\", \"typo\"]\n");
    write(&root, "src/hash.ts", "export function hash(): number { return 1; }\n");
    write(&root, "src/array/chunk.ts", "export function chunk(): number[] { return []; }\n");
    write(
        &root,
        "src/compat.ts",
        "export { chunk } from \"./array/chunk\";\nexport function legacy(): void {}\nexport default function compat(): void {}\n",
    );
    write(&root, "src/flags.ts", "export const flag = 1;\n/** @internal */\nexport const hidden = 2;\n");
    write(&root, "src/internal/secret.ts", "export const secret = 1;\n");
    write(&root, "src/_util.ts", "export const util = 1;\n");
    write(&root, "src/forms/input.ts", "export const Input = 1;\n");

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &CliOverrides::default()).unwrap();

    let entries: Vec<(&str, &str)> =
        plan.entries.iter().map(|entry| (entry.name.as_str(), entry.content.as_str())).collect();
    assert_eq!(
        entries,
        vec![
            ("forms", "export { Input } from \"./input\";\n"),
            (
                "index",
                "export { chunk } from \"./array/chunk\";\n\
                 export { flag } from \"./flags\";\n\
                 export { hash } from \"./hash\";\n"
            ),
        ]
    );
    let index = &plan.entries[1];
    assert_eq!(
        index.omitted_exports,
        std::collections::BTreeMap::from([
            (firkin::types::OmitReason::DefaultExport, 1),
            (firkin::types::OmitReason::Internal, 1),
            (firkin::types::OmitReason::Configured, 1),
        ])
    );
    assert_eq!(index.excluded_counts.get(&firkin::types::ExcludeReason::ConventionInternal), Some(&2));
    assert_eq!(index.diagnostics, Vec::<Diagnostic>::new());

    let project_diags: Vec<(DiagnosticLevel, &str, Option<&str>)> = plan
        .diagnostics
        .iter()
        .filter(|diag| diag.code != "derived.specifier-extension")
        .map(|diag| {
            (diag.level, diag.code.as_str(), diag.fields.get("name").or(diag.fields.get("entry")).map(String::as_str))
        })
        .collect();
    assert_eq!(
        project_diags,
        vec![
            (DiagnosticLevel::Warn, "config.unmatched-omit", Some("typo")),
            (DiagnosticLevel::Info, "entries.module-target", Some("hash")),
        ]
    );

    let _written = session.generate_project(&plan, false).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("src/hash.ts")).unwrap(),
        "export function hash(): number { return 1; }\n"
    );
    assert_tsc_no_emit(&root);
}

/// Runs tsc where it must fail and returns its stdout, which carries the diagnostics.
fn run_tsc_failing(tsc: &Path, project_dir: &Utf8Path, args: &[&str]) -> String {
    let output =
        Command::new(tsc).args(args).current_dir(project_dir.as_std_path()).stdin(Stdio::null()).output().unwrap();
    assert!(!output.status.success(), "tsc {args:?} passed in {project_dir}, expected it to fail");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

const ISOLATED_BARREL_CHECK: [&str; 4] = ["--noEmit", "--isolatedModules", "-p", "tsconfig.isolated.json"];

#[test]
fn type_reexport_identity_golden_passes_tsc_under_isolated_modules() {
    let Some(tsc) = find_tsc() else {
        return;
    };
    let (_dir, root) = common::copy_fixture("type-reexport-identity");
    let golden = std::fs::read_to_string(root.join("expected/index.ts")).unwrap();

    // The fixture's own sources type-check; only the barrel is held to `isolatedModules`, because `facade.ts`
    // re-exports a type without `type`, which is legal in a project that does not set it.
    write(&root, "src/index.ts", &golden);
    let _project = run_tsc(&tsc, &root, &["--noEmit", "-p", "tsconfig.json"]);
    let _isolated = run_tsc(&tsc, &root, &ISOLATED_BARREL_CHECK);

    // Taking `Shape` from the re-exporting file, as a first-file-wins barrel does, pulls `facade.ts` into the program.
    // Even `export type` from there fails, so the barrel must name the declaring file.
    for naive in ["export { Shape } from \"./facade\";\n", "export type { Shape } from \"./facade\";\n"] {
        write(&root, "src/index.ts", naive);
        let mut errors: Vec<String> =
            run_tsc_failing(&tsc, &root, &ISOLATED_BARREL_CHECK).lines().map(str::to_owned).collect();
        let mut expected = vec![
            "src/facade.ts(3,10): error TS1205: Re-exporting a type when 'isolatedModules' is enabled requires using \
             'export type'."
                .to_owned(),
        ];
        if naive.starts_with("export {") {
            expected.push(
                "src/index.ts(1,10): error TS1205: Re-exporting a type when 'isolatedModules' is enabled requires \
                 using 'export type'."
                    .to_owned(),
            );
        }
        errors.sort();
        assert_eq!(errors, expected, "barrel: {naive}");
    }

    // tsc cannot arbitrate the ambiguous star: after the `@ts-expect-error` in `hub.ts` it resolves `color` to the first
    // star, so re-exporting it from `hub` type-checks. Leaving it out is asserted by the pipeline test instead.
    write(&root, "src/index.ts", "export { color } from \"./hub\";\n");
    let _ambiguous = run_tsc(&tsc, &root, &ISOLATED_BARREL_CHECK);
}

#[test]
fn type_reexport_kind_barrel_passes_tsc_under_isolated_modules() {
    let Some(tsc) = find_tsc() else {
        return;
    };
    let (_dir, root) = common::copy_fixture("type-reexport-kind");
    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &no_header()).unwrap();
    let barrel = &plan.entries[0];
    assert_eq!(barrel.output_path, root.join("src/index.ts"));
    write(&root, "src/index.ts", &barrel.content);
    let _project = run_tsc(&tsc, &root, &["--noEmit", "-p", "tsconfig.json"]);

    // The intermediate files re-export types without `type`, which `isolatedModules` rejects in them; the barrel
    // itself must add no error.
    let mut errors: Vec<String> =
        run_tsc_failing(&tsc, &root, &ISOLATED_BARREL_CHECK).lines().map(str::to_owned).collect();
    errors.sort();
    let ts1205 = "error TS1205: Re-exporting a type when 'isolatedModules' is enabled requires using 'export type'.";
    let intermediates = [
        "src/facade.ts(2,10)",
        "src/imported.ts(2,10)",
        "src/via-star.ts(1,10)",
        "src/via-typed.ts(2,10)",
        "src/via-typed.ts(2,36)",
    ];
    let expected: Vec<String> = intermediates.iter().map(|at| format!("{at}: {ts1205}")).collect();
    assert_eq!(errors, expected);

    // The same check rejects a type re-exported from an intermediate file as a value in the barrel.
    write(&root, "src/index.ts", "export { FacadeShape } from \"./facade\";\n");
    let errors: Vec<String> = run_tsc_failing(&tsc, &root, &ISOLATED_BARREL_CHECK).lines().map(str::to_owned).collect();
    assert_eq!(errors, vec![format!("src/facade.ts(2,10): {ts1205}"), format!("src/index.ts(1,10): {ts1205}")]);
}

/// Entries whose barrels re-export each other around a cycle re-export each name from the member that declares it, so
/// `tsc` accepts the barrel of the entry that declares it. `tsc` rejects the `export *` cycle the sources close through
/// `e1` and `e2` whatever those barrels say, which is what `cycle.peer-barrel-import` warns about; this pins that set.
#[test]
fn oracle_a_cycle_of_peer_barrels_typechecks() {
    let (_dir, root) = temp_root();
    write(
        &root,
        "tsconfig.json",
        r#"{
            "compilerOptions": { "module": "esnext", "moduleResolution": "bundler", "strict": true, "noEmit": true },
            "include": ["src/**/*"]
        }"#,
    );
    write(&root, "src/e0/f0.ts", "export * from \"../e2\";\n");
    write(&root, "src/e0/f1.ts", "export const z = 3;\n");
    write(&root, "src/e0/sub/s1.ts", "export * from \"../../e1\";\n");
    write(&root, "src/e1/f1.ts", "export * from \"../e0\";\nexport * from \"./sub/s1\";\n");
    write(&root, "src/e1/sub/s1.ts", "export * from \"../../e2\";\n");
    write(&root, "src/e2/sub/s1.ts", "export * from \"../../e1\";\n");
    let entries = [("e0", "src/e0/index.ts"), ("e1", "src/e1/index.ts"), ("e2", "src/e2/index.ts")]
        .into_iter()
        .map(|(name, path)| (name.to_owned(), path.to_owned()))
        .collect();
    let cli = CliOverrides { entries, ..no_header() };

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &cli).unwrap();
    let contents: Vec<(&str, &str)> = plan.entries.iter().map(|e| (e.name.as_str(), e.content.as_str())).collect();
    assert_eq!(
        contents,
        vec![
            ("e0", "export { z } from \"./f1\";\n"),
            ("e1", "export { z } from \"./f1\";\n"),
            ("e2", "export { z } from \"./sub/s1\";\n"),
        ]
    );

    let _written = session.generate_project(&plan, false).unwrap();
    let Some(tsc) = find_tsc() else {
        return;
    };
    let stdout = run_tsc_failing(&tsc, &root, &["--noEmit", "-p", "tsconfig.json"]);
    let errors: Vec<String> = stdout
        .lines()
        .filter_map(|line| line.split_once(": error "))
        .map(|(at, rest)| format!("{at} {}", rest.split(':').next().unwrap_or_default()))
        .collect();
    assert_eq!(
        errors,
        vec!["src/e1/f1.ts(2,1) TS2308", "src/e1/index.ts(1,10) TS2303", "src/e2/index.ts(1,10) TS2303"],
        "{stdout}"
    );
}

/// With `follow = "workspace"`, the barrel re-exports another package's names through the local `export *` file, and
/// `tsc` resolves each name the barrel lists, as a type or a value as the barrel says.
#[test]
fn oracle_follow_workspace_barrel_typechecks() {
    let Some(tsc) = find_tsc() else {
        return;
    };
    let (_dir, root) = common::copy_fixture("follow-workspace");
    let projects = vec![root.join("packages/core"), root.join("packages/types")];
    let ws_cfg = root.join("firkin.toml");
    let ws_toml = load_firkin_toml(&ws_cfg).unwrap().unwrap();
    let defaults = ws_toml.defaults.as_ref().map(|defaults| (ws_cfg.as_path(), defaults));
    let session = Session::new();
    for plan in session.plan_workspace(&projects, defaults, &CliOverrides::default()).unwrap() {
        session.generate_project(&plan, false).unwrap();
    }
    let core = root.join("packages/core");
    assert_eq!(
        std::fs::read_to_string(core.join("src/index.ts")).unwrap(),
        std::fs::read_to_string(root.join("expected/core.ts")).unwrap()
    );
    write(
        &core,
        "src/consumer.ts",
        "import { Role, createClient, type EntityId, type Timestamped } from \"./index\";\n\
         export const used: [Role, string, EntityId, Timestamped | null] = [Role.Admin, createClient(), \"id\", null];\n",
    );
    let _stdout = run_tsc(&tsc, &core, &["--noEmit", "-p", "tsconfig.json", "--isolatedModules"]);
}
