use std::collections::BTreeMap;

use oxc_resolver::{ResolveOptions, TsconfigDiscovery, TsconfigOptions, TsconfigReferences};
use tempfile::TempDir;

use super::*;
use crate::error::FirkinError;
use crate::file_io::atomic_write;
use crate::types::{DiagnosticLevel, ExportOrigin};

struct FixtureDir {
    _temp: TempDir,
    root: Utf8PathBuf,
}

impl FixtureDir {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let root = Utf8PathBuf::from_path_buf(temp.path().to_path_buf()).unwrap();
        Self { _temp: temp, root }
    }

    fn write(&self, rel: &str, content: &str) -> (RelativePath, Utf8PathBuf) {
        let abs = self.root.join(rel);
        atomic_write(&abs, content.as_bytes()).unwrap();
        (RelativePath::new(rel), abs)
    }
}

fn export(name: &str, kind: ExportKind) -> ExportItem {
    ExportItem { name: name.to_owned(), kind, origin: None }
}

/// Names and kinds only, for tests about classification rather than binding origins.
fn kinds(items: &[ExportItem]) -> Vec<ExportItem> {
    items.iter().map(|item| export(&item.name, item.kind)).collect()
}

fn default_ctx<'a>(cache: &'a ParseCache, project_root: &'a Utf8Path) -> AnalyzeContext<'a> {
    AnalyzeContext {
        cache,
        resolver: None,
        tsconfig_key: None,
        strip_internal: false,
        cycle_policy: CyclePolicy::Warn,
        follow: FollowPolicy::Never,
        own_barrel: None,
        barrel_targets: &[],
        peer_plans: &[],
        project_root,
    }
}

fn ts_resolver(tsconfig_path: Option<&Utf8Path>) -> Resolver {
    let tsconfig = tsconfig_path.map(|path| {
        TsconfigDiscovery::Manual(TsconfigOptions {
            config_file: path.as_std_path().to_path_buf(),
            references: TsconfigReferences::Disabled,
        })
    });
    Resolver::new(ResolveOptions {
        extensions: vec![
            ".ts".to_owned(),
            ".tsx".to_owned(),
            ".mts".to_owned(),
            ".cts".to_owned(),
            ".js".to_owned(),
            ".jsx".to_owned(),
        ],
        extension_alias: vec![
            (".js".to_owned(), vec![".ts".to_owned(), ".tsx".to_owned(), ".js".to_owned()]),
            (".jsx".to_owned(), vec![".tsx".to_owned(), ".jsx".to_owned()]),
        ],
        tsconfig,
        ..ResolveOptions::default()
    })
}

#[test]
fn classifies_value_and_type_exports() {
    let dir = FixtureDir::new();
    let entry = dir.write(
        "src/mixed.ts",
        r#"
export const count = 1;
export function run() {}
export class Widget {}
export enum Status { Active = "active" }
export namespace Helpers { export const x = 1; }
export type Id = string;
export interface Props { id: Id }
type LocalType = number;
const localVal = 2;
export type { LocalType };
export { type Id as AliasId, localVal };
export default function main() {}
"#,
    );

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[entry], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(out.files.len(), 1);
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![
            export("AliasId", ExportKind::Type),
            export("Helpers", ExportKind::Value),
            export("Id", ExportKind::Type),
            export("LocalType", ExportKind::Type),
            export("Props", ExportKind::Type),
            export("Status", ExportKind::Value),
            export("Widget", ExportKind::Value),
            export("count", ExportKind::Value),
            export("default", ExportKind::Value),
            export("localVal", ExportKind::Value),
            export("run", ExportKind::Value),
        ]
    );
}

#[test]
fn merges_declarations_without_downgrading_values() {
    let dir = FixtureDir::new();
    let entry = dir.write(
        "src/merged.ts",
        r#"
export interface Box { value: number }
export const Box = { create: (value: number): Box => ({ value }) };

export const Tag = "v1";
export interface Tag { label: string }

export enum Direction { Up, Down }
export namespace Direction { export const Default = Direction.Up; }
"#,
    );

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[entry], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![
            export("Box", ExportKind::Value),
            export("Direction", ExportKind::Value),
            export("Tag", ExportKind::Value),
        ]
    );
}

#[test]
fn collapses_function_overloads_into_single_value_export() {
    let dir = FixtureDir::new();
    let entry = dir.write(
        "src/overloads.ts",
        r"
export function format(x: string): string;
export function format(x: number): string;
export function format(x: boolean): string;
export function format(x: string | number | boolean): string {
    return String(x);
}
",
    );

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[entry], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(kinds(&out.files[0].exports), vec![export("format", ExportKind::Value)]);
}

#[test]
fn extracts_all_destructured_and_multi_declarator_bindings() {
    let dir = FixtureDir::new();
    let entry = dir.write(
        "src/destructured.ts",
        r"
const source = { a: 1, b: 2, d: 3 };
const tuple = [10, 20] as const;
export const { a, b: renamed, d = 4 } = source;
export const [first, second] = tuple;
export const alpha = 1, beta = 2;
",
    );

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[entry], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![
            export("a", ExportKind::Value),
            export("alpha", ExportKind::Value),
            export("beta", ExportKind::Value),
            export("d", ExportKind::Value),
            export("first", ExportKind::Value),
            export("renamed", ExportKind::Value),
            export("second", ExportKind::Value),
        ]
    );
}

#[test]
fn handles_named_and_namespace_reexports() {
    let dir = FixtureDir::new();
    let _base = dir.write(
        "src/base.ts",
        r"
export const Base = 1;
export type BaseProps = { id: string };
export default function BaseDefault() {}
",
    );
    let facade = dir.write(
        "src/facade.ts",
        r#"
export { Base as Alias, default as RenamedDefault } from "./base";
export type { BaseProps as AliasProps } from "./base";
export * as baseNs from "./base";
export type * as baseTypeNs from "./base";
"#,
    );

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[facade], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![
            export("Alias", ExportKind::Value),
            export("AliasProps", ExportKind::Type),
            export("RenamedDefault", ExportKind::Value),
            export("baseNs", ExportKind::Value),
            export("baseTypeNs", ExportKind::Type),
        ]
    );
}

#[test]
fn follows_star_reexports_transitively_and_excludes_default() {
    let dir = FixtureDir::new();
    let _leaf = dir.write(
        "src/deep/index.ts",
        r"
export const leafVal = 42;
export type LeafType = boolean;
export default function leafDefault() {}
",
    );
    let _mid = dir.write(
        "src/mid.ts",
        r#"
export * from "./deep";
export const midVal = 1;
export default class MidDefault {}
"#,
    );
    let facade = dir.write(
        "src/facade.ts",
        r#"
export * from "./mid.js";
export const ownVal = 0;
"#,
    );

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[facade], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![
            export("LeafType", ExportKind::Type),
            export("leafVal", ExportKind::Value),
            export("midVal", ExportKind::Value),
            export("ownVal", ExportKind::Value),
        ]
    );
}

#[test]
fn star_diamond_dag_is_not_reported_as_cycle() {
    let dir = FixtureDir::new();
    let _shared = dir.write("src/shared.ts", "export const Shared = 1;\n");
    let _left = dir.write("src/left.ts", "export * from \"./shared\";\nexport const Left = 2;\n");
    let _right = dir.write("src/right.ts", "export * from \"./shared\";\nexport const Right = 3;\n");
    let top = dir.write("src/top.ts", "export * from \"./left\";\nexport * from \"./right\";\n");

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[top], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![
            export("Left", ExportKind::Value),
            export("Right", ExportKind::Value),
            export("Shared", ExportKind::Value),
        ]
    );
}

#[test]
fn export_type_star_forces_all_transitive_exports_to_type() {
    let dir = FixtureDir::new();
    let _helpers = dir.write(
        "src/helpers.ts",
        r"
export const fnA = () => 1;
export class Service {}
export type Config = { debug: boolean };
export default function ignored() {}
",
    );
    let facade = dir.write("src/types.ts", "export type * from \"./helpers\";\n");

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[facade], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![export("Config", ExportKind::Type), export("Service", ExportKind::Type), export("fnA", ExportKind::Type),]
    );
}

#[test]
fn strips_internal_exports_across_lf_crlf_indentation_and_ignores_distant_comments() {
    let dir = FixtureDir::new();
    let _secret = dir.write("src/secret.ts", "export const SecretStar = 1;\n");
    let _other = dir.write("src/other.ts", "export const OtherA = 1;\nexport const OtherB = 2;\n");
    let content = concat!(
        "/** @internal */\n",
        "export const hiddenLf = 1;\n",
        "  /**\r\n",
        "   * Internal helper.\r\n",
        "   * @internal\r\n",
        "   */\r\n",
        "  export function hiddenCrlf() {}\r\n",
        "/** @internal */\r\n\r\n",
        "export type HiddenOneBlankLine = string;\r\n",
        "/** @internal */\n\n\n",
        "export const keptDistant = 2;\n",
        "// @internal\n",
        "export const keptLineComment = 3;\n",
        "/** @internalApi */\n",
        "export const keptWordBoundary = 4;\n",
        "/** contact@internal.example */\n",
        "export const keptEmail = 5;\n",
        "/** @internal */\n",
        "const unrelated = 0;\n",
        "export const keptAfterStmt = 6;\n",
        "/** @internal */\n",
        "export { OtherA, OtherB } from \"./other\";\n",
        "/** @internal */\n",
        "export * from \"./secret\";\n",
        "export const keptPublic = 7;\n",
    );
    let file = dir.write("src/mod.ts", content);

    let cache = ParseCache::new();
    let strip_ctx = AnalyzeContext { strip_internal: true, ..default_ctx(&cache, &dir.root) };
    let stripped = analyze_files(std::slice::from_ref(&file), &strip_ctx);

    assert_eq!(stripped.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&stripped.files[0].exports),
        vec![
            export("keptAfterStmt", ExportKind::Value),
            export("keptDistant", ExportKind::Value),
            export("keptEmail", ExportKind::Value),
            export("keptLineComment", ExportKind::Value),
            export("keptPublic", ExportKind::Value),
            export("keptWordBoundary", ExportKind::Value),
        ]
    );
    // Five `@internal` names plus one `@internal` star statement are counted, never dropped silently.
    assert_eq!(stripped.files[0].internal_omitted, 6);

    // When strip_internal is false, every export is preserved (and uses a distinct cache key).
    let keep_ctx = default_ctx(&cache, &dir.root);
    let kept = analyze_files(&[file], &keep_ctx);
    assert_eq!(kept.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&kept.files[0].exports),
        vec![
            export("HiddenOneBlankLine", ExportKind::Type),
            export("OtherA", ExportKind::Value),
            export("OtherB", ExportKind::Value),
            export("SecretStar", ExportKind::Value),
            export("hiddenCrlf", ExportKind::Value),
            export("hiddenLf", ExportKind::Value),
            export("keptAfterStmt", ExportKind::Value),
            export("keptDistant", ExportKind::Value),
            export("keptEmail", ExportKind::Value),
            export("keptLineComment", ExportKind::Value),
            export("keptPublic", ExportKind::Value),
            export("keptWordBoundary", ExportKind::Value),
        ]
    );
    assert_eq!(kept.files[0].internal_omitted, 0);
}

#[test]
fn records_the_original_binding_behind_named_star_and_imported_reexports() {
    let dir = FixtureDir::new();
    let base = dir.write("src/base.ts", "export const Base = 1;\nexport interface BaseProps { id: string }\n");
    let named = dir.write(
        "src/named.ts",
        "export { Base as Alias, type BaseProps } from \"./base\";\nimport { Base as Imported } from \"./base\";\nexport { Imported };\n",
    );
    let star = dir.write("src/star.ts", "export * from \"./base\";\n");
    let chained = dir.write("src/chained.ts", "export { Alias as Chained } from \"./named\";\nexport const Own = 2;\n");

    let resolver = ts_resolver(None);
    let cache = ParseCache::new();
    let ctx = AnalyzeContext { resolver: Some(&resolver), ..default_ctx(&cache, &dir.root) };
    let out = analyze_files(&[base.clone(), chained.clone(), named.clone(), star.clone()], &ctx);
    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());

    // Origins name the canonical module path, so a symlinked temp dir still compares equal across files.
    let origin = |module: &(RelativePath, Utf8PathBuf), name: &str| {
        let canonical = Utf8PathBuf::from_path_buf(std::fs::canonicalize(&module.1).unwrap()).unwrap();
        Some(ExportOrigin { module: canonical, name: name.to_owned() })
    };
    let origins = |file: &FileExports| -> Vec<(String, Option<ExportOrigin>)> {
        file.exports.iter().map(|item| (item.name.clone(), item.origin.clone())).collect()
    };
    assert_eq!(
        origins(&out.files[0]),
        vec![("Base".to_owned(), origin(&base, "Base")), ("BaseProps".to_owned(), origin(&base, "BaseProps")),]
    );
    // A re-export of a re-export resolves to the declaration two hops away.
    assert_eq!(
        origins(&out.files[1]),
        vec![("Chained".to_owned(), origin(&base, "Base")), ("Own".to_owned(), origin(&chained, "Own")),]
    );
    assert_eq!(
        origins(&out.files[2]),
        vec![
            ("Alias".to_owned(), origin(&base, "Base")),
            ("BaseProps".to_owned(), origin(&base, "BaseProps")),
            ("Imported".to_owned(), origin(&base, "Base")),
        ]
    );
    assert_eq!(
        origins(&out.files[3]),
        vec![("Base".to_owned(), origin(&base, "Base")), ("BaseProps".to_owned(), origin(&base, "BaseProps")),]
    );
}

#[test]
fn declares_own_exports_separates_implementation_modules_from_barrels() {
    let hint = Utf8Path::new("mod.ts");
    for module in [
        "export function run() {}\n",
        "export const value = 1;\n",
        "const local = 1;\nexport { local };\n",
        "export default 1;\n",
        "export type Id = string;\n",
        "export { a } from \"./a\";\nexport const b = 2;\n",
        "export const = ;\n",
    ] {
        assert!(declares_own_exports(module, hint), "module: {module}");
    }
    for barrel in [
        "",
        "// Generated by firkin. Do not edit.\n",
        "export { a } from \"./a\";\n",
        "export * from \"./b\";\nexport type { C } from \"./c\";\n",
        "import { a } from \"./a\";\nexport { a };\n",
    ] {
        assert!(!declares_own_exports(barrel, hint), "barrel: {barrel}");
    }
}

#[test]
fn detects_and_deduplicates_export_star_cycles_and_respects_policy() {
    let dir = FixtureDir::new();
    let hooks = dir.write("src/hooks/index.ts", "export * from \"../utils\";\nexport const useHook = 1;\n");
    let utils = dir.write("src/utils/index.ts", "export * from \"../hooks\";\nexport const utilFn = 2;\n");

    let cache = ParseCache::new();
    let warn_ctx = default_ctx(&cache, &dir.root);
    let warn_out = analyze_files(&[hooks.clone(), utils.clone()], &warn_ctx);

    assert_eq!(warn_out.diagnostics.len(), 1);
    let diag = &warn_out.diagnostics[0];
    assert_eq!(diag.level, DiagnosticLevel::Warn);
    assert_eq!(diag.code, "cycle.export-star");
    assert_eq!(diag.file, Some(Utf8PathBuf::from("src/hooks/index.ts")));
    assert_eq!(
        diag.fields,
        BTreeMap::from([(
            "chain".to_owned(),
            "src/hooks/index.ts -> src/utils/index.ts -> src/hooks/index.ts".to_owned(),
        )])
    );

    // Same cache, Error policy -> upgrades severity to Error.
    let err_ctx = AnalyzeContext { cycle_policy: CyclePolicy::Error, ..default_ctx(&cache, &dir.root) };
    let err_out = analyze_files(&[hooks.clone(), utils.clone()], &err_ctx);
    assert_eq!(err_out.diagnostics.len(), 1);
    assert_eq!(err_out.diagnostics[0].level, DiagnosticLevel::Error);
    assert_eq!(err_out.diagnostics[0].code, "cycle.export-star");

    // Same cache, Off policy -> omits cycle diagnostic.
    let off_ctx = AnalyzeContext { cycle_policy: CyclePolicy::Off, ..default_ctx(&cache, &dir.root) };
    let off_out = analyze_files(&[hooks, utils], &off_ctx);
    assert_eq!(off_out.diagnostics, Vec::<Diagnostic>::new());
}

#[test]
fn detects_barrel_self_imports_for_runtime_and_type_only_imports() {
    let dir = FixtureDir::new();
    let _barrel = dir.write("src/index.ts", "export { Button } from \"./components/Button\";\n");
    let runtime_file = dir.write(
        "src/components/Button.tsx",
        "import { useTheme } from \"../index\";\nexport const Button = () => useTheme();\n",
    );
    let dir_import_file = dir
        .write("src/components/Card.tsx", "import { useTheme } from \"..\";\nexport const Card = () => useTheme();\n");
    let type_only_file = dir.write(
        "src/components/Label.tsx",
        "import type { Theme } from \"../index\";\nexport const Label = (t: Theme) => t;\n",
    );
    let inline_type_file = dir.write(
        "src/components/Icon.tsx",
        "import { type Theme } from \"../index\";\nexport const Icon = (t: Theme) => t;\n",
    );
    let mixed_file = dir.write(
        "src/components/Mixed.tsx",
        "import { type Theme, useTheme } from \"../index\";\nexport const Mixed = (): Theme => useTheme();\n",
    );

    let barrel_targets = vec![dir.root.join("src/index.ts")];
    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx = AnalyzeContext {
        cache: &cache,
        resolver: Some(&resolver),
        tsconfig_key: None,
        strip_internal: false,
        cycle_policy: CyclePolicy::Warn,
        follow: FollowPolicy::Never,
        own_barrel: Some(&barrel_targets[0]),
        barrel_targets: &barrel_targets,
        peer_plans: &[],
        project_root: &dir.root,
    };

    let files = vec![
        runtime_file.clone(),
        dir_import_file.clone(),
        type_only_file.clone(),
        inline_type_file.clone(),
        mixed_file.clone(),
    ];
    let out = analyze_files(&files, &ctx);

    assert_eq!(out.diagnostics.len(), 5);
    let by_file: BTreeMap<Utf8PathBuf, &Diagnostic> =
        out.diagnostics.iter().map(|d| (d.file.clone().unwrap(), d)).collect();

    let button_diag = by_file[&Utf8PathBuf::from("src/components/Button.tsx")];
    assert_eq!(button_diag.level, DiagnosticLevel::Warn);
    assert_eq!(button_diag.code, "cycle.barrel-self-import");
    assert_eq!(
        button_diag.fields,
        BTreeMap::from([
            ("barrel".to_owned(), "src/index.ts".to_owned()),
            ("file".to_owned(), "src/components/Button.tsx".to_owned()),
            ("specifier".to_owned(), "../index".to_owned()),
        ])
    );

    let card_diag = by_file[&Utf8PathBuf::from("src/components/Card.tsx")];
    assert_eq!(card_diag.level, DiagnosticLevel::Warn);
    assert_eq!(card_diag.fields["specifier"], "..");

    let label_diag = by_file[&Utf8PathBuf::from("src/components/Label.tsx")];
    assert_eq!(label_diag.level, DiagnosticLevel::Info);
    assert_eq!(label_diag.code, "cycle.barrel-self-import");

    let icon_diag = by_file[&Utf8PathBuf::from("src/components/Icon.tsx")];
    assert_eq!(icon_diag.level, DiagnosticLevel::Info);
    assert_eq!(icon_diag.code, "cycle.barrel-self-import");

    let mixed_diag = by_file[&Utf8PathBuf::from("src/components/Mixed.tsx")];
    assert_eq!(mixed_diag.level, DiagnosticLevel::Warn);

    // Error policy escalates runtime self-imports while keeping type-only imports as Info.
    let err_ctx = AnalyzeContext { cycle_policy: CyclePolicy::Error, ..ctx };
    let err_out = analyze_files(&files, &err_ctx);
    let err_by_file: BTreeMap<Utf8PathBuf, DiagnosticLevel> =
        err_out.diagnostics.iter().map(|d| (d.file.clone().unwrap(), d.level)).collect();
    assert_eq!(err_by_file[&Utf8PathBuf::from("src/components/Button.tsx")], DiagnosticLevel::Error);
    assert_eq!(err_by_file[&Utf8PathBuf::from("src/components/Label.tsx")], DiagnosticLevel::Info);

    // Off policy suppresses all barrel self-import diagnostics.
    let off_ctx = AnalyzeContext { cycle_policy: CyclePolicy::Off, ..err_ctx };
    let off_out = analyze_files(&files, &off_ctx);
    assert_eq!(off_out.diagnostics, Vec::<Diagnostic>::new());
}

#[test]
fn warns_on_bare_specifier_and_node_modules_star_reexports() {
    let dir = FixtureDir::new();
    let _pkg = dir.write("node_modules/ext-pkg/package.json", r#"{"name":"ext-pkg","main":"index.js"}"#);
    let _pkg_entry = dir.write("node_modules/ext-pkg/index.js", "export const fromPkg = 1;\n");
    let file = dir.write(
        "src/reexport.ts",
        "export * from \"missing-bare-pkg\";\nexport * from \"ext-pkg\";\nexport const local = 1;\n",
    );

    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx = AnalyzeContext {
        cache: &cache,
        resolver: Some(&resolver),
        tsconfig_key: None,
        strip_internal: false,
        cycle_policy: CyclePolicy::Warn,
        follow: FollowPolicy::Never,
        own_barrel: None,
        barrel_targets: &[],
        peer_plans: &[],
        project_root: &dir.root,
    };
    let out = analyze_files(&[file], &ctx);

    assert_eq!(kinds(&out.files[0].exports), vec![export("local", ExportKind::Value)]);
    assert_eq!(out.diagnostics.len(), 2);
    assert_eq!(out.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(out.diagnostics[0].code, "star.unresolved");
    assert_eq!(out.diagnostics[0].file, Some(Utf8PathBuf::from("src/reexport.ts")));
    assert_eq!(out.diagnostics[0].fields["specifier"], "ext-pkg");
    assert_eq!(out.diagnostics[1].level, DiagnosticLevel::Warn);
    assert_eq!(out.diagnostics[1].code, "star.unresolved");
    assert_eq!(out.diagnostics[1].fields["specifier"], "missing-bare-pkg");
}

#[test]
fn warns_on_missing_relative_star_target() {
    let dir = FixtureDir::new();
    let file = dir.write("src/facade.ts", "export * from \"./does-not-exist\";\nexport const kept = 1;\n");

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[file], &ctx);

    assert_eq!(kinds(&out.files[0].exports), vec![export("kept", ExportKind::Value)]);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(out.diagnostics[0].code, "star.missing-target");
    assert_eq!(out.diagnostics[0].file, Some(Utf8PathBuf::from("src/facade.ts")));
    assert_eq!(out.diagnostics[0].fields["specifier"], "./does-not-exist");
    assert_eq!(out.diagnostics[0].fields["tried"], "src/does-not-exist");
}

#[test]
fn degrades_gracefully_on_parse_errors_without_aborting_other_files() {
    let dir = FixtureDir::new();
    let broken = dir.write("src/broken.ts", "export const = {{{;\n");
    let valid = dir.write("src/valid.ts", "export const ok = 1;\n");

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[valid, broken], &ctx);

    // Output files are sorted deterministically by relative path.
    assert_eq!(out.files.len(), 2);
    assert_eq!(out.files[0].rel_path, RelativePath::new("src/broken.ts"));
    assert_eq!(kinds(&out.files[0].exports), Vec::<ExportItem>::new());
    assert_eq!(out.files[1].rel_path, RelativePath::new("src/valid.ts"));
    assert_eq!(kinds(&out.files[1].exports), vec![export("ok", ExportKind::Value)]);

    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].level, DiagnosticLevel::Error);
    assert_eq!(out.diagnostics[0].code, "parse.syntax-error");
    assert_eq!(out.diagnostics[0].file, Some(Utf8PathBuf::from("src/broken.ts")));
}

#[test]
fn cache_hits_on_unchanged_deps_and_invalidates_on_transitive_edit() {
    let dir = FixtureDir::new();
    let _helpers = dir.write("src/helpers.ts", "export const alpha = 1;\n");
    let facade = dir.write("src/facade.ts", "export * from \"./helpers\";\nexport const root = 0;\n");

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);

    let first = analyze_files(std::slice::from_ref(&facade), &ctx);
    assert_eq!(
        kinds(&first.files[0].exports),
        vec![export("alpha", ExportKind::Value), export("root", ExportKind::Value)]
    );
    assert_eq!(cache.stats(), (2, 0));

    // Unchanged files hit the cache with zero additional parses: one hit per file read.
    let second = analyze_files(std::slice::from_ref(&facade), &ctx);
    assert_eq!(kinds(&second.files[0].exports), kinds(&first.files[0].exports));
    assert_eq!(cache.stats(), (2, 2));

    // Rewriting identical content (same BLAKE3 hash) still validates as a cache hit.
    let _helpers_same = dir.write("src/helpers.ts", "export const alpha = 1;\n");
    let third = analyze_files(std::slice::from_ref(&facade), &ctx);
    assert_eq!(kinds(&third.files[0].exports), kinds(&first.files[0].exports));
    assert_eq!(cache.stats(), (2, 4));

    // Editing the star target re-parses only that file; the facade's cached facts still hold and its walk picks up
    // the new export.
    let _helpers_edited = dir.write("src/helpers.ts", "export const alpha = 1;\nexport const beta = 2;\n");
    let fourth = analyze_files(std::slice::from_ref(&facade), &ctx);
    assert_eq!(
        kinds(&fourth.files[0].exports),
        vec![export("alpha", ExportKind::Value), export("beta", ExportKind::Value), export("root", ExportKind::Value),]
    );
    assert_eq!(cache.stats(), (3, 5));

    // Clearing the cache forces fresh parses on the next run.
    cache.clear();
    let fifth = analyze_files(&[facade], &ctx);
    assert_eq!(kinds(&fifth.files[0].exports), kinds(&fourth.files[0].exports));
    assert_eq!(cache.stats(), (5, 5));
}

#[test]
fn inspect_barrel_source_distinguishes_pure_and_handwritten_barrels() {
    let hint = Utf8Path::new("src/index.ts");

    let pure = inspect_barrel_source(
        r#"// Generated by firkin. Do not edit.
export {
  Button,
  RawName as AliasedName,
} from "./button";
export type { ButtonProps } from "./button";
export * from "./utils";
export * as icons from "./icons";
"#,
        hint,
    );
    assert!(pure.is_pure_barrel);
    assert_eq!(
        pure.exports,
        vec![
            export("AliasedName", ExportKind::Value),
            export("Button", ExportKind::Value),
            export("ButtonProps", ExportKind::Type),
            export("icons", ExportKind::Value),
        ]
    );

    assert_eq!(pure.star_exports, 1);
    assert_eq!(pure.export_statement_count(), 5);

    let header_only = inspect_barrel_source("// Generated by firkin. Do not edit.\n", hint);
    assert!(header_only.is_pure_barrel);
    assert_eq!(header_only.exports, Vec::<ExportItem>::new());
    assert_eq!(header_only.star_exports, 0);
    assert_eq!(header_only.export_statement_count(), 0);

    let star_only = inspect_barrel_source("export * from \"./a\";\nexport * from \"./b\";\n", hint);
    assert!(star_only.is_pure_barrel);
    assert_eq!(star_only.exports, Vec::<ExportItem>::new());
    assert_eq!(star_only.star_exports, 2);
    assert_eq!(star_only.export_statement_count(), 2);

    let with_const = inspect_barrel_source("export const VERSION = \"1.0.0\";\nexport { A } from \"./a\";\n", hint);
    assert!(!with_const.is_pure_barrel);
    assert_eq!(with_const.exports, vec![export("A", ExportKind::Value), export("VERSION", ExportKind::Value)]);

    let with_local_export = inspect_barrel_source("const x = 1;\nexport { x };\n", hint);
    assert!(!with_local_export.is_pure_barrel);

    let with_import = inspect_barrel_source("import \"./polyfill\";\nexport { A } from \"./a\";\n", hint);
    assert!(!with_import.is_pure_barrel);

    let with_default = inspect_barrel_source("export default function main() {}\n", hint);
    assert!(!with_default.is_pure_barrel);

    let with_directive = inspect_barrel_source("\"use client\";\nexport { A } from \"./a\";\n", hint);
    assert!(!with_directive.is_pure_barrel);

    let with_syntax_error = inspect_barrel_source("export { from \"./a\";\n", hint);
    assert!(!with_syntax_error.is_pure_barrel);
}

#[test]
fn inspect_existing_barrel_reads_file_and_errors_when_missing() {
    let dir = FixtureDir::new();
    let (_, barrel_path) = dir.write("src/index.ts", "export { Widget } from \"./widget\";\n");

    let barrel = inspect_existing_barrel(&barrel_path).unwrap();
    assert!(barrel.is_pure_barrel);
    assert_eq!(barrel.exports, vec![export("Widget", ExportKind::Value)]);

    let missing = dir.root.join("src/nonexistent.ts");
    let err = inspect_existing_barrel(&missing).unwrap_err();
    assert!(matches!(err, FirkinError::Io(_)));
}

#[test]
fn resolves_tsconfig_path_aliases_for_star_reexports_and_barrel_self_imports() {
    let dir = FixtureDir::new();
    let (_, tsconfig_path) =
        dir.write("tsconfig.json", r#"{"compilerOptions":{"baseUrl":".","paths":{"@/*":["src/*"]}}}"#);
    let _barrel = dir.write("src/index.ts", "export { Consumer } from \"./consumer\";\n");
    let _shared = dir.write("src/shared/util.ts", "export const sharedUtil = () => true;\n");
    let consumer = dir.write(
        "src/consumer.ts",
        "import { something } from \"@/index\";\nexport * from \"@/shared/util\";\nexport const Consumer = something;\n",
    );

    let barrel_targets = vec![dir.root.join("src/index.ts")];
    let cache = ParseCache::new();
    let resolver = ts_resolver(Some(&tsconfig_path));
    let ctx = AnalyzeContext {
        cache: &cache,
        resolver: Some(&resolver),
        tsconfig_key: None,
        strip_internal: false,
        cycle_policy: CyclePolicy::Warn,
        follow: FollowPolicy::Never,
        own_barrel: Some(&barrel_targets[0]),
        barrel_targets: &barrel_targets,
        peer_plans: &[],
        project_root: &dir.root,
    };

    let out = analyze_files(&[consumer], &ctx);
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![export("Consumer", ExportKind::Value), export("sharedUtil", ExportKind::Value),]
    );
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(out.diagnostics[0].code, "cycle.barrel-self-import");
    assert_eq!(out.diagnostics[0].fields["specifier"], "@/index");
    assert_eq!(out.diagnostics[0].fields["barrel"], "src/index.ts");
}

#[test]
fn star_walk_refuses_to_read_generated_barrel_preventing_zombie_exports() {
    let dir = FixtureDir::new();
    // Stale generated barrel on disk contains a deleted export `Zombie`.
    let _barrel = dir.write("src/index.ts", "export const Zombie = 999;\n");
    let reexporter = dir.write("src/reexport.ts", "export * from \"./index\";\nexport const Live = 1;\n");

    let barrel_targets = vec![dir.root.join("src/index.ts")];
    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx = AnalyzeContext {
        cache: &cache,
        resolver: Some(&resolver),
        tsconfig_key: None,
        strip_internal: false,
        cycle_policy: CyclePolicy::Warn,
        follow: FollowPolicy::Never,
        own_barrel: Some(&barrel_targets[0]),
        barrel_targets: &barrel_targets,
        peer_plans: &[],
        project_root: &dir.root,
    };

    let out = analyze_files(&[reexporter], &ctx);
    assert_eq!(kinds(&out.files[0].exports), vec![export("Live", ExportKind::Value)]);
    assert!(out.diagnostics.iter().any(|d| d.code == "cycle.barrel-self-import"));
}

#[test]
fn strip_internal_handles_stacked_comments_overloads_separate_exports_and_prose() {
    let dir = FixtureDir::new();
    let file = dir.write(
        "src/internal_edge.ts",
        r"
/** @internal */
// eslint-disable-next-line
export const stackedLine = 1;

/** @internal */
/* note */
export const stackedBlock = 2;

/* @internal */
export const nonJsdocBlock = 3;

/** See `@internal` in prose; still public. */
export const proseMention = 4;

/** @internal */
export function overloaded(x: string): string;
/** @internal */
export function overloaded(x: number): number;
export function overloaded(x: string | number) { return x; }

/** @internal */
export function partialOverload(x: string): string;
export function partialOverload(x: number): number;
export function partialOverload(x: string | number) { return x; }

/** @internal */
const secretLocal = 10;
const publicLocal = 20;
/** @internal */
type SecretLocalType = string;
export { secretLocal, publicLocal, type SecretLocalType };
",
    );

    let cache = ParseCache::new();
    let ctx = AnalyzeContext { strip_internal: true, ..default_ctx(&cache, &dir.root) };
    let out = analyze_files(&[file], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![
            export("nonJsdocBlock", ExportKind::Value),
            export("partialOverload", ExportKind::Value),
            export("proseMention", ExportKind::Value),
            export("publicLocal", ExportKind::Value),
        ]
    );
}

#[test]
fn classifies_uninstantiated_namespaces_as_type_and_preserves_merged_values() {
    let dir = FixtureDir::new();
    let file = dir.write(
        "src/ns.ts",
        r"
export namespace TypeOnlyNs {
    export type Id = string;
    export interface Shape { id: Id }
}
export namespace EmptyNs {}
export namespace NestedTypeNs.Inner {
    export type Flag = boolean;
}
export namespace RuntimeNs {
    export const x = 1;
}
export namespace MergedNs {
    export type Opts = { a: number };
}
export const MergedNs = { a: 1 };
",
    );

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[file], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![
            export("EmptyNs", ExportKind::Type),
            export("MergedNs", ExportKind::Value),
            export("NestedTypeNs", ExportKind::Type),
            export("RuntimeNs", ExportKind::Value),
            export("TypeOnlyNs", ExportKind::Type),
        ]
    );
}

#[test]
fn runtime_imports_of_own_and_peer_barrels_report_at_configured_severity() {
    let dir = FixtureDir::new();
    let _own_barrel = dir.write("src/index.ts", "");
    let _peer_barrel = dir.write("src/hooks/index.ts", "export const useHook = 1;\n");
    let _inner = dir.write("src/mod/inner.ts", "import { A } from \"../index\";\nexport const Inner = A;\n");
    let mod_index = dir.write("src/mod/index.ts", "export * from \"./inner\";\n");
    let peer_user =
        dir.write("src/consumer.ts", "import { useHook } from \"./hooks\";\nexport const Consumer = useHook;\n");

    let own = dir.root.join("src/index.ts");
    let peer = dir.root.join("src/hooks/index.ts");
    let barrel_targets = vec![own.clone(), peer];
    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx = AnalyzeContext {
        cache: &cache,
        resolver: Some(&resolver),
        tsconfig_key: None,
        strip_internal: false,
        cycle_policy: CyclePolicy::Error,
        follow: FollowPolicy::Never,
        own_barrel: Some(&own),
        barrel_targets: &barrel_targets,
        peer_plans: &[],
        project_root: &dir.root,
    };

    let out = analyze_files(&[mod_index, peer_user], &ctx);
    assert_eq!(out.diagnostics.len(), 2);

    let peer_diag = out.diagnostics.iter().find(|d| d.code == "cycle.peer-barrel-import").unwrap();
    assert_eq!(peer_diag.level, DiagnosticLevel::Error);
    assert_eq!(peer_diag.file, Some(Utf8PathBuf::from("src/consumer.ts")));

    let self_diag = out.diagnostics.iter().find(|d| d.code == "cycle.barrel-self-import").unwrap();
    assert_eq!(self_diag.level, DiagnosticLevel::Error);
    assert_eq!(self_diag.file, Some(Utf8PathBuf::from("src/mod/inner.ts")));
}

#[test]
fn diamond_star_memoization_parses_shared_leaf_once() {
    let dir = FixtureDir::new();
    let _leaf = dir.write("src/leaf.ts", "export const Leaf = 1;\n");
    for layer in 0..8 {
        let next = if layer == 0 { "./leaf".to_owned() } else { format!("./l{}_a", layer - 1) };
        let next_b = if layer == 0 { "./leaf".to_owned() } else { format!("./l{}_b", layer - 1) };
        let body = if layer == 0 {
            format!("export * from \"{next}\";\n")
        } else {
            format!("export * from \"{next}\";\nexport * from \"{next_b}\";\n")
        };
        drop(dir.write(&format!("src/l{layer}_a.ts"), &body));
        drop(dir.write(&format!("src/l{layer}_b.ts"), &body));
    }
    let top = dir.write("src/top.ts", "export * from \"./l7_a\";\nexport * from \"./l7_b\";\n");

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[top], &ctx);
    assert_eq!(kinds(&out.files[0].exports), vec![export("Leaf", ExportKind::Value)]);
    // 1 top + 16 layer files + 1 leaf = 18 files parsed once each (not 2^8).
    assert_eq!(cache.stats(), (18, 0));
}

#[test]
fn warns_on_export_equals_and_accepts_empty_export_in_pure_barrel() {
    let dir = FixtureDir::new();
    let cjs = dir.write("src/cjs.ts", "const value = 42;\nexport = value;\n");
    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[cjs], &ctx);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(out.diagnostics[0].code, "export.unsupported-assignment");

    let empty_export =
        inspect_barrel_source("// Generated by firkin. Do not edit.\nexport {};\n", Utf8Path::new("src/index.ts"));
    assert!(empty_export.is_pure_barrel);
    assert_eq!(empty_export.exports, Vec::<ExportItem>::new());
}

/// With `follow = "workspace"`, the same `export *` is followed to the other package's source, which becomes an input,
/// while a package inside `node_modules` is still not followed.
#[test]
fn workspace_follow_walks_a_bare_star_into_another_package_but_not_into_node_modules() {
    let dir = FixtureDir::new();
    let pkg_a = dir.root.join("packages/a");
    let (_, other) = dir.write("packages/b/src/index.ts", "export const Foreign = 1;\nexport type Shape = {};\n");
    let other = normalize_path(&other);
    let _installed = dir.write("packages/a/node_modules/dep/index.ts", "export const Installed = 1;\n");
    let (_, tsconfig) = dir.write(
        "packages/a/tsconfig.json",
        r#"{ "compilerOptions": { "paths": { "@acme/b": ["../b/src/index.ts"], "dep": ["./node_modules/dep/index.ts"] } } }"#,
    );
    let facade = dir.write("packages/a/src/facade.ts", "export * from \"@acme/b\";\nexport * from \"dep\";\n");

    let cache = ParseCache::new();
    let resolver = ts_resolver(Some(&tsconfig));
    let ctx = AnalyzeContext {
        cache: &cache,
        resolver: Some(&resolver),
        tsconfig_key: Some(&tsconfig),
        strip_internal: false,
        cycle_policy: CyclePolicy::Warn,
        follow: FollowPolicy::Workspace,
        own_barrel: None,
        barrel_targets: &[],
        peer_plans: &[],
        project_root: &pkg_a,
    };

    let out = analyze_files(&[facade], &ctx);
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![export("Foreign", ExportKind::Value), export("Shape", ExportKind::Type)]
    );
    let origin = out.files[0].exports[0].origin.as_ref().unwrap();
    assert_eq!((origin.module.as_path(), origin.name.as_str()), (other.as_path(), "Foreign"));
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].code, "star.unresolved");
    assert_eq!(out.diagnostics[0].fields["specifier"], "dep");
    assert!(out.inputs.contains(&other), "inputs: {:?}", out.inputs);
}

#[test]
fn declaration_files_are_recognized_by_every_declaration_extension() {
    for name in ["a/index.d.ts", "a/index.d.mts", "a/index.d.cts"] {
        assert!(resolve::is_declaration_file(Utf8Path::new(name)), "{name}");
    }
    for name in ["a/index.ts", "a/index.mts", "a/d.ts", "a/index.d.tsx"] {
        assert!(!resolve::is_declaration_file(Utf8Path::new(name)), "{name}");
    }
}

#[test]
fn cross_package_bare_star_reexport_outside_project_root_is_unresolved() {
    let dir = FixtureDir::new();
    let pkg_a = dir.root.join("packages/a");
    let _other = dir.write("packages/b/src/index.ts", "export const Foreign = 1;\n");
    let (_, tsconfig) = dir.write(
        "packages/a/tsconfig.json",
        r#"{ "compilerOptions": { "paths": { "@acme/b": ["../b/src/index.ts"] } } }"#,
    );
    let (_, facade_abs) =
        dir.write("packages/a/src/facade.ts", "export * from \"@acme/b\";\nexport const Local = 1;\n");
    let facade = (RelativePath::new("facade.ts"), facade_abs);

    let cache = ParseCache::new();
    let resolver = ts_resolver(Some(&tsconfig));
    let ctx = AnalyzeContext {
        cache: &cache,
        resolver: Some(&resolver),
        tsconfig_key: Some(&tsconfig),
        strip_internal: false,
        cycle_policy: CyclePolicy::Warn,
        follow: FollowPolicy::Never,
        own_barrel: None,
        barrel_targets: &[],
        peer_plans: &[],
        project_root: &pkg_a,
    };

    let out = analyze_files(&[facade], &ctx);
    assert_eq!(kinds(&out.files[0].exports), vec![export("Local", ExportKind::Value)]);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(out.diagnostics[0].code, "star.unresolved");
    assert_eq!(out.diagnostics[0].fields["specifier"], "@acme/b");
}

#[test]
fn parse_cache_invalidates_when_shadowing_star_file_is_created() {
    let dir = FixtureDir::new();
    let _dir_index = dir.write("src/helpers/index.ts", "export const FromDir = 1;\n");
    let facade = dir.write("src/facade.ts", "export * from \"./helpers\";\n");

    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx = AnalyzeContext {
        cache: &cache,
        resolver: Some(&resolver),
        tsconfig_key: None,
        strip_internal: false,
        cycle_policy: CyclePolicy::Warn,
        follow: FollowPolicy::Never,
        own_barrel: None,
        barrel_targets: &[],
        peer_plans: &[],
        project_root: &dir.root,
    };

    let first = analyze_files(std::slice::from_ref(&facade), &ctx);
    assert_eq!(kinds(&first.files[0].exports), vec![export("FromDir", ExportKind::Value)]);

    // Creating `src/helpers.ts` shadows `src/helpers/index.ts`; parent dir stamp invalidates cache.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let _shadow = dir.write("src/helpers.ts", "export const FromShadowFile = 2;\n");
    resolver.clear_cache();

    let second = analyze_files(&[facade], &ctx);
    assert_eq!(kinds(&second.files[0].exports), vec![export("FromShadowFile", ExportKind::Value)]);
}

#[test]
fn star_export_into_peer_barrel_follows_peer_exports() {
    let dir = FixtureDir::new();
    let own = dir.root.join("src/index.ts");
    let peer = dir.root.join("src/icons/index.ts");
    drop(dir.write("src/icons/star.ts", "export const Star = 1;\n"));
    drop(dir.write("src/icons/index.ts", "export { Star } from \"./star\";\n"));
    let ui = dir.write("src/ui.ts", "export * from \"./icons\";\nexport const Live = 1;\n");

    let barrel_targets = vec![own.clone(), peer];
    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx = AnalyzeContext {
        own_barrel: Some(&own),
        barrel_targets: &barrel_targets,
        peer_plans: &[],
        resolver: Some(&resolver),
        ..default_ctx(&cache, &dir.root)
    };

    let first = analyze_files(std::slice::from_ref(&ui), &ctx);
    assert_eq!(
        kinds(&first.files[0].exports),
        vec![export("Live", ExportKind::Value), export("Star", ExportKind::Value)]
    );
    let peer_diag = first.diagnostics.iter().find(|d| d.code == "cycle.peer-barrel-import").unwrap();
    assert_eq!(peer_diag.level, DiagnosticLevel::Warn);

    // A followed peer barrel's facts are cached like any file's, and so are those of `star.ts`, read to resolve the peer's
    // named re-export to its binding: an unchanged second pass parses nothing.
    assert_eq!(cache.stats(), (3, 0));
    let second = analyze_files(&[ui], &ctx);
    assert_eq!(second, first);
    assert_eq!(cache.stats(), (3, 3));
}

#[test]
fn type_only_peer_barrel_import_reports_info() {
    let dir = FixtureDir::new();
    let own = dir.root.join("src/index.ts");
    let peer = dir.root.join("src/hooks/index.ts");
    drop(dir.write("src/hooks/index.ts", "export type Hook = number;\n"));
    let user = dir.write("src/user.ts", "import type { Hook } from \"./hooks\";\nexport type User = Hook;\n");

    let barrel_targets = vec![own.clone(), peer];
    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx = AnalyzeContext {
        cycle_policy: CyclePolicy::Error,
        follow: FollowPolicy::Never,
        own_barrel: Some(&own),
        barrel_targets: &barrel_targets,
        peer_plans: &[],
        resolver: Some(&resolver),
        ..default_ctx(&cache, &dir.root)
    };

    let out = analyze_files(&[user], &ctx);
    let levels: Vec<_> = out.diagnostics.iter().map(|d| (d.code.as_str(), d.level)).collect();
    assert_eq!(levels, vec![("cycle.peer-barrel-import", DiagnosticLevel::Info)]);
}

#[test]
fn parse_cache_keeps_every_file_across_unchanged_passes() {
    const FILES: usize = 5_000;
    let dir = FixtureDir::new();
    let files: Vec<_> =
        (0..FILES).map(|i| dir.write(&format!("src/m{i}.ts"), &format!("export const M{i} = 1;\n"))).collect();

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    drop(analyze_files(&files, &ctx));
    assert_eq!(cache.stats(), (FILES, 0));
    drop(analyze_files(&files, &ctx));
    assert_eq!(cache.stats(), (FILES, FILES));
}

#[test]
fn strip_internal_applies_to_every_local_declaration_kind_reexported_by_name() {
    let dir = FixtureDir::new();
    let file = dir.write(
        "src/locals.ts",
        r"
/** @internal */
function secretFn() {}
function publicFn() {}

/** @internal */
function secretOverload(x: string): string;
/** @internal */
function secretOverload(x: number): number;
function secretOverload(x: unknown) { return x; }

/** @internal */
function mixedOverload(x: string): string;
function mixedOverload(x: number): number;
function mixedOverload(x: unknown) { return x; }

/** @internal */
class SecretClass {}
class PublicClass {}
/** @internal */
enum SecretEnum { A }
enum PublicEnum { A }
/** @internal */
interface SecretIface {}
interface PublicIface {}
/** @internal */
namespace SecretNs { export const v = 1; }
namespace PublicNs { export const v = 1; }

/** @internal */
interface Merged {}
const Merged = 1;

export {
    secretFn, publicFn, secretOverload, mixedOverload, SecretClass, PublicClass, SecretEnum, PublicEnum, SecretNs,
    PublicNs, Merged,
};
export type { SecretIface, PublicIface };
export function plainExported() {}
",
    );

    let cache = ParseCache::new();
    let ctx = AnalyzeContext { strip_internal: true, ..default_ctx(&cache, &dir.root) };
    let out = analyze_files(&[file], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![
            export("Merged", ExportKind::Value),
            export("PublicClass", ExportKind::Value),
            export("PublicEnum", ExportKind::Value),
            export("PublicIface", ExportKind::Type),
            export("PublicNs", ExportKind::Value),
            export("mixedOverload", ExportKind::Value),
            export("plainExported", ExportKind::Value),
            export("publicFn", ExportKind::Value),
        ]
    );
}

#[test]
fn strip_internal_ignores_empty_block_comment_before_export() {
    let dir = FixtureDir::new();
    let file = dir.write("src/empty_comment.ts", "/**/\nexport const kept = 1;\n");

    let cache = ParseCache::new();
    let ctx = AnalyzeContext { strip_internal: true, ..default_ctx(&cache, &dir.root) };
    let out = analyze_files(&[file], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(kinds(&out.files[0].exports), vec![export("kept", ExportKind::Value)]);
}

#[test]
fn classifies_locally_declared_namespaces_exported_by_name() {
    let dir = FixtureDir::new();
    let file = dir.write(
        "src/local_ns.ts",
        r"
namespace AliasOnly { type A = string; interface B {} }
namespace StraySemicolon { type F = string; ; }
namespace NestedOnly { namespace Inner { type C = number; } }
namespace TypeReexport { type D = string; export type { D }; }
namespace EmptyExport { export {}; }
namespace Runtime { export const x = 1; }
namespace MergedLocal { type E = string; }
const MergedLocal = 1;
const plainValue = 2;
export { AliasOnly, NestedOnly, TypeReexport, EmptyExport, Runtime, MergedLocal, StraySemicolon, plainValue };
",
    );

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let out = analyze_files(&[file], &ctx);

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        kinds(&out.files[0].exports),
        vec![
            export("AliasOnly", ExportKind::Type),
            export("EmptyExport", ExportKind::Type),
            export("MergedLocal", ExportKind::Value),
            export("NestedOnly", ExportKind::Type),
            export("Runtime", ExportKind::Value),
            export("StraySemicolon", ExportKind::Value),
            export("TypeReexport", ExportKind::Type),
            export("plainValue", ExportKind::Value),
        ]
    );
}

#[test]
fn reports_export_star_cycle_when_only_one_member_is_analyzed() {
    let dir = FixtureDir::new();
    let hooks = dir.write("src/hooks/index.ts", "export * from \"../utils\";\nexport const useHook = 1;\n");
    drop(dir.write("src/utils/index.ts", "export * from \"../hooks\";\nexport const utilFn = 2;\n"));

    let cache = ParseCache::new();
    let out = analyze_files(&[hooks], &default_ctx(&cache, &dir.root));

    let cycles: Vec<_> = out.diagnostics.iter().map(|d| (d.code.as_str(), d.fields["chain"].as_str())).collect();
    assert_eq!(cycles, vec![("cycle.export-star", "src/hooks/index.ts -> src/utils/index.ts -> src/hooks/index.ts")]);
}

#[test]
fn star_reexports_without_resolver_map_js_family_extensions_and_dot_specifier() {
    let dir = FixtureDir::new();
    drop(dir.write("src/view.tsx", "export const View = 1;\n"));
    drop(dir.write("src/esm.mts", "export const Esm = 1;\n"));
    drop(dir.write("src/cjs.cts", "export const Cjs = 1;\n"));
    drop(dir.write("src/sub/index.ts", "export const SubIndex = 1;\n"));
    let facade = dir.write(
        "src/facade.ts",
        "export * from \"./view.jsx\";\nexport * from \"./esm.mjs\";\nexport * from \"./cjs.cjs\";\n",
    );
    let sub_facade = dir.write("src/sub/facade.ts", "export * from \".\";\n");

    let cache = ParseCache::new();
    let out = analyze_files(&[facade, sub_facade], &default_ctx(&cache, &dir.root));

    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(
        out.files.iter().map(|f| kinds(&f.exports)).collect::<Vec<_>>(),
        vec![
            vec![export("Cjs", ExportKind::Value), export("Esm", ExportKind::Value), export("View", ExportKind::Value)],
            vec![export("SubIndex", ExportKind::Value)],
        ]
    );
}

#[test]
fn inline_type_reexport_of_own_barrel_reports_info() {
    let dir = FixtureDir::new();
    let own = dir.root.join("src/index.ts");
    drop(dir.write("src/index.ts", "export type Theme = string;\n"));
    let user = dir.write("src/theme.ts", "export { type Theme } from \"./index\";\n");

    let barrel_targets = vec![own.clone()];
    let cache = ParseCache::new();
    let ctx = AnalyzeContext {
        cycle_policy: CyclePolicy::Error,
        follow: FollowPolicy::Never,
        own_barrel: Some(&own),
        barrel_targets: &barrel_targets,
        peer_plans: &[],
        ..default_ctx(&cache, &dir.root)
    };

    let out = analyze_files(&[user], &ctx);
    let levels: Vec<_> = out.diagnostics.iter().map(|d| (d.code.as_str(), d.level)).collect();
    assert_eq!(levels, vec![("cycle.barrel-self-import", DiagnosticLevel::Info)]);
}

#[test]
fn parse_cache_invalidates_when_shadowing_file_is_created_beside_a_directory_index_in_another_dir() {
    let dir = FixtureDir::new();
    drop(dir.write("src/helpers/index.ts", "export const FromDir = 1;\n"));
    let facade = dir.write("src/features/facade.ts", "export * from \"../helpers\";\n");

    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx = AnalyzeContext { resolver: Some(&resolver), ..default_ctx(&cache, &dir.root) };

    let first = analyze_files(std::slice::from_ref(&facade), &ctx);
    assert_eq!(kinds(&first.files[0].exports), vec![export("FromDir", ExportKind::Value)]);

    // `src/helpers.ts` lands in `src/`, which is neither the facade's directory nor the target's directory.
    std::thread::sleep(std::time::Duration::from_millis(20));
    drop(dir.write("src/helpers.ts", "export const FromShadowFile = 2;\n"));
    resolver.clear_cache();

    let second = analyze_files(&[facade], &ctx);
    assert_eq!(kinds(&second.files[0].exports), vec![export("FromShadowFile", ExportKind::Value)]);
}

#[test]
fn a_declared_export_is_local_even_beside_a_same_named_import() {
    let dir = FixtureDir::new();
    drop(dir.write("src/types.ts", "export type Foo = { a: number };\n"));
    let source = "import type { Foo } from \"./types\";\nexport const Foo: Foo = { a: 1 };\n";
    let companion = dir.write("src/foo.ts", source);

    assert!(declares_own_exports(source, Utf8Path::new("foo.ts")));

    let resolver = ts_resolver(None);
    let cache = ParseCache::new();
    let ctx = AnalyzeContext { resolver: Some(&resolver), ..default_ctx(&cache, &dir.root) };
    let out = analyze_files(std::slice::from_ref(&companion), &ctx);
    let canonical = Utf8PathBuf::from_path_buf(std::fs::canonicalize(&companion.1).unwrap()).unwrap();
    assert_eq!(
        out.files[0].exports,
        vec![ExportItem {
            name: "Foo".to_owned(),
            kind: ExportKind::Value,
            origin: Some(ExportOrigin { module: canonical, name: "Foo".to_owned() }),
        }]
    );
}

#[test]
fn strip_internal_reads_the_tag_on_a_declared_export_beside_a_same_named_import() {
    let dir = FixtureDir::new();
    drop(dir.write("src/types.ts", "export type Foo = { a: number };\n"));
    let file = dir.write(
        "src/foo.ts",
        "import type { Foo } from \"./types\";\n/** @internal */\nexport const Foo: Foo = { a: 1 };\nexport const kept = 1;\n",
    );

    let cache = ParseCache::new();
    let ctx = AnalyzeContext { strip_internal: true, ..default_ctx(&cache, &dir.root) };
    let out = analyze_files(&[file], &ctx);
    assert_eq!(kinds(&out.files[0].exports), vec![export("kept", ExportKind::Value)]);
}

#[test]
fn paths_alias_miss_finds_the_aliased_file_once_it_is_created_with_the_same_resolver() {
    let dir = FixtureDir::new();
    drop(dir.write("tsconfig.json", r#"{ "compilerOptions": { "paths": { "@/*": ["./src/lib/*"] } } }"#));
    let facade = dir.write("src/facade.ts", "export * from \"@/late\";\n");

    let cache = ParseCache::new();
    let resolver = ts_resolver(Some(&dir.root.join("tsconfig.json")));
    let ctx = AnalyzeContext { resolver: Some(&resolver), ..default_ctx(&cache, &dir.root) };

    let missing = analyze_files(std::slice::from_ref(&facade), &ctx);
    assert_eq!(kinds(&missing.files[0].exports), vec![]);

    drop(dir.write("src/lib/late.ts", "export const Late = 1;\n"));

    let found = analyze_files(&[facade], &ctx);
    assert_eq!(kinds(&found.files[0].exports), vec![export("Late", ExportKind::Value)]);
}

#[test]
fn relative_miss_finds_the_target_once_it_is_created_with_the_same_resolver() {
    let dir = FixtureDir::new();
    let facade = dir.write("src/facade.ts", "export * from \"./late\";\n");

    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx = AnalyzeContext { resolver: Some(&resolver), ..default_ctx(&cache, &dir.root) };

    let missing = analyze_files(std::slice::from_ref(&facade), &ctx);
    assert_eq!(kinds(&missing.files[0].exports), vec![]);

    drop(dir.write("src/late.ts", "export const Late = 1;\n"));

    let found = analyze_files(&[facade], &ctx);
    assert_eq!(kinds(&found.files[0].exports), vec![export("Late", ExportKind::Value)]);
}

/// A builtin or package specifier cannot start resolving because a project file appeared, so its miss keeps the
/// resolver's cached lookups. The cached `./helpers` lookup still points at `helpers/index.ts` after `helpers.ts` is
/// created; a `Session` clears the resolver at the start of each plan, which is when the shadowing file is seen.
#[test]
fn builtin_and_package_misses_keep_cached_resolutions_with_and_without_a_tsconfig() {
    for with_tsconfig in [false, true] {
        let dir = FixtureDir::new();
        drop(dir.write("tsconfig.json", r#"{ "compilerOptions": { "paths": { "@/*": ["./src/lib/*"] } } }"#));
        drop(dir.write("src/helpers/index.ts", "export const FromDir = 1;\n"));
        let first = dir.write("src/first.ts", "export * from \"./helpers\";\n");
        let bare = dir.write("src/bare.ts", "export * from \"node:fs\";\nexport * from \"left-pad\";\n");
        let second = dir.write("src/second.ts", "export * from \"./helpers\";\n");

        let cache = ParseCache::new();
        let tsconfig = dir.root.join("tsconfig.json");
        let resolver = ts_resolver(with_tsconfig.then_some(tsconfig.as_path()));
        let ctx = AnalyzeContext { resolver: Some(&resolver), ..default_ctx(&cache, &dir.root) };

        let primed = analyze_files(&[first], &ctx);
        assert_eq!(kinds(&primed.files[0].exports), vec![export("FromDir", ExportKind::Value)]);

        drop(dir.write("src/helpers.ts", "export const FromShadowFile = 2;\n"));

        let misses = analyze_files(&[bare], &ctx);
        let codes: Vec<_> = misses.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, vec!["star.unresolved", "star.unresolved"], "tsconfig: {with_tsconfig}");

        let after = analyze_files(&[second], &ctx);
        assert_eq!(
            kinds(&after.files[0].exports),
            vec![export("FromDir", ExportKind::Value)],
            "tsconfig: {with_tsconfig}"
        );
    }
}

/// On a case-insensitive file system `./Cyc2` finds `cyc2.ts`. The cycle chain and the parse cache use the spelling on
/// disk, so the file is parsed once and the chain names files that exist.
#[test]
fn star_specifier_with_different_case_reports_the_on_disk_spelling() {
    let dir = FixtureDir::new();
    let cyc1 = dir.write("src/cyc1.ts", "export * from \"./Cyc2\";\nexport const One = 1;\n");
    let cyc2 = dir.write("src/cyc2.ts", "export * from \"./cyc1\";\nexport const Two = 2;\n");
    let case_insensitive = dir.root.join("SRC/CYC2.TS").is_file();

    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx = AnalyzeContext { resolver: Some(&resolver), ..default_ctx(&cache, &dir.root) };
    let out = analyze_files(&[cyc1, cyc2], &ctx);

    let diags: Vec<_> =
        out.diagnostics.iter().map(|d| (d.code.as_str(), d.fields.get("chain").map_or("", String::as_str))).collect();
    if case_insensitive {
        assert_eq!(diags, vec![("cycle.export-star", "src/cyc1.ts -> src/cyc2.ts -> src/cyc1.ts")]);
        assert_eq!(cache.stats().0, 2);
    } else {
        assert_eq!(diags, vec![("star.missing-target", "")]);
    }
}

#[test]
fn base_url_miss_finds_the_file_once_it_is_created_with_the_same_resolver() {
    let dir = FixtureDir::new();
    drop(dir.write("tsconfig.json", r#"{ "compilerOptions": { "baseUrl": "./src/lib" } }"#));
    let facade = dir.write("src/facade.ts", "export * from \"late\";\n");

    let cache = ParseCache::new();
    let resolver = ts_resolver(Some(&dir.root.join("tsconfig.json")));
    let ctx = AnalyzeContext { resolver: Some(&resolver), ..default_ctx(&cache, &dir.root) };

    let missing = analyze_files(std::slice::from_ref(&facade), &ctx);
    assert_eq!(kinds(&missing.files[0].exports), vec![]);

    drop(dir.write("src/lib/late.ts", "export const Late = 1;\n"));

    let found = analyze_files(&[facade], &ctx);
    assert_eq!(kinds(&found.files[0].exports), vec![export("Late", ExportKind::Value)]);
}

/// A tsconfig that cannot be parsed leaves open whether a bare specifier is an alias, so its miss still clears the
/// cache: the cached `./helpers` lookup is dropped and the shadowing `helpers.ts` is found.
#[test]
fn bare_miss_with_an_unloadable_tsconfig_clears_cached_resolutions() {
    let dir = FixtureDir::new();
    drop(dir.write("tsconfig.json", "{ not json"));
    drop(dir.write("src/helpers/index.ts", "export const FromDir = 1;\n"));
    let first = dir.write("src/first.ts", "export * from \"./helpers\";\n");
    let bare = dir.write("src/bare.ts", "export * from \"left-pad\";\n");
    let second = dir.write("src/second.ts", "export * from \"./helpers\";\n");

    let cache = ParseCache::new();
    let resolver = ts_resolver(Some(&dir.root.join("tsconfig.json")));
    let ctx = AnalyzeContext { resolver: Some(&resolver), ..default_ctx(&cache, &dir.root) };

    let primed = analyze_files(&[first], &ctx);
    assert_eq!(kinds(&primed.files[0].exports), vec![export("FromDir", ExportKind::Value)]);

    drop(dir.write("src/helpers.ts", "export const FromShadowFile = 2;\n"));
    drop(analyze_files(&[bare], &ctx));

    let after = analyze_files(&[second], &ctx);
    assert_eq!(kinds(&after.files[0].exports), vec![export("FromShadowFile", ExportKind::Value)]);
}

/// Creates `src/lib/late.ts` after a first miss on `specifier` from `src/facade.ts` and returns the exports seen by a
/// second run with the same resolver. `package.json` maps `#late` through `imports` and `pkg/late` through `exports`.
fn exports_after_late_target_is_created(specifier: &str) -> (Vec<ExportItem>, Vec<ExportItem>) {
    let dir = FixtureDir::new();
    drop(dir.write(
        "package.json",
        r##"{ "name": "pkg", "imports": { "#late": "./src/lib/late.ts" }, "exports": { "./late": "./src/lib/late.ts" } }"##,
    ));
    let facade = dir.write("src/facade.ts", &format!("export * from \"{specifier}\";\n"));

    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx = AnalyzeContext { resolver: Some(&resolver), ..default_ctx(&cache, &dir.root) };

    let missing = analyze_files(std::slice::from_ref(&facade), &ctx);
    drop(dir.write("src/lib/late.ts", "export const Late = 1;\n"));
    let found = analyze_files(&[facade], &ctx);
    (kinds(&missing.files[0].exports), kinds(&found.files[0].exports))
}

#[test]
fn package_imports_miss_finds_the_target_once_it_is_created_with_the_same_resolver() {
    assert_eq!(exports_after_late_target_is_created("#late"), (vec![], vec![export("Late", ExportKind::Value)]));
}

#[test]
fn package_self_reference_miss_finds_the_target_once_it_is_created_with_the_same_resolver() {
    assert_eq!(exports_after_late_target_is_created("pkg/late"), (vec![], vec![export("Late", ExportKind::Value)]));
}

/// Writes `src/c0000.ts` re-exporting `c0001` and so on; the last link exports `last` and `Last`.
fn write_star_chain(dir: &FixtureDir, links: usize) -> Vec<(RelativePath, Utf8PathBuf)> {
    (0..links)
        .map(|i| {
            let body = if i + 1 < links {
                format!("export * from \"./c{:04}\";\n", i + 1)
            } else {
                "export const last = 1;\nexport type Last = number;\n".to_owned()
            };
            dir.write(&format!("src/c{i:04}.ts"), &body)
        })
        .collect()
}

#[test]
fn star_chain_of_two_thousand_roots_parses_each_file_once() {
    let dir = FixtureDir::new();
    let files = write_star_chain(&dir, 2_000);
    let cache = ParseCache::new();
    let out = analyze_files(&files, &default_ctx(&cache, &dir.root));

    let expected = vec![export("Last", ExportKind::Type), export("last", ExportKind::Value)];
    assert_eq!(out.files.len(), 2_000);
    assert!(out.files.iter().all(|file| kinds(&file.exports) == expected), "every link exports the last file's names");
    assert_eq!(out.diagnostics, Vec::<Diagnostic>::new());
    assert_eq!(cache.stats(), (2_000, 0));

    // A second pass validates the shared chain once per file instead of once per root and link.
    drop(analyze_files(&files, &default_ctx(&cache, &dir.root)));
    assert_eq!(cache.stats(), (2_000, 2_000));
}

#[test]
fn star_chain_head_alone_walks_five_thousand_links_without_recursion() {
    let dir = FixtureDir::new();
    let files = write_star_chain(&dir, 5_000);
    let cache = ParseCache::new();
    // A 2 MiB worker overflowed at about a thousand links when the walk recursed per link.
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).stack_size(2 * 1024 * 1024).build().unwrap();
    let out = pool.install(|| analyze_files(&files[..1], &default_ctx(&cache, &dir.root)));
    assert_eq!(kinds(&out.files[0].exports), vec![export("Last", ExportKind::Type), export("last", ExportKind::Value)]);
    assert_eq!(cache.stats(), (5_000, 0));
    // Dropping the cached chain frees it link by link on this 2 MiB thread too.
    pool.install(|| drop(cache));
}

#[test]
fn star_cycle_roots_reuse_nothing_cut_by_another_root_and_parse_each_file_once() {
    let dir = FixtureDir::new();
    // a -> b -> c -> a, and c -> d (acyclic leaf). Each root cuts the ring at itself, so the ring members' exports
    // differ by root, while the leaf's result is shared.
    let a = dir.write("src/a.ts", "export * from \"./b\";\nexport const A = 1;\n");
    let b = dir.write("src/b.ts", "export * from \"./c\";\nexport const B = 1;\n");
    let c = dir.write("src/c.ts", "export * from \"./a\";\nexport * from \"./d\";\nexport const C = 1;\n");
    let d = dir.write("src/d.ts", "export const D = 1;\n");
    let cache = ParseCache::new();
    let out = analyze_files(&[a, b, c, d], &default_ctx(&cache, &dir.root));

    let all = vec![
        export("A", ExportKind::Value),
        export("B", ExportKind::Value),
        export("C", ExportKind::Value),
        export("D", ExportKind::Value),
    ];
    for file in &out.files[..3] {
        assert_eq!(kinds(&file.exports), all, "{} sees the whole ring and the leaf", file.rel_path);
    }
    assert_eq!(kinds(&out.files[3].exports), vec![export("D", ExportKind::Value)]);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].fields["chain"], "src/a.ts -> src/b.ts -> src/c.ts -> src/a.ts");
    assert_eq!(cache.stats(), (4, 0));
}

#[test]
fn cyclic_shared_result_is_rewalked_when_it_reaches_the_current_path() {
    let dir = FixtureDir::new();
    // `ring` is finished first as part of `head`'s walk (it cuts its own cycle, so it is shared); `x` then reaches
    // `ring` while `x` is on the path, and `ring` reaches `x`, so the shared result must not be reused there.
    let head = dir.write("src/head.ts", "export * from \"./ring\";\n");
    let ring = dir.write("src/ring.ts", "export * from \"./x\";\nexport const Ring = 1;\n");
    let x = dir.write("src/x.ts", "export * from \"./ring\";\nexport const X = 1;\n");
    let cache = ParseCache::new();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let out = pool.install(|| analyze_files(&[head, ring, x], &default_ctx(&cache, &dir.root)));

    let both = vec![export("Ring", ExportKind::Value), export("X", ExportKind::Value)];
    assert_eq!(out.files.iter().map(|f| kinds(&f.exports)).collect::<Vec<_>>(), vec![both.clone(), both.clone(), both]);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].fields["chain"], "src/ring.ts -> src/x.ts -> src/ring.ts");
    assert_eq!(cache.stats(), (3, 0));
}

#[test]
fn analysis_output_is_identical_on_one_thread_and_many() {
    let dir = FixtureDir::new();
    let mut files = write_star_chain(&dir, 300);
    files.push(
        dir.write("src/ring_a.ts", "export * from \"./ring_b\";\nexport * from \"./c0100\";\nexport const RA = 1;\n"),
    );
    files.push(dir.write("src/ring_b.ts", "export * from \"./ring_c\";\nexport type RB = 1;\n"));
    files.push(dir.write("src/ring_c.ts", "export * from \"./ring_a\";\nexport * from \"./missing\";\n"));
    files.push(dir.write("src/typed.ts", "export type * from \"./ring_b\";\nexport * from \"pkg\";\n"));
    files.push(dir.write("src/broken.ts", "export * from \"./c0000\";\nexport const = ;\n"));
    files.push(dir.write("src/via_broken.ts", "export * from \"./broken\";\nexport * from \"./ring_c\";\n"));

    let run = |threads: usize| {
        let cache = ParseCache::new();
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        let out = pool.install(|| analyze_files(&files, &default_ctx(&cache, &dir.root)));
        (out, cache.stats())
    };
    let (single, single_stats) = run(1);
    let (many, many_stats) = run(8);
    assert_eq!(single, many);
    assert_eq!(single_stats, (files.len(), 0));
    assert_eq!(many_stats, (files.len(), 0));
    assert_eq!(
        single.diagnostics.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(),
        vec!["parse.syntax-error", "cycle.export-star", "star.missing-target", "star.unresolved"]
    );
}

#[test]
fn facts_cached_under_one_entry_barrel_give_each_entry_its_own_projection() {
    let dir = FixtureDir::new();
    // `facade` re-exports `peer/index.ts`. Under the peer entry that barrel is skipped; under any other entry it is
    // followed. The facts are shared; which barrel is skipped is decided per entry.
    let _peer_barrel = dir.write("src/peer/index.ts", "export const PeerBarrel = 1;\n");
    let facade = dir.write("src/facade.ts", "export * from \"./peer/index\";\nexport const Facade = 1;\n");
    let peer_barrel_path = dir.root.join("src/peer/index.ts");
    let other_barrel_path = dir.root.join("src/index.ts");
    let cache = ParseCache::new();
    let resolver = ts_resolver(None);
    let ctx_for = |own: &'static str| AnalyzeContext {
        resolver: Some(&resolver),
        own_barrel: Some(if own == "peer" { peer_barrel_path.as_path() } else { other_barrel_path.as_path() }),
        ..default_ctx(&cache, &dir.root)
    };

    let under_peer = analyze_files(std::slice::from_ref(&facade), &ctx_for("peer"));
    assert_eq!(kinds(&under_peer.files[0].exports), vec![export("Facade", ExportKind::Value)]);
    let under_other = analyze_files(std::slice::from_ref(&facade), &ctx_for("other"));
    assert_eq!(
        kinds(&under_other.files[0].exports),
        vec![export("Facade", ExportKind::Value), export("PeerBarrel", ExportKind::Value)]
    );
    let again_under_peer = analyze_files(std::slice::from_ref(&facade), &ctx_for("peer"));
    assert_eq!(kinds(&again_under_peer.files[0].exports), vec![export("Facade", ExportKind::Value)]);
    assert_eq!((again_under_peer.files[0].own_barrel_skipped, under_other.files[0].own_barrel_skipped), (1, 0));
    // Each file is parsed once; the peer barrel is read only by the entry that follows it.
    assert_eq!(cache.stats(), (2, 2));
}

/// Each level holds two files that both re-export both files of the next level: 2^40 paths through 82 files.
#[test]
fn star_diamond_ladder_reuses_each_shared_result_instead_of_walking_every_path() {
    const LEVELS: usize = 40;
    let dir = FixtureDir::new();
    for level in 0..LEVELS {
        let next = if level + 1 < LEVELS {
            format!("export * from \"./a{0:02}\";\nexport * from \"./b{0:02}\";\n", level + 1)
        } else {
            "export * from \"./bottom\";\n".to_owned()
        };
        for side in ["a", "b"] {
            dir.write(&format!("src/{side}{level:02}.ts"), &format!("{next}export const {side}{level:02} = 1;\n"));
        }
    }
    // An unresolved target at the bottom: every result above it is shared through this pass's memo.
    dir.write("src/bottom.ts", "export * from \"./nowhere\";\nexport const bottom = 1;\n");
    let top = dir.write("src/top.ts", "export * from \"./a00\";\nexport * from \"./b00\";\n");

    let cache = ParseCache::new();
    let out = analyze_files(&[top], &default_ctx(&cache, &dir.root));

    let mut expected: Vec<ExportItem> = ["a", "b"]
        .iter()
        .flat_map(|side| (0..LEVELS).map(move |level| export(&format!("{side}{level:02}"), ExportKind::Value)))
        .collect();
    expected.push(export("bottom", ExportKind::Value));
    assert_eq!(kinds(&out.files[0].exports), expected);
    let codes: Vec<&str> = out.diagnostics.iter().map(|diag| diag.code.as_str()).collect();
    assert_eq!(codes, vec!["star.missing-target"]);
    assert_eq!(cache.stats(), (82, 0));
}

#[test]
fn file_with_a_syntax_error_follows_none_of_its_star_exports() {
    let dir = FixtureDir::new();
    dir.write("src/target.ts", "export const fromTarget = 1;\n");
    let broken = dir.write("src/broken.ts", "export * from \"./target\";\nexport const = {{{;\n");

    let cache = ParseCache::new();
    let out = analyze_files(&[broken], &default_ctx(&cache, &dir.root));

    assert_eq!(kinds(&out.files[0].exports), Vec::<ExportItem>::new());
    let codes: Vec<&str> = out.diagnostics.iter().map(|diag| diag.code.as_str()).collect();
    assert_eq!(codes, vec!["parse.syntax-error"]);
    assert_eq!(cache.stats(), (1, 0));
}

#[test]
fn cached_result_above_an_unresolved_alias_is_recomputed_once_the_alias_resolves() {
    let dir = FixtureDir::new();
    let (_, tsconfig_path) =
        dir.write("tsconfig.json", r#"{"compilerOptions":{"baseUrl":".","paths":{"@lib/*":["lib/*"]}}}"#);
    dir.write("lib/.keep", "");
    dir.write("src/mid.ts", "export * from \"@lib/later\";\n");
    let top = dir.write("src/top.ts", "export * from \"./mid\";\nexport const top = 1;\n");

    let cache = ParseCache::new();
    let resolver = ts_resolver(Some(&tsconfig_path));
    let ctx = AnalyzeContext { resolver: Some(&resolver), ..default_ctx(&cache, &dir.root) };
    let first = analyze_files(std::slice::from_ref(&top), &ctx);
    assert_eq!(kinds(&first.files[0].exports), vec![export("top", ExportKind::Value)]);
    let codes: Vec<&str> = first.diagnostics.iter().map(|diag| diag.code.as_str()).collect();
    assert_eq!(codes, vec!["star.unresolved"]);

    // Only `lib/` changes: nothing `src/top.ts` or `src/mid.ts` stamped tells the cache the alias now resolves.
    dir.write("lib/later.ts", "export const later = 1;\n");
    resolver.clear_cache();
    let second = analyze_files(&[top], &ctx);
    assert_eq!(
        kinds(&second.files[0].exports),
        vec![export("later", ExportKind::Value), export("top", ExportKind::Value)]
    );
    assert_eq!(second.diagnostics, Vec::<Diagnostic>::new());
}

/// The same ladder as above, resolving fully: the warm pass reads each file's cached facts once.
#[test]
fn warm_pass_over_a_cached_diamond_ladder_validates_each_result_once() {
    const LEVELS: usize = 40;
    let dir = FixtureDir::new();
    for level in 0..LEVELS {
        let next = if level + 1 < LEVELS {
            format!("export * from \"./a{0:02}\";\nexport * from \"./b{0:02}\";\n", level + 1)
        } else {
            String::new()
        };
        for side in ["a", "b"] {
            dir.write(&format!("src/{side}{level:02}.ts"), &format!("{next}export const {side}{level:02} = 1;\n"));
        }
    }
    let top = dir.write("src/top.ts", "export * from \"./a00\";\nexport * from \"./b00\";\n");

    let cache = ParseCache::new();
    let ctx = default_ctx(&cache, &dir.root);
    let first = analyze_files(std::slice::from_ref(&top), &ctx);
    let second = analyze_files(&[top], &ctx);

    assert_eq!(first.files[0].exports.len(), 2 * LEVELS);
    assert_eq!(second.files[0].exports, first.files[0].exports);
    assert_eq!(cache.stats(), (81, 81));
}
