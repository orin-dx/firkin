use std::collections::HashMap;
use std::fs;
use std::path::Path;

use firkin::Session;
use firkin::types::{CyclePolicy, DepthMode, SpecifierExtension, TypeFormat};
use napi::Status;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::*;

fn write_file(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, content).unwrap();
}

fn read_file(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap()
}

fn dir_str(dir: &TempDir) -> String {
    dir.path().to_string_lossy().into_owned()
}

fn base_options(dir: &TempDir) -> NapiOptions {
    NapiOptions { cwd: Some(dir_str(dir)), ..NapiOptions::default() }
}

#[test]
fn try_from_maps_every_option_field_faithfully() {
    let dir = TempDir::new().unwrap();
    let opts = NapiOptions {
        cwd: Some(dir_str(&dir)),
        config: Some("custom.toml".to_owned()),
        tsconfig: Some("tsconfig.build.json".to_owned()),
        type_format: Some("modifier".to_owned()),
        strip_internal: Some(true),
        specifier_extension: Some("js".to_owned()),
        cycles: Some("error".to_owned()),
        header: Some(false),
        force: Some(true),
        enabled: Some(false),
        exclude: Some(vec!["**/*.stories.ts".to_owned()]),
        skip: Some(vec!["icons".to_owned()]),
        entries: Some(HashMap::from([("index".to_owned(), "src/index.ts".to_owned())])),
        default_entries: Some(HashMap::from([("fallback".to_owned(), "src/fallback.ts".to_owned())])),
        entry: Some(HashMap::from([(
            "index".to_owned(),
            NapiEntryOverride {
                depth: Some("directory-modules".to_owned()),
                exclude_dirs: Some(vec!["internal".to_owned()]),
            },
        )])),
        workspace: Some(NapiWorkspaceOptions { entries: Some("package-json".to_owned()) }),
    };

    let parsed = ParsedOptions::try_from(&opts).unwrap();
    assert_eq!(parsed.cwd.as_str(), dir_str(&dir));
    assert_eq!(
        parsed.explicit_config.as_deref().map(Utf8Path::as_str),
        Some(format!("{}/custom.toml", dir_str(&dir)).as_str())
    );
    assert_eq!(parsed.cli.tsconfig.as_deref(), Some("tsconfig.build.json"));
    assert_eq!(parsed.cli.type_format, Some(TypeFormat::Modifier));
    assert_eq!(parsed.cli.strip_internal, Some(true));
    assert_eq!(parsed.cli.specifier_extension, Some(SpecifierExtension::Js));
    assert_eq!(parsed.cli.cycles, Some(CyclePolicy::Error));
    assert_eq!(parsed.cli.header, Some(false));
    assert!(parsed.force);
    assert_eq!(parsed.enabled, Some(false));
    assert_eq!(parsed.exclude, Some(vec!["**/*.stories.ts".to_owned()]));
    assert_eq!(parsed.cli.skip, vec!["icons".to_owned()]);
    assert_eq!(parsed.cli.entries.get("index").map(String::as_str), Some("src/index.ts"));
    assert_eq!(parsed.cli.fallback_entries.get("fallback").map(String::as_str), Some("src/fallback.ts"));
    assert_eq!(
        parsed.entry.get("index"),
        Some(&ParsedEntryOverride {
            depth: Some(DepthMode::DirectoryModules),
            exclude_dirs: Some(vec!["internal".to_owned()]),
        })
    );
    assert_eq!(parsed.workspace_entries, Some(WorkspaceEntriesMode::PackageJson));
}

#[test]
fn try_from_rejects_unknown_enum_strings_across_all_entry_points() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const a = 1;\n");

    let invalid_cases: Vec<(&str, NapiOptions)> = vec![
        ("inline-type", NapiOptions { type_format: Some("inline-type".to_owned()), ..base_options(&dir) }),
        ("mjs", NapiOptions { specifier_extension: Some("mjs".to_owned()), ..base_options(&dir) }),
        ("fatal", NapiOptions { cycles: Some("fatal".to_owned()), ..base_options(&dir) }),
        (
            "deepest",
            NapiOptions {
                entry: Some(HashMap::from([(
                    "index".to_owned(),
                    NapiEntryOverride { depth: Some("deepest".to_owned()), exclude_dirs: None },
                )])),
                ..base_options(&dir)
            },
        ),
        (
            "magic",
            NapiOptions {
                workspace: Some(NapiWorkspaceOptions { entries: Some("magic".to_owned()) }),
                ..base_options(&dir)
            },
        ),
    ];

    for (rejected_value, opts) in invalid_cases {
        let gen_err = generate(Some(opts.clone())).unwrap_err();
        assert_eq!(gen_err.status, Status::InvalidArg);
        assert!(
            gen_err.reason.contains(rejected_value),
            "generate error `{}` should name `{rejected_value}`",
            gen_err.reason
        );

        let verify_err = verify(Some(opts.clone())).unwrap_err();
        assert_eq!(verify_err.status, Status::InvalidArg);
        assert!(
            verify_err.reason.contains(rejected_value),
            "verify error `{}` should name `{rejected_value}`",
            verify_err.reason
        );

        let explain_err = explain(Some(opts), None).unwrap_err();
        assert_eq!(explain_err.status, Status::InvalidArg);
        assert!(
            explain_err.reason.contains(rejected_value),
            "explain error `{}` should name `{rejected_value}`",
            explain_err.reason
        );
    }
}

#[test]
fn try_from_rejects_empty_paths_and_entry_names() {
    let empty_cwd =
        ParsedOptions::try_from(&NapiOptions { cwd: Some("   ".to_owned()), ..NapiOptions::default() }).unwrap_err();
    assert_eq!(empty_cwd.status, Status::InvalidArg);

    let dir = TempDir::new().unwrap();
    let empty_config =
        ParsedOptions::try_from(&NapiOptions { config: Some(String::new()), ..base_options(&dir) }).unwrap_err();
    assert_eq!(empty_config.status, Status::InvalidArg);

    let empty_entry_key = ParsedOptions::try_from(&NapiOptions {
        entries: Some(HashMap::from([(String::new(), "src/index.ts".to_owned())])),
        ..base_options(&dir)
    })
    .unwrap_err();
    assert_eq!(empty_entry_key.status, Status::InvalidArg);

    let empty_entry_val = ParsedOptions::try_from(&NapiOptions {
        entries: Some(HashMap::from([("index".to_owned(), "  ".to_owned())])),
        ..base_options(&dir)
    })
    .unwrap_err();
    assert_eq!(empty_entry_val.status, Status::InvalidArg);
}

#[test]
fn generate_verify_explain_and_clear_cache_end_to_end() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "tsconfig.json", r#"{ "compilerOptions": { "moduleResolution": "Bundler" } }"#);
    write_file(dir.path(), "src/alpha.ts", "export const Alpha = 1;\nexport type AlphaProps = { id: string };\n");
    write_file(dir.path(), "src/alpha.test.ts", "export const ignoredTest = true;\n");

    let session = Session::new();
    let opts = base_options(&dir);

    let first = generate_with_session(&session, Some(&opts)).unwrap();
    assert_eq!(first.written, 1);
    assert_eq!(first.unchanged, 0);
    assert_eq!(first.entries.len(), 1);
    assert_eq!(first.entries[0].name, "index");
    assert_eq!(first.entries[0].file, "src/index.ts");
    assert!(first.entries[0].changed);
    assert_eq!(first.entries[0].export_count, 2);
    assert!(first.skipped_files.values().copied().sum::<u32>() >= 1);
    assert!(first.stats.files_parsed >= 1);

    let second = generate_with_session(&session, Some(&opts)).unwrap();
    assert_eq!(second.written, 0);
    assert_eq!(second.unchanged, 1);
    assert!(!second.entries[0].changed);
    assert!(second.stats.cache_hits >= 1);

    let verified = verify_with_session(&session, Some(&opts)).unwrap();
    assert!(verified.in_sync);
    assert_eq!(verified.stale, 0);
    assert_eq!(verified.entries.len(), 1);
    assert!(verified.entries[0].in_sync);
    assert_eq!(verified.entries[0].diff, "");
    assert_eq!(verified.entries[0].missing_exports, Vec::<String>::new());
    assert_eq!(verified.entries[0].extra_exports, Vec::<String>::new());

    // Mutate barrel on disk to make it stale and confirm diff + missing/extra exports.
    write_file(dir.path(), "src/index.ts", "export { Ghost } from \"./alpha\";\n");
    let stale = verify_with_session(&session, Some(&opts)).unwrap();
    assert!(!stale.in_sync);
    assert_eq!(stale.stale, 1);
    assert!(!stale.entries[0].in_sync);
    assert_ne!(stale.entries[0].diff, "");
    assert_eq!(stale.entries[0].missing_exports, vec!["Alpha".to_owned(), "AlphaProps".to_owned()]);
    assert_eq!(stale.entries[0].extra_exports, vec!["Ghost".to_owned()]);

    // Explain project and individual files (both included and excluded, relative and absolute).
    let explained = explain_with_session(&session, Some(&opts), Some("src/alpha.ts")).unwrap();
    assert_eq!(explained.tsconfig.as_deref(), Some("tsconfig.json"));
    assert_eq!(explained.matched_files, 1);
    assert_eq!(explained.entries.len(), 1);
    assert_eq!(explained.entries[0].name, "index");
    assert_eq!(explained.entries[0].output, "src/index.ts");
    assert_eq!(explained.entries[0].depth, "recursive");
    assert!(!explained.entries[0].skipped);
    let fq = explained.file_query.unwrap();
    assert_eq!(fq.path, "src/alpha.ts");
    assert!(fq.included);
    assert_eq!(fq.entry.as_deref(), Some("index"));
    assert_eq!(fq.barrel.as_deref(), Some("src/index.ts"));

    let abs_excluded = dir.path().join("src/alpha.test.ts").to_string_lossy().into_owned();
    let explained_excluded = explain_with_session(&session, Some(&opts), Some(&abs_excluded)).unwrap();
    let fq_ex = explained_excluded.file_query.unwrap();
    assert_eq!(fq_ex.path, "src/alpha.test.ts");
    assert!(!fq_ex.included);
    assert!(fq_ex.excluded_by.is_some());

    // Clear cache and verify both session-level and global exported clear_cache work.
    session.clear_cache();
    let after_clear = generate_with_session(&session, Some(&opts)).unwrap();
    assert_eq!(after_clear.written, 1);

    clear_cache();
    let via_global = generate(Some(opts)).unwrap();
    assert_eq!(via_global.unchanged, 1);
}

#[test]
fn verify_wire_result_includes_diagnostics() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const Dup = 1;\n");
    write_file(dir.path(), "src/b.ts", "export const Dup = 2;\n");

    let opts = base_options(&dir);
    let generated = generate(Some(opts.clone())).unwrap();
    assert!(generated.diagnostics.iter().any(|d| d.code == "export.duplicate" && d.level == "warn"));

    let verified = verify(Some(opts)).unwrap();
    assert!(verified.in_sync);
    assert!(
        verified.entries[0].diagnostics.iter().any(|d| d.code == "export.duplicate" && d.level == "warn"),
        "verify entry diagnostics should include export.duplicate: {:?}",
        verified.entries[0].diagnostics
    );
    assert!(
        verified.diagnostics.iter().any(|d| d.code == "export.duplicate" && d.level == "warn"),
        "verify top-level diagnostics should include export.duplicate: {:?}",
        verified.diagnostics
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn every_option_changes_real_output() {
    // 1. typeFormat ("declaration" vs "modifier")
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/item.ts", "export const Item = 1;\nexport type ItemType = string;\n");
    generate(Some(NapiOptions { type_format: Some("declaration".to_owned()), ..base_options(&dir) })).unwrap();
    let decl_out = read_file(dir.path(), "src/index.ts");
    generate(Some(NapiOptions { type_format: Some("modifier".to_owned()), ..base_options(&dir) })).unwrap();
    let mod_out = read_file(dir.path(), "src/index.ts");
    assert_ne!(decl_out, mod_out);
    assert!(decl_out.contains("export type { ItemType }"));
    assert!(mod_out.contains("export { Item, type ItemType }"));

    // 2. stripInternal (false vs true)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/api.ts", "export const Pub = 1;\n/** @internal */\nexport const Secret = 2;\n");
    generate(Some(NapiOptions { strip_internal: Some(false), ..base_options(&dir) })).unwrap();
    let kept = read_file(dir.path(), "src/index.ts");
    generate(Some(NapiOptions { strip_internal: Some(true), ..base_options(&dir) })).unwrap();
    let stripped = read_file(dir.path(), "src/index.ts");
    assert!(kept.contains("Secret"));
    assert!(!stripped.contains("Secret"));

    // 3. specifierExtension ("none" vs "js" vs "ts")
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/mod.ts", "export const M = 1;\n");
    generate(Some(NapiOptions { specifier_extension: Some("none".to_owned()), ..base_options(&dir) })).unwrap();
    let none_ext = read_file(dir.path(), "src/index.ts");
    generate(Some(NapiOptions { specifier_extension: Some("js".to_owned()), ..base_options(&dir) })).unwrap();
    let js_ext = read_file(dir.path(), "src/index.ts");
    generate(Some(NapiOptions { specifier_extension: Some("ts".to_owned()), ..base_options(&dir) })).unwrap();
    let ts_ext = read_file(dir.path(), "src/index.ts");
    assert!(none_ext.contains("\"./mod\""));
    assert!(js_ext.contains("\"./mod.js\""));
    assert!(ts_ext.contains("\"./mod.ts\""));

    // 4. header (true vs false)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    generate(Some(NapiOptions { header: Some(true), ..base_options(&dir) })).unwrap();
    let with_header = read_file(dir.path(), "src/index.ts");
    generate(Some(NapiOptions { header: Some(false), ..base_options(&dir) })).unwrap();
    let without_header = read_file(dir.path(), "src/index.ts");
    assert!(with_header.starts_with("// Generated by firkin. Do not edit.\n"));
    assert!(!without_header.starts_with("// Generated by firkin."));

    // 5. cycles ("warn" vs "error" vs "off")
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/index.ts", "// Generated by firkin. Do not edit.\nexport { A } from \"./a\";\n");
    write_file(dir.path(), "src/a.ts", "import { B } from \"./index\";\nexport const A = B;\nexport const B = 1;\n");
    let warn_res = generate(Some(NapiOptions { cycles: Some("warn".to_owned()), ..base_options(&dir) })).unwrap();
    let err_res = generate(Some(NapiOptions { cycles: Some("error".to_owned()), ..base_options(&dir) })).unwrap();
    let off_res = generate(Some(NapiOptions { cycles: Some("off".to_owned()), ..base_options(&dir) })).unwrap();
    assert!(warn_res.diagnostics.iter().any(|d| d.code == "cycle.barrel-self-import" && d.level == "warn"));
    assert!(err_res.diagnostics.iter().any(|d| d.code == "cycle.barrel-self-import" && d.level == "error"));
    assert!(!off_res.diagnostics.iter().any(|d| d.code == "cycle.barrel-self-import"));

    // 6. force (false refuses non-barrel overwrite, true overwrites)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    write_file(dir.path(), "src/index.ts", "const handWritten = 42;\nconsole.log(handWritten);\n");
    let refused = generate(Some(NapiOptions { force: Some(false), ..base_options(&dir) })).unwrap_err();
    assert!(refused.reason.contains("non-barrel"), "expected non-barrel error, got: {}", refused.reason);
    let forced = generate(Some(NapiOptions { force: Some(true), ..base_options(&dir) })).unwrap();
    assert_eq!(forced.written, 1);

    // 7. enabled (false skips writing and verifying)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    let disabled_gen = generate(Some(NapiOptions { enabled: Some(false), ..base_options(&dir) })).unwrap();
    assert_eq!(disabled_gen.written, 0);
    assert_eq!(disabled_gen.entries.len(), 0);
    assert!(!dir.path().join("src/index.ts").exists());
    let disabled_ver = verify(Some(NapiOptions { enabled: Some(false), ..base_options(&dir) })).unwrap();
    assert!(disabled_ver.in_sync);
    assert_eq!(disabled_ver.entries.len(), 0);

    // 8. tsconfig (switches auto specifierExtension via NodeNext + package type=module)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "package.json", r#"{ "type": "module" }"#);
    write_file(dir.path(), "tsconfig.bundler.json", r#"{ "compilerOptions": { "moduleResolution": "Bundler" } }"#);
    write_file(dir.path(), "tsconfig.node.json", r#"{ "compilerOptions": { "moduleResolution": "NodeNext" } }"#);
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    generate(Some(NapiOptions { tsconfig: Some("tsconfig.bundler.json".to_owned()), ..base_options(&dir) })).unwrap();
    let bundler_out = read_file(dir.path(), "src/index.ts");
    generate(Some(NapiOptions { tsconfig: Some("tsconfig.node.json".to_owned()), ..base_options(&dir) })).unwrap();
    let node_out = read_file(dir.path(), "src/index.ts");
    assert!(bundler_out.contains("\"./a\""));
    assert!(node_out.contains("\"./a.js\""));

    // 9. config (explicit firkin.toml path)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "alt-firkin.toml", "header = false\ntype_format = \"modifier\"\n");
    write_file(dir.path(), "src/a.ts", "export const A = 1;\nexport type AT = string;\n");
    generate(Some(NapiOptions { config: Some("alt-firkin.toml".to_owned()), ..base_options(&dir) })).unwrap();
    let cfg_out = read_file(dir.path(), "src/index.ts");
    assert!(!cfg_out.starts_with("// Generated"));
    assert!(cfg_out.contains("export { A, type AT }"));

    // 10. entries & skip
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    write_file(dir.path(), "src/server/s.ts", "export const S = 2;\n");
    let entries_map = HashMap::from([
        ("index".to_owned(), "src/index.ts".to_owned()),
        ("server".to_owned(), "src/server/index.ts".to_owned()),
    ]);
    let skipped = generate(Some(NapiOptions {
        entries: Some(entries_map),
        skip: Some(vec!["server".to_owned()]),
        ..base_options(&dir)
    }))
    .unwrap();
    assert_eq!(skipped.entries.len(), 1);
    assert_eq!(skipped.entries[0].name, "index");
    assert!(!dir.path().join("src/server/index.ts").exists());
    let root_barrel = read_file(dir.path(), "src/index.ts");
    assert!(root_barrel.contains("export { A }"));
    assert!(!root_barrel.contains("export { S }"));

    // 11. exclude (project-relative globs, including overriding firkin.toml)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "firkin.toml", "header = false\n");
    write_file(dir.path(), "src/keep.ts", "export const Keep = 1;\n");
    write_file(dir.path(), "src/drop.ts", "export const Drop = 2;\n");
    generate(Some(NapiOptions { exclude: Some(vec!["**/drop.ts".to_owned()]), ..base_options(&dir) })).unwrap();
    let excluded_out = read_file(dir.path(), "src/index.ts");
    assert!(excluded_out.contains("Keep"));
    assert!(!excluded_out.contains("Drop"));
    // Provenance from firkin.toml must not leak any temp config path.
    let exp = explain(Some(NapiOptions { exclude: Some(vec!["**/drop.ts".to_owned()]), ..base_options(&dir) }), None)
        .unwrap();
    let header_setting = exp.settings.iter().find(|s| s.setting == "header").unwrap();
    assert!(header_setting.source.ends_with("firkin.toml"), "unexpected provenance: {}", header_setting.source);

    // 12. entry (per-entry depth and excludeDirs)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/top.ts", "export const Top = 1;\n");
    write_file(dir.path(), "src/nested/deep.ts", "export const Deep = 2;\n");
    write_file(dir.path(), "src/internal/priv.ts", "export const Priv = 3;\n");

    generate(Some(NapiOptions {
        entry: Some(HashMap::from([(
            "index".to_owned(),
            NapiEntryOverride { depth: Some("shallow".to_owned()), exclude_dirs: None },
        )])),
        ..base_options(&dir)
    }))
    .unwrap();
    let shallow_out = read_file(dir.path(), "src/index.ts");
    assert!(shallow_out.contains("Top"));
    assert!(!shallow_out.contains("Deep"));
    assert!(!shallow_out.contains("Priv"));

    generate(Some(NapiOptions {
        entry: Some(HashMap::from([(
            "index".to_owned(),
            NapiEntryOverride { depth: Some("recursive".to_owned()), exclude_dirs: Some(vec!["internal".to_owned()]) },
        )])),
        ..base_options(&dir)
    }))
    .unwrap();
    let excl_dir_out = read_file(dir.path(), "src/index.ts");
    assert!(excl_dir_out.contains("Top"));
    assert!(excl_dir_out.contains("Deep"));
    assert!(!excl_dir_out.contains("Priv"));

    // 13. workspace.entries ("config" vs "package-json")
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "firkin.toml", "[entries]\nindex = \"src/from-toml.ts\"\n");
    write_file(dir.path(), "package.json", r#"{ "exports": { ".": "./src/from-pkg.ts" } }"#);
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    let cfg_mode = explain(
        Some(NapiOptions {
            workspace: Some(NapiWorkspaceOptions { entries: Some("config".to_owned()) }),
            ..base_options(&dir)
        }),
        None,
    )
    .unwrap();
    assert_eq!(cfg_mode.entries[0].output, "src/from-toml.ts");

    let pkg_mode = explain(
        Some(NapiOptions {
            workspace: Some(NapiWorkspaceOptions { entries: Some("package-json".to_owned()) }),
            ..base_options(&dir)
        }),
        None,
    )
    .unwrap();
    assert_eq!(pkg_mode.entries[0].output, "src/from-pkg.ts");
}

#[test]
fn explain_outside_territory_and_clear_cache_and_non_barrel_error() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    write_file(dir.path(), "README.md", "# demo\n");
    write_file(dir.path(), "src/index.ts", "export function custom() { return 1; }\n");

    clear_cache();
    let outside = explain(Some(base_options(&dir)), Some("README.md".to_owned())).unwrap();
    let fq = outside.file_query.unwrap();
    assert!(!fq.included);
    assert_eq!(fq.excluded_by.as_deref(), Some("outside all entry territories"));

    let abs_outside =
        explain(Some(base_options(&dir)), Some(dir.path().join("README.md").to_string_lossy().into_owned())).unwrap();
    assert!(!abs_outside.file_query.unwrap().included);

    let err = generate(Some(base_options(&dir))).unwrap_err();
    assert!(err.reason.contains("refusing to overwrite non-barrel file"));
}

#[test]
fn explicit_missing_config_and_workspace_root_entries_mode_propagate() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n");
    write_file(dir.path(), "firkin.toml", "[workspace]\nentries = \"package-json\"\n");
    write_file(
        dir.path(),
        "packages/sdk/package.json",
        r#"{ "name": "@acme/sdk", "sideEffects": false, "exports": { ".": "./src/public.ts" } }"#,
    );
    write_file(dir.path(), "packages/sdk/tsconfig.json", "{}\n");
    write_file(dir.path(), "packages/sdk/src/client.ts", "export const Client = 1;\n");

    let pkg_cwd = dir.path().join("packages/sdk").to_string_lossy().into_owned();

    // Missing explicit config fails both with and without config overlay options.
    let missing_direct = generate(Some(NapiOptions {
        cwd: Some(pkg_cwd.clone()),
        config: Some("missing.toml".to_owned()),
        ..NapiOptions::default()
    }));
    assert!(missing_direct.is_err());

    let missing_overlay = generate(Some(NapiOptions {
        cwd: Some(pkg_cwd.clone()),
        config: Some("missing.toml".to_owned()),
        exclude: Some(vec!["**/*.mock.ts".to_owned()]),
        ..NapiOptions::default()
    }));
    assert!(missing_overlay.is_err());

    // Workspace root `[workspace] entries = "package-json"` propagates to member packages.
    let explained = explain(Some(NapiOptions { cwd: Some(pkg_cwd.clone()), ..NapiOptions::default() }), None).unwrap();
    assert_eq!(explained.entries[0].output, "src/public.ts");

    // Combined `[defaults]` + `[workspace] entries = "package-json"` propagates both.
    write_file(dir.path(), "firkin.toml", "[defaults]\nheader = false\n\n[workspace]\nentries = \"package-json\"\n");
    let generated = generate(Some(NapiOptions { cwd: Some(pkg_cwd.clone()), ..NapiOptions::default() })).unwrap();
    assert_eq!(generated.entries[0].file, "src/public.ts");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("packages/sdk/src/public.ts")).unwrap(),
        "export { Client } from \"./client\";\n"
    );

    // Passing workspace.entries = "config" overrides workspace root `package-json` even without project firkin.toml.
    let overridden_ws_only = explain(
        Some(NapiOptions {
            cwd: Some(pkg_cwd.clone()),
            workspace: Some(NapiWorkspaceOptions { entries: Some("config".to_owned()) }),
            ..NapiOptions::default()
        }),
        None,
    )
    .unwrap();
    assert_eq!(overridden_ws_only.entries[0].output, "src/index.ts");

    // Passing workspace.entries = "config" overrides a project firkin.toml that opted into "package-json".
    write_file(
        dir.path(),
        "packages/sdk/firkin.toml",
        "entries = \"package-json\"\n[workspace]\nentries = \"package-json\"\n",
    );
    let overridden = explain(
        Some(NapiOptions {
            cwd: Some(pkg_cwd),
            workspace: Some(NapiWorkspaceOptions { entries: Some("config".to_owned()) }),
            ..NapiOptions::default()
        }),
        None,
    )
    .unwrap();
    assert_eq!(overridden.entries[0].output, "src/index.ts");
}

#[test]
fn default_entries_yield_to_firkin_toml_and_explain_normalizes_dotdot() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "tsconfig.json", "{}\n");
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    write_file(dir.path(), "src/alt/b.ts", "export const B = 2;\n");

    let fallback = HashMap::from([("alt".to_owned(), "src/alt/index.ts".to_owned())]);
    // Without firkin.toml, default_entries wins over built-in src/index.ts.
    let res1 =
        explain(Some(NapiOptions { default_entries: Some(fallback.clone()), ..base_options(&dir) }), None).unwrap();
    assert_eq!(res1.entries[0].output, "src/alt/index.ts");

    // With firkin.toml [entries], firkin.toml beats default_entries.
    write_file(dir.path(), "firkin.toml", "[entries]\nindex = \"src/index.ts\"\n");
    let res2 = explain(
        Some(NapiOptions { default_entries: Some(fallback), ..base_options(&dir) }),
        Some("./src/sub/../a.ts".to_owned()),
    )
    .unwrap();
    assert_eq!(res2.entries[0].output, "src/index.ts");
    let fq = res2.file_query.unwrap();
    assert_eq!(fq.path, "src/a.ts");
    assert!(fq.included);

    // Relative cwd resolves cleanly to an absolute path in ParsedOptions.
    let rel_parsed =
        ParsedOptions::try_from(&NapiOptions { cwd: Some(".".to_owned()), ..NapiOptions::default() }).unwrap();
    assert!(rel_parsed.cwd.is_absolute());

    // firkin.toml `enabled = false` skips generate/verify unless JS options explicitly pass `enabled: true`.
    let disabled_dir = TempDir::new().unwrap();
    write_file(disabled_dir.path(), "firkin.toml", "enabled = false\n");
    write_file(disabled_dir.path(), "src/a.ts", "export const A = 1;\n");
    let skipped_gen = generate(Some(base_options(&disabled_dir))).unwrap();
    assert_eq!(skipped_gen.written, 0);
    assert_eq!(skipped_gen.entries.len(), 0);
    assert!(!disabled_dir.path().join("src/index.ts").exists());
    let skipped_ver = verify(Some(base_options(&disabled_dir))).unwrap();
    assert!(skipped_ver.in_sync);
    assert_eq!(skipped_ver.entries.len(), 0);

    let forced_enabled = generate(Some(NapiOptions { enabled: Some(true), ..base_options(&disabled_dir) })).unwrap();
    assert_eq!(forced_enabled.written, 1);
    assert!(disabled_dir.path().join("src/index.ts").is_file());
}
