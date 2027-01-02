use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use firkin::types::{CyclePolicy, DepthMode, EntriesMode, OverrideSource, SpecifierExtension, TypeFormat};
use firkin::{EntryOverride, Session, canonicalize_best_effort};
use napi::{Status, Task};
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
        verbose: Some(true),
        exclude: Some(vec!["**/*.stories.ts".to_owned()]),
        omit: Some(vec!["legacy".to_owned()]),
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
    assert_eq!(parsed.overrides.source, OverrideSource::Programmatic);
    assert_eq!(parsed.overrides.tsconfig.as_deref(), Some("tsconfig.build.json"));
    assert_eq!(parsed.overrides.type_format, Some(TypeFormat::Modifier));
    assert_eq!(parsed.overrides.strip_internal, Some(true));
    assert_eq!(parsed.overrides.specifier_extension, Some(SpecifierExtension::Js));
    assert_eq!(parsed.overrides.cycles, Some(CyclePolicy::Error));
    assert_eq!(parsed.overrides.header, Some(false));
    assert!(parsed.force);
    assert!(parsed.verbose);
    assert_eq!(parsed.overrides.enabled, Some(false));
    assert_eq!(parsed.overrides.exclude, Some(vec!["**/*.stories.ts".to_owned()]));
    assert_eq!(parsed.overrides.omit, Some(vec!["legacy".to_owned()]));
    assert_eq!(parsed.overrides.skip, Some(vec!["icons".to_owned()]));
    assert_eq!(parsed.overrides.entries.get("index").map(String::as_str), Some("src/index.ts"));
    assert_eq!(parsed.overrides.fallback_entries.get("fallback").map(String::as_str), Some("src/fallback.ts"));
    assert_eq!(
        parsed.overrides.entry.get("index"),
        Some(&EntryOverride {
            depth: Some(DepthMode::DirectoryModules),
            exclude_dirs: Some(vec!["internal".to_owned()]),
        })
    );
    assert_eq!(parsed.overrides.entries_mode, Some(EntriesMode::PackageJson));
}

#[test]
fn try_from_rejects_unknown_enum_strings_across_all_entry_points() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const a = 1;\n");

    let invalid_cases: Vec<(&str, NapiOptions)> = vec![
        (
            "[firkin::config::invalid_value] invalid value `inline-type` for `type_format`; expected one of: declaration, modifier",
            NapiOptions { type_format: Some("inline-type".to_owned()), ..base_options(&dir) },
        ),
        (
            "[firkin::config::invalid_value] invalid value `mjs` for `specifier_extension`; expected one of: auto, none, js, ts",
            NapiOptions { specifier_extension: Some("mjs".to_owned()), ..base_options(&dir) },
        ),
        (
            "[firkin::config::invalid_value] invalid value `fatal` for `cycles`; expected one of: warn, error, off",
            NapiOptions { cycles: Some("fatal".to_owned()), ..base_options(&dir) },
        ),
        (
            "[firkin::config::invalid_value] invalid value `deepest` for `depth`; expected one of: recursive, shallow, directory-modules",
            NapiOptions {
                entry: Some(HashMap::from([(
                    "index".to_owned(),
                    NapiEntryOverride { depth: Some("deepest".to_owned()), exclude_dirs: None },
                )])),
                ..base_options(&dir)
            },
        ),
        (
            "[firkin::config::invalid_value] invalid value `magic` for `workspace.entries`; expected one of: config, package-json",
            NapiOptions {
                workspace: Some(NapiWorkspaceOptions { entries: Some("magic".to_owned()) }),
                ..base_options(&dir)
            },
        ),
    ];

    for (expected_reason, opts) in invalid_cases {
        let gen_err = generate(Some(opts.clone())).unwrap_err();
        assert_eq!(gen_err.status, Status::InvalidArg);
        assert_eq!(gen_err.reason, expected_reason);

        let verify_err = verify(Some(opts.clone())).unwrap_err();
        assert_eq!(verify_err.status, Status::InvalidArg);
        assert_eq!(verify_err.reason, expected_reason);

        let explain_err = explain(Some(opts), None).unwrap_err();
        assert_eq!(explain_err.status, Status::InvalidArg);
        assert_eq!(explain_err.reason, expected_reason);
    }
}

#[test]
fn try_from_rejects_empty_paths_and_entry_names() {
    let empty_cwd =
        ParsedOptions::try_from(&NapiOptions { cwd: Some("   ".to_owned()), ..NapiOptions::default() }).unwrap_err();
    assert_eq!(empty_cwd.status, Status::InvalidArg);
    assert_eq!(
        empty_cwd.reason,
        "[firkin::config::invalid_value] invalid value `   ` for `cwd`; expected one of: non-empty directory path"
    );

    let dir = TempDir::new().unwrap();
    let empty_config =
        ParsedOptions::try_from(&NapiOptions { config: Some(String::new()), ..base_options(&dir) }).unwrap_err();
    assert_eq!(empty_config.status, Status::InvalidArg);
    assert_eq!(
        empty_config.reason,
        "[firkin::config::invalid_value] invalid value `` for `config`; expected one of: non-empty config file path"
    );

    let empty_entry_key = ParsedOptions::try_from(&NapiOptions {
        entries: Some(HashMap::from([(String::new(), "src/index.ts".to_owned())])),
        ..base_options(&dir)
    })
    .unwrap_err();
    assert_eq!(empty_entry_key.status, Status::InvalidArg);
    assert_eq!(
        empty_entry_key.reason,
        "[firkin::config::invalid_value] invalid value `` for `entries`; expected one of: non-empty entry name"
    );

    let empty_entry_val = ParsedOptions::try_from(&NapiOptions {
        entries: Some(HashMap::from([("index".to_owned(), "  ".to_owned())])),
        ..base_options(&dir)
    })
    .unwrap_err();
    assert_eq!(empty_entry_val.status, Status::InvalidArg);
    assert_eq!(
        empty_entry_val.reason,
        "[firkin::config::invalid_value] invalid value `  ` for `entries.index`; expected one of: non-empty barrel output path"
    );
}

#[test]
fn generate_verify_explain_per_run_stats_and_clear_cache_end_to_end() {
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
    assert_eq!(first.skipped_files.get("default floor (test/story/spec/.d.ts)"), Some(&1));
    assert_eq!(first.stats, NapiRunStats { files_scanned: 1, files_parsed: 1, cache_hits: 0, resolvers_created: 1 });

    // Second run reports per-run delta stats (0 freshly parsed, 1 cache hit, 0 new resolvers).
    let second = generate_with_session(&session, Some(&opts)).unwrap();
    assert_eq!(second.written, 0);
    assert_eq!(second.unchanged, 1);
    assert!(!second.entries[0].changed);
    assert_eq!(second.stats, NapiRunStats { files_scanned: 1, files_parsed: 0, cache_hits: 1, resolvers_created: 0 });

    let verified = verify_with_session(&session, Some(&opts)).unwrap();
    assert!(verified.in_sync);
    assert_eq!(verified.stale, 0);
    assert_eq!(verified.entries.len(), 1);
    assert!(verified.entries[0].in_sync);
    assert_eq!(verified.entries[0].diff, "");
    assert_eq!(verified.entries[0].missing_exports, Vec::<String>::new());
    assert_eq!(verified.entries[0].extra_exports, Vec::<String>::new());
    assert_eq!(verified.stats, NapiRunStats { files_scanned: 1, files_parsed: 0, cache_hits: 1, resolvers_created: 0 });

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
    assert_eq!(explained.settings.len(), 9);
    assert_eq!(explained.settings[0].setting, "tsconfig");
    assert_eq!(explained.settings[6].setting, "exclude");
    assert_eq!(explained.settings[7].setting, "omit");
    assert_eq!(explained.settings[8].setting, "enabled");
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
    assert_eq!(fq.diagnostics, None);

    let abs_excluded = dir.path().join("src/alpha.test.ts").to_string_lossy().into_owned();
    let explained_excluded = explain_with_session(&session, Some(&opts), Some(&abs_excluded)).unwrap();
    let fq_ex = explained_excluded.file_query.unwrap();
    assert_eq!(fq_ex.path, "src/alpha.test.ts");
    assert!(!fq_ex.included);
    assert_eq!(fq_ex.excluded_by.as_deref(), Some("default floor (test/story/spec/.d.ts)"));

    // Clear cache forces fresh parse and resolver load in the next per-run delta.
    session.clear_cache();
    let after_clear = generate_with_session(&session, Some(&opts)).unwrap();
    assert_eq!(after_clear.written, 1);
    assert_eq!(
        after_clear.stats,
        NapiRunStats { files_scanned: 1, files_parsed: 1, cache_hits: 0, resolvers_created: 1 }
    );

    clear_cache().unwrap();
    let via_global = generate(Some(opts)).unwrap();
    assert_eq!(via_global.unchanged, 1);
}

#[test]
fn verify_wire_result_and_explain_file_query_include_diagnostics() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const Dup = 1;\n");
    write_file(dir.path(), "src/b.ts", "export const Dup = 2;\n");

    let opts = base_options(&dir);
    let generated = generate(Some(opts.clone())).unwrap();
    assert_eq!(generated.diagnostics.len(), 1);
    assert_eq!(generated.diagnostics[0].code, "export.duplicate");
    assert_eq!(generated.diagnostics[0].level, "warn");

    let verified = verify(Some(opts.clone())).unwrap();
    assert!(verified.in_sync);
    assert_eq!(verified.entries[0].diagnostics.len(), 1);
    assert_eq!(verified.entries[0].diagnostics[0].code, "export.duplicate");
    assert_eq!(verified.diagnostics.len(), 1);
    assert_eq!(verified.diagnostics[0].code, "export.duplicate");

    let explained = explain(Some(opts), Some("src/b.ts".to_owned())).unwrap();
    let fq = explained.file_query.unwrap();
    let file_diags = fq.diagnostics.unwrap();
    assert_eq!(file_diags.len(), 1);
    assert_eq!(file_diags[0].code, "export.duplicate");
}

#[test]
fn option_type_format_changes_real_output() {
    // 1. typeFormat ("declaration" vs "modifier")
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/item.ts", "export const Item = 1;\nexport type ItemType = string;\n");
    generate(Some(NapiOptions { type_format: Some("declaration".to_owned()), ..base_options(&dir) })).unwrap();
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { Item } from \"./item\";\nexport type { ItemType } from \"./item\";\n"
    );
    generate(Some(NapiOptions { type_format: Some("modifier".to_owned()), ..base_options(&dir) })).unwrap();
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { Item, type ItemType } from \"./item\";\n"
    );
}

#[test]
fn option_strip_internal_changes_real_output() {
    // 2. stripInternal (false vs true)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/api.ts", "export const Pub = 1;\n/** @internal */\nexport const Secret = 2;\n");
    generate(Some(NapiOptions { strip_internal: Some(false), ..base_options(&dir) })).unwrap();
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { Pub, Secret } from \"./api\";\n"
    );
    generate(Some(NapiOptions { strip_internal: Some(true), ..base_options(&dir) })).unwrap();
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { Pub } from \"./api\";\n"
    );
}

#[test]
fn option_specifier_extension_changes_real_output() {
    // 3. specifierExtension ("none" vs "js" vs "ts")
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/mod.ts", "export const M = 1;\n");
    generate(Some(NapiOptions { specifier_extension: Some("none".to_owned()), ..base_options(&dir) })).unwrap();
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { M } from \"./mod\";\n"
    );
    generate(Some(NapiOptions { specifier_extension: Some("js".to_owned()), ..base_options(&dir) })).unwrap();
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { M } from \"./mod.js\";\n"
    );
    generate(Some(NapiOptions { specifier_extension: Some("ts".to_owned()), ..base_options(&dir) })).unwrap();
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { M } from \"./mod.ts\";\n"
    );
}

#[test]
fn option_header_changes_real_output() {
    // 4. header (true vs false)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    generate(Some(NapiOptions { header: Some(true), ..base_options(&dir) })).unwrap();
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { A } from \"./a\";\n"
    );
    generate(Some(NapiOptions { header: Some(false), ..base_options(&dir) })).unwrap();
    assert_eq!(read_file(dir.path(), "src/index.ts"), "export { A } from \"./a\";\n");
}

#[test]
fn option_cycles_changes_real_output() {
    // 5. cycles ("warn" vs "error" vs "off")
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/index.ts", "// Generated by firkin. Do not edit.\nexport { A } from \"./a\";\n");
    write_file(dir.path(), "src/a.ts", "import { B } from \"./index\";\nexport const A = B;\nexport const B = 1;\n");
    let warn_res = generate(Some(NapiOptions { cycles: Some("warn".to_owned()), ..base_options(&dir) })).unwrap();
    let err_res = generate(Some(NapiOptions { cycles: Some("error".to_owned()), ..base_options(&dir) })).unwrap();
    let off_res = generate(Some(NapiOptions { cycles: Some("off".to_owned()), ..base_options(&dir) })).unwrap();
    assert_eq!(warn_res.diagnostics[0].code, "cycle.barrel-self-import");
    assert_eq!(warn_res.diagnostics[0].level, "warn");
    assert_eq!(err_res.diagnostics[0].code, "cycle.barrel-self-import");
    assert_eq!(err_res.diagnostics[0].level, "error");
    assert_eq!(off_res.diagnostics, Vec::new());
}

#[test]
fn option_force_changes_real_output() {
    // 6. force (false refuses non-barrel overwrite with stable code prefix, true overwrites)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    write_file(dir.path(), "src/index.ts", "const handWritten = 42;\nconsole.log(handWritten);\n");
    let refused = generate(Some(NapiOptions { force: Some(false), ..base_options(&dir) })).unwrap_err();
    assert_eq!(refused.status, Status::GenericFailure);
    let canon_index = canonicalize_best_effort(&Utf8PathBuf::from(format!("{}/src/index.ts", dir_str(&dir))));
    assert_eq!(
        refused.reason,
        format!("[firkin::write::non_barrel_target] refusing to overwrite non-barrel file {canon_index}")
    );
    let forced = generate(Some(NapiOptions { force: Some(true), ..base_options(&dir) })).unwrap();
    assert_eq!(forced.written, 1);
}

#[test]
fn option_enabled_changes_real_output() {
    // 7. enabled (false skips writing/verifying and emits `project.disabled` info diagnostic)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    let disabled_gen = generate(Some(NapiOptions { enabled: Some(false), ..base_options(&dir) })).unwrap();
    assert_eq!(disabled_gen.written, 0);
    assert_eq!(disabled_gen.entries.len(), 0);
    assert_eq!(disabled_gen.diagnostics.len(), 1);
    assert_eq!(disabled_gen.diagnostics[0].code, "project.disabled");
    assert!(!dir.path().join("src/index.ts").exists());
    let disabled_ver = verify(Some(NapiOptions { enabled: Some(false), ..base_options(&dir) })).unwrap();
    assert!(disabled_ver.in_sync);
    assert_eq!(disabled_ver.entries.len(), 0);
    assert_eq!(disabled_ver.diagnostics[0].code, "project.disabled");
}

#[test]
fn option_tsconfig_changes_real_output() {
    // 8. tsconfig (switches auto specifierExtension via NodeNext + package type=module)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "package.json", r#"{ "type": "module" }"#);
    write_file(dir.path(), "tsconfig.bundler.json", r#"{ "compilerOptions": { "moduleResolution": "Bundler" } }"#);
    write_file(dir.path(), "tsconfig.node.json", r#"{ "compilerOptions": { "moduleResolution": "NodeNext" } }"#);
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    generate(Some(NapiOptions { tsconfig: Some("tsconfig.bundler.json".to_owned()), ..base_options(&dir) })).unwrap();
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { A } from \"./a\";\n"
    );
    generate(Some(NapiOptions { tsconfig: Some("tsconfig.node.json".to_owned()), ..base_options(&dir) })).unwrap();
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { A } from \"./a.js\";\n"
    );
}

#[test]
fn option_config_changes_real_output() {
    // 9. config (explicit firkin.toml path)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "alt-firkin.toml", "header = false\ntype_format = \"modifier\"\n");
    write_file(dir.path(), "src/a.ts", "export const A = 1;\nexport type AT = string;\n");
    generate(Some(NapiOptions { config: Some("alt-firkin.toml".to_owned()), ..base_options(&dir) })).unwrap();
    assert_eq!(read_file(dir.path(), "src/index.ts"), "export { A, type AT } from \"./a\";\n");
}

#[test]
fn option_entries_and_skip_changes_real_output() {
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
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { A } from \"./a\";\n"
    );
}

#[test]
fn option_exclude_changes_real_output() {
    // 11. exclude (project-relative globs, reporting programmatic provenance while keeping firkin.toml provenance for header)
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "firkin.toml", "header = false\n");
    write_file(dir.path(), "src/keep.ts", "export const Keep = 1;\n");
    write_file(dir.path(), "src/drop.ts", "export const Drop = 2;\n");
    generate(Some(NapiOptions { exclude: Some(vec!["**/drop.ts".to_owned()]), ..base_options(&dir) })).unwrap();
    assert_eq!(read_file(dir.path(), "src/index.ts"), "export { Keep } from \"./keep\";\n");
    let exp = explain(Some(NapiOptions { exclude: Some(vec!["**/drop.ts".to_owned()]), ..base_options(&dir) }), None)
        .unwrap();
    let header_setting = exp.settings.iter().find(|s| s.setting == "header").unwrap();
    let canon_cfg = canonicalize_best_effort(&Utf8PathBuf::from(format!("{}/firkin.toml", dir_str(&dir))));
    assert_eq!(header_setting.source, canon_cfg.as_str());
    let exclude_setting = exp.settings.iter().find(|s| s.setting == "exclude").unwrap();
    assert_eq!(exclude_setting.value, "**/drop.ts");
    assert_eq!(exclude_setting.source, "programmatic option");
}

#[test]
fn option_entry_overrides_changes_real_output() {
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
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { Top } from \"./top\";\n"
    );

    generate(Some(NapiOptions {
        entry: Some(HashMap::from([(
            "index".to_owned(),
            NapiEntryOverride { depth: Some("recursive".to_owned()), exclude_dirs: Some(vec!["internal".to_owned()]) },
        )])),
        ..base_options(&dir)
    }))
    .unwrap();
    assert_eq!(
        read_file(dir.path(), "src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { Deep } from \"./nested/deep\";\nexport { Top } from \"./top\";\n"
    );
}

#[test]
fn option_workspace_entries_and_verbose_changes_real_output() {
    // 13. workspace.entries ("config" vs "package-json") never overwrites explicit `[entries]` in firkin.toml
    let dir = TempDir::new().unwrap();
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
    assert_eq!(cfg_mode.entries[0].output, "src/index.ts");

    let pkg_mode = explain(
        Some(NapiOptions {
            workspace: Some(NapiWorkspaceOptions { entries: Some("package-json".to_owned()) }),
            ..base_options(&dir)
        }),
        None,
    )
    .unwrap();
    assert_eq!(pkg_mode.entries[0].output, "src/from-pkg.ts");

    // Once firkin.toml defines explicit `[entries]`, workspace.entries = "package-json" yields to it.
    write_file(dir.path(), "firkin.toml", "[entries]\nindex = \"src/from-toml.ts\"\n");
    let explicit_wins = explain(
        Some(NapiOptions {
            workspace: Some(NapiWorkspaceOptions { entries: Some("package-json".to_owned()) }),
            ..base_options(&dir)
        }),
        None,
    )
    .unwrap();
    assert_eq!(explicit_wins.entries[0].output, "src/from-toml.ts");

    // 14. verbose: true exposes derived.* diagnostics
    let verbose_res = generate(Some(NapiOptions { verbose: Some(true), ..base_options(&dir) })).unwrap();
    assert!(verbose_res.diagnostics.iter().any(|d| d.code == "derived.specifier-extension"));
}

#[test]
fn explain_outside_territory_and_clear_cache_and_non_barrel_error() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const A = 1;\n");
    write_file(dir.path(), "README.md", "# demo\n");
    write_file(dir.path(), "src/index.ts", "export function custom() { return 1; }\n");

    clear_cache().unwrap();
    let outside = explain(Some(base_options(&dir)), Some("README.md".to_owned())).unwrap();
    let fq = outside.file_query.unwrap();
    assert!(!fq.included);
    assert_eq!(fq.excluded_by.as_deref(), Some("outside all entry territories"));

    let abs_outside =
        explain(Some(base_options(&dir)), Some(dir.path().join("README.md").to_string_lossy().into_owned())).unwrap();
    assert!(!abs_outside.file_query.unwrap().included);

    let err = generate(Some(base_options(&dir))).unwrap_err();
    assert_eq!(err.status, Status::GenericFailure);
    let canon_index = canonicalize_best_effort(&Utf8PathBuf::from(format!("{}/src/index.ts", dir_str(&dir))));
    assert_eq!(
        err.reason,
        format!("[firkin::write::non_barrel_target] refusing to overwrite non-barrel file {canon_index}")
    );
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

    // Missing explicit config fails with [firkin::io] both with and without extra overrides.
    let missing_direct = generate(Some(NapiOptions {
        cwd: Some(pkg_cwd.clone()),
        config: Some("missing.toml".to_owned()),
        ..NapiOptions::default()
    }))
    .unwrap_err();
    assert_eq!(missing_direct.status, Status::GenericFailure);
    assert!(missing_direct.reason.starts_with("[firkin::io] failed to read "));

    let missing_overlay = generate(Some(NapiOptions {
        cwd: Some(pkg_cwd.clone()),
        config: Some("missing.toml".to_owned()),
        exclude: Some(vec!["**/*.mock.ts".to_owned()]),
        ..NapiOptions::default()
    }))
    .unwrap_err();
    assert_eq!(missing_overlay.status, Status::GenericFailure);
    assert!(missing_overlay.reason.starts_with("[firkin::io] failed to read "));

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
    let res1 =
        explain(Some(NapiOptions { default_entries: Some(fallback.clone()), ..base_options(&dir) }), None).unwrap();
    assert_eq!(res1.entries[0].output, "src/alt/index.ts");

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

    let rel_parsed =
        ParsedOptions::try_from(&NapiOptions { cwd: Some(".".to_owned()), ..NapiOptions::default() }).unwrap();
    assert!(rel_parsed.cwd.is_absolute());

    // firkin.toml `enabled = false` skips generate/verify and emits `project.disabled` unless overridden.
    let disabled_dir = TempDir::new().unwrap();
    write_file(disabled_dir.path(), "firkin.toml", "enabled = false\n");
    write_file(disabled_dir.path(), "src/a.ts", "export const A = 1;\n");
    let skipped_gen = generate(Some(base_options(&disabled_dir))).unwrap();
    assert_eq!(skipped_gen.written, 0);
    assert_eq!(skipped_gen.entries.len(), 0);
    assert_eq!(skipped_gen.diagnostics[0].code, "project.disabled");
    assert!(!disabled_dir.path().join("src/index.ts").exists());
    let skipped_ver = verify(Some(base_options(&disabled_dir))).unwrap();
    assert!(skipped_ver.in_sync);
    assert_eq!(skipped_ver.entries.len(), 0);
    assert_eq!(skipped_ver.diagnostics[0].code, "project.disabled");

    let forced_enabled = generate(Some(NapiOptions { enabled: Some(true), ..base_options(&disabled_dir) })).unwrap();
    assert_eq!(forced_enabled.written, 1);
    assert!(disabled_dir.path().join("src/index.ts").is_file());
    let explained_enabled =
        explain(Some(NapiOptions { enabled: Some(true), ..base_options(&disabled_dir) }), None).unwrap();
    let enabled_row = explained_enabled.settings.iter().find(|s| s.setting == "enabled").unwrap();
    assert_eq!((enabled_row.value.as_str(), enabled_row.source.as_str()), ("true", "programmatic option"));

    // A plugin `skip` list replaces the file's list; `skip: []` clears it.
    write_file(
        disabled_dir.path(),
        "firkin.toml",
        "skip = [\"server\"]\n\n[entries]\nindex = \"src/index.ts\"\nserver = \"src/server/index.ts\"\n",
    );
    write_file(disabled_dir.path(), "src/server/s.ts", "export const S = 1;\n");
    let cleared = generate(Some(NapiOptions { skip: Some(Vec::new()), ..base_options(&disabled_dir) })).unwrap();
    let names: Vec<&str> = cleared.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["index", "server"]);
}

#[test]
fn shared_session_gives_the_same_barrel_as_a_fresh_one_after_entries_change() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "tsconfig.json", "{}\n");
    write_file(dir.path(), "src/x.ts", "export const X = 1;\nexport * from \"./index\";\n");
    write_file(dir.path(), "src/index.ts", "export const Y = 1;\n");
    let with_barrel = |output: &str| NapiOptions {
        entries: Some(HashMap::from([("main".to_owned(), output.to_owned())])),
        header: Some(false),
        force: Some(true),
        ..base_options(&dir)
    };

    let session = Session::new();
    drop(generate_with_session(&session, Some(&with_barrel("src/other.ts"))).unwrap());
    assert_eq!(read_file(dir.path(), "src/other.ts"), "export { Y } from \"./index\";\nexport { X } from \"./x\";\n");

    // The barrel moves to `src/index.ts`: `x.ts` no longer re-exports it, exactly as a fresh session decides.
    fs::remove_file(dir.path().join("src/other.ts")).unwrap();
    let warm = generate_with_session(&session, Some(&with_barrel("src/index.ts"))).unwrap();
    assert_eq!(read_file(dir.path(), "src/index.ts"), "export { X } from \"./x\";\n");
    assert_eq!(warm.omitted_exports, BTreeMap::from([("own barrel".to_owned(), 1)]));
    let fresh = generate_with_session(&Session::new(), Some(&with_barrel("src/index.ts"))).unwrap();
    assert_eq!((fresh.written, fresh.omitted_exports), (0, warm.omitted_exports));
}

fn canonical_dir(dir: &TempDir) -> Utf8PathBuf {
    canonicalize_best_effort(&Utf8PathBuf::from(dir_str(dir)))
}

#[test]
fn generate_result_carries_root_and_sorted_plan_inputs() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "tsconfig.json", r#"{ "compilerOptions": { "moduleResolution": "Bundler" } }"#);
    write_file(dir.path(), "src/alpha.ts", "export * from \"../shared/beta\";\n");
    write_file(dir.path(), "shared/beta.ts", "export const Beta = 1;\n");
    write_file(dir.path(), "README.md", "not an input\n");

    let result = generate_with_session(&Session::new(), Some(&base_options(&dir))).unwrap();

    let root = canonical_dir(&dir);
    assert_eq!(result.root, root.as_str());
    let expected: Vec<String> =
        ["firkin.toml", "package.json", "shared/beta.ts", "src", "src/alpha.ts", "tsconfig.json"]
            .iter()
            .map(|rel| root.join(rel).as_str().to_owned())
            .collect();
    assert_eq!(result.inputs, expected);
}

fn write_two_member_workspace(dir: &TempDir) {
    write_file(dir.path(), "pnpm-workspace.yaml", "packages:\n  - \"packages/*\"\n");
    write_file(dir.path(), "package.json", r#"{ "name": "root", "private": true }"#);
    for name in ["a", "b"] {
        write_file(dir.path(), &format!("packages/{name}/package.json"), r#"{ "name": "m", "main": "dist/index.js" }"#);
        write_file(dir.path(), &format!("packages/{name}/tsconfig.json"), "{}");
        write_file(
            dir.path(),
            &format!("packages/{name}/src/{name}.ts"),
            &format!("export const {} = 1;\n", name.to_uppercase()),
        );
    }
}

#[test]
fn generate_at_a_workspace_root_runs_every_member_like_the_cli() {
    let dir = TempDir::new().unwrap();
    write_two_member_workspace(&dir);

    let result = generate_with_session(&Session::new(), Some(&base_options(&dir))).unwrap();

    let root = canonical_dir(&dir);
    assert_eq!(result.root, root.as_str());
    let files: Vec<&str> = result.entries.iter().map(|entry| entry.file.as_str()).collect();
    assert_eq!(files, vec!["packages/a/src/index.ts", "packages/b/src/index.ts"]);
    assert_eq!(result.written, 2);
    assert_eq!(
        read_file(dir.path(), "packages/b/src/index.ts"),
        "// Generated by firkin. Do not edit.\nexport { B } from \"./b\";\n"
    );
    assert!(result.inputs.contains(&root.join("packages/a/src/a.ts").as_str().to_owned()));
    assert!(result.inputs.contains(&root.join("packages/b/src/b.ts").as_str().to_owned()));

    let verified = verify_with_session(&Session::new(), Some(&base_options(&dir))).unwrap();
    assert!(verified.in_sync);
    assert_eq!(verified.entries.len(), 2);
}

#[test]
fn generate_at_a_workspace_root_lists_failed_members_member_dirs_and_markers() {
    let dir = TempDir::new().unwrap();
    write_two_member_workspace(&dir);
    write_file(dir.path(), "packages/b/firkin.toml", "bogus_key = 1\n");

    let result = generate_with_session(&Session::new(), Some(&base_options(&dir))).unwrap();

    let root = canonical_dir(&dir);
    let files: Vec<&str> = result.entries.iter().map(|entry| entry.file.as_str()).collect();
    assert_eq!(files, vec!["packages/a/src/index.ts"]);
    assert_eq!(result.unplanned_roots, vec![root.join("packages/b").as_str().to_owned()]);
    assert_eq!(result.member_parent_dirs, vec![root.join("packages").as_str().to_owned()]);
    let markers: Vec<String> = ["firkin.toml", "pnpm-workspace.yaml", "package.json", ".moon/workspace.yml"]
        .iter()
        .map(|name| root.join(name).as_str().to_owned())
        .collect();
    assert_eq!(result.workspace_markers, markers);
}

#[test]
fn bundler_fallback_entries_keep_a_workspace_root_a_single_project() {
    let dir = TempDir::new().unwrap();
    write_two_member_workspace(&dir);
    write_file(dir.path(), "lib/main.ts", "export const Main = 1;\n");
    let opts = NapiOptions {
        default_entries: Some(HashMap::from([("index".to_owned(), "lib/index.ts".to_owned())])),
        ..base_options(&dir)
    };

    let result = generate_with_session(&Session::new(), Some(&opts)).unwrap();

    let files: Vec<&str> = result.entries.iter().map(|entry| entry.file.as_str()).collect();
    assert_eq!(files, vec!["lib/index.ts"]);
    assert_eq!(result.unplanned_roots, Vec::<String>::new());
    assert_eq!(result.member_parent_dirs, Vec::<String>::new());
    assert_eq!(result.workspace_markers, Vec::<String>::new());
}

#[test]
fn explain_at_a_workspace_root_is_a_usage_error_naming_the_fix() {
    let dir = TempDir::new().unwrap();
    write_two_member_workspace(&dir);

    let err = explain_with_session(&Session::new(), Some(&base_options(&dir)), None).unwrap_err();

    assert_eq!(err.status, Status::InvalidArg);
    assert_eq!(
        err.reason,
        format!(
            "[firkin::usage] `{}` is a workspace root; explain covers one project, so pass the `cwd` of a member project",
            canonical_dir(&dir)
        )
    );
}

#[test]
fn contain_panic_turns_a_panic_into_a_generic_failure() {
    let err = contain_panic::<()>(|| panic!("boom")).unwrap_err();
    assert_eq!(err.status, Status::GenericFailure);
    assert_eq!(err.reason, "firkin panicked: boom");

    let owned = contain_panic::<()>(|| std::panic::panic_any(String::from("owned boom"))).unwrap_err();
    assert_eq!(owned.reason, "firkin panicked: owned boom");

    assert_eq!(contain_panic(|| Ok(7)).unwrap(), 7);
}

fn panicking_runner(_: Option<&NapiOptions>) -> NapiResult<NapiGenerateResult> {
    panic!("planner blew up")
}

#[test]
fn async_generate_task_contains_a_panic_on_the_pool_thread() {
    let mut task = GenerateTask::new(None, panicking_runner);
    let err = std::thread::spawn(move || task.compute()).join().unwrap().unwrap_err();
    assert_eq!(err.status, Status::GenericFailure);
    assert_eq!(err.reason, "firkin panicked: planner blew up");
}

#[test]
fn async_generate_task_computes_the_same_result_as_generate() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/alpha.ts", "export const Alpha = 1;\n");
    let opts = base_options(&dir);

    let mut task = GenerateTask::new(Some(opts.clone()), |options| generate_with_session(&Session::new(), options));
    let from_task = std::thread::spawn(move || task.compute()).join().unwrap().unwrap();
    let from_sync = generate_with_session(&Session::new(), Some(&opts)).unwrap();

    assert_eq!(from_task.entries[0].file, "src/index.ts");
    assert!(from_task.entries[0].changed);
    assert_eq!(from_task.inputs, from_sync.inputs);
    assert_eq!(from_sync.unchanged, 1);
}

#[test]
fn generate_entry_exports_map_each_name_to_the_member_file_it_is_reexported_from() {
    let dir = TempDir::new().unwrap();
    write_file(dir.path(), "src/a.ts", "export const a = 1;\n");
    write_file(dir.path(), "src/b.ts", "export { a } from \"./a\";\nconst inner = 2;\nexport { inner as renamed };\n");
    write_file(dir.path(), "src/types.ts", "export interface Shape { id: number }\n");
    let result = generate(Some(base_options(&dir))).unwrap();

    let src = canonicalize_best_effort(Utf8Path::new(&dir_str(&dir))).join("src");
    let export = |name: &str, kind: &str, file: &str| NapiBarrelExport {
        name: name.to_owned(),
        kind: kind.to_owned(),
        file: src.join(file).into_string(),
    };
    assert_eq!(result.entries.len(), 1);
    assert_eq!(
        result.entries[0].exports,
        vec![export("Shape", "type", "types.ts"), export("a", "value", "a.ts"), export("renamed", "value", "b.ts")]
    );
}
