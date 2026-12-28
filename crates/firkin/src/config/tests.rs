use tempfile::TempDir;

use super::*;
use crate::types::RelativePath;

fn temp_utf8_dir() -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let path = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    (dir, path)
}

#[test]
fn parse_valid_full_firkin_toml() {
    let content = r#"
tsconfig = "tsconfig.build.json"
type_format = "modifier"
strip_internal = true
specifier_extension = "js"
cycles = "error"
header = false
exclude = ["**/*.stories.*", "**/__fixtures__/**"]
skip = ["icons"]
enabled = true

[entries]
index = "src/index.ts"
server = "src/server.ts"
"icons/brands" = "src/icons/brands/index.ts"

[entry.index]
depth = "recursive"
exclude_dirs = ["internal"]

[entry."icons/brands"]
depth = "directory-modules"

[defaults]
tsconfig = "tsconfig.json"
type_format = "declaration"
strip_internal = false
specifier_extension = "auto"
cycles = "warn"
header = true
exclude = ["**/*.mock.ts"]
"#;

    let cfg = parse_firkin_toml(Utf8Path::new("firkin.toml"), content).unwrap();
    assert_eq!(cfg.tsconfig.as_deref(), Some("tsconfig.build.json"));
    assert_eq!(cfg.type_format.as_deref(), Some("modifier"));
    assert_eq!(cfg.strip_internal, Some(true));
    assert_eq!(cfg.specifier_extension.as_deref(), Some("js"));
    assert_eq!(cfg.cycles.as_deref(), Some("error"));
    assert_eq!(cfg.header, Some(false));
    assert_eq!(cfg.exclude, Some(vec!["**/*.stories.*".to_owned(), "**/__fixtures__/**".to_owned(),]));
    assert_eq!(cfg.skip, Some(vec!["icons".to_owned()]));
    assert_eq!(cfg.enabled, Some(true));

    let Some(EntriesToml::Map(entries)) = cfg.entries else {
        panic!("expected entries table");
    };
    assert_eq!(entries.get("index").map(String::as_str), Some("src/index.ts"));
    assert_eq!(entries.get("icons/brands").map(String::as_str), Some("src/icons/brands/index.ts"));

    assert_eq!(cfg.entry.get("index").and_then(|e| e.depth.as_deref()), Some("recursive"));
    assert_eq!(cfg.entry.get("index").and_then(|e| e.exclude_dirs.as_ref()), Some(&vec!["internal".to_owned()]));
    assert_eq!(cfg.entry.get("icons/brands").and_then(|e| e.depth.as_deref()), Some("directory-modules"));

    let defaults = cfg.defaults.unwrap();
    assert_eq!(defaults.cycles.as_deref(), Some("warn"));
    assert_eq!(defaults.header, Some(true));
}

#[test]
fn parse_unknown_top_level_key_suggests_closest() {
    let err = parse_firkin_toml(Utf8Path::new("firkin.toml"), "type_formats = \"modifier\"\n").unwrap_err();
    match err {
        FirkinError::UnknownConfigKey { path, key, suggestion } => {
            assert_eq!(path, Utf8Path::new("firkin.toml"));
            assert_eq!(key, "type_formats");
            assert_eq!(suggestion.as_deref(), Some("type_format"));
        }
        other => panic!("expected UnknownConfigKey, got {other:?}"),
    }
}

#[test]
fn parse_unknown_top_level_key_without_close_match_has_no_suggestion() {
    let err = parse_firkin_toml(Utf8Path::new("firkin.toml"), "zzz_unknown = true\n").unwrap_err();
    match err {
        FirkinError::UnknownConfigKey { key, suggestion, .. } => {
            assert_eq!(key, "zzz_unknown");
            assert_eq!(suggestion, None);
        }
        other => panic!("expected UnknownConfigKey, got {other:?}"),
    }
}

#[test]
fn parse_unknown_defaults_key_suggests_closest() {
    let content = "[defaults]\ncycls = \"error\"\n";
    let err = parse_firkin_toml(Utf8Path::new("firkin.toml"), content).unwrap_err();
    match err {
        FirkinError::UnknownConfigKey { key, suggestion, .. } => {
            assert_eq!(key, "defaults.cycls");
            assert_eq!(suggestion.as_deref(), Some("defaults.cycles"));
        }
        other => panic!("expected UnknownConfigKey, got {other:?}"),
    }
}

#[test]
fn parse_unknown_entry_override_key_suggests_closest() {
    let content = "[entry.index]\ndeptx = \"shallow\"\n";
    let err = parse_firkin_toml(Utf8Path::new("firkin.toml"), content).unwrap_err();
    match err {
        FirkinError::UnknownConfigKey { key, suggestion, .. } => {
            assert_eq!(key, "entry.index.deptx");
            assert_eq!(suggestion.as_deref(), Some("entry.index.depth"));
        }
        other => panic!("expected UnknownConfigKey, got {other:?}"),
    }
}

#[test]
fn parse_rejects_invalid_enum_values() {
    let cases = [
        ("type_format = \"inline\"\n", "type_format", "inline"),
        ("specifier_extension = \"mjs\"\n", "specifier_extension", "mjs"),
        ("cycles = \"ignore\"\n", "cycles", "ignore"),
        ("[entry.index]\ndepth = \"flat\"\n", "depth", "flat"),
        ("[defaults]\ncycles = \"silent\"\n", "cycles", "silent"),
    ];

    for (toml_str, expected_key, expected_value) in cases {
        let err = parse_firkin_toml(Utf8Path::new("firkin.toml"), toml_str).unwrap_err();
        match err {
            FirkinError::InvalidConfigValue { key, value, .. } => {
                assert_eq!(key, expected_key);
                assert_eq!(value, expected_value);
            }
            other => panic!("expected InvalidConfigValue for {toml_str:?}, got {other:?}"),
        }
    }
}

#[test]
fn parse_rejects_invalid_syntax_and_wrong_types() {
    let err = parse_firkin_toml(Utf8Path::new("firkin.toml"), "header = [").unwrap_err();
    assert!(matches!(err, FirkinError::InvalidConfig { .. }));

    let err = parse_firkin_toml(Utf8Path::new("firkin.toml"), "header = \"yes\"\n").unwrap_err();
    assert!(matches!(err, FirkinError::InvalidConfig { .. }));
}

#[test]
fn load_firkin_toml_handles_absent_and_present_files() {
    let (_tmp, root) = temp_utf8_dir();
    let cfg_path = root.join("firkin.toml");

    assert_eq!(load_firkin_toml(&cfg_path).unwrap(), None);

    fs::write(&cfg_path, "header = false\n").unwrap();
    let loaded = load_firkin_toml(&cfg_path).unwrap().unwrap();
    assert_eq!(loaded.header, Some(false));
}

#[test]
fn json_schema_string_emits_valid_draft_2020_12() {
    let raw = json_schema_string().unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();

    assert_eq!(
        parsed.get("$schema").and_then(serde_json::Value::as_str),
        Some("https://json-schema.org/draft/2020-12/schema")
    );

    let props = parsed.get("properties").and_then(serde_json::Value::as_object).unwrap();
    for key in [
        "tsconfig",
        "type_format",
        "strip_internal",
        "specifier_extension",
        "cycles",
        "header",
        "exclude",
        "skip",
        "enabled",
        "entries",
        "entry",
        "defaults",
    ] {
        assert!(props.contains_key(key), "schema missing property `{key}`");
    }
}

#[test]
fn validate_entry_path_accepts_contained_paths_and_rejects_escapes() {
    let root = Utf8Path::new("/repo/packages/ui");

    assert_eq!(
        validate_entry_path(root, "index", "src/index.ts").unwrap(),
        Utf8PathBuf::from("/repo/packages/ui/src/index.ts")
    );
    assert_eq!(
        validate_entry_path(root, "index", "./src/sub/../index.ts").unwrap(),
        Utf8PathBuf::from("/repo/packages/ui/src/index.ts")
    );
    assert_eq!(
        validate_entry_path(root, "index", "/repo/packages/ui/src/index.ts").unwrap(),
        Utf8PathBuf::from("/repo/packages/ui/src/index.ts")
    );

    for bad in [
        "../other/src/index.ts",
        "src/../../other/index.ts",
        "/etc/passwd",
        "/repo/packages/ui2/src/index.ts",
        "/repo/packages/ui/../other/index.ts",
        "/repo/packages/ui",
        ".",
        "",
    ] {
        let err = validate_entry_path(root, "escape", bad).unwrap_err();
        match err {
            FirkinError::EntryPathEscapesRoot { entry, path, root: err_root } => {
                assert_eq!(entry, "escape");
                assert_eq!(path, Utf8Path::new(bad));
                assert_eq!(err_root, root);
            }
            other => panic!("expected EntryPathEscapesRoot for {bad:?}, got {other:?}"),
        }
    }
}

#[test]
fn read_package_json_missing_and_invalid() {
    let (_tmp, root) = temp_utf8_dir();
    assert_eq!(read_package_json(&root, None, None).unwrap(), None);

    fs::write(root.join("package.json"), "{not json").unwrap();
    let err = read_package_json(&root, None, None).unwrap_err();
    assert!(matches!(err, FirkinError::PackageJsonParse { .. }));
}

#[test]
fn read_package_json_parses_metadata_and_maps_exports() {
    let (_tmp, root) = temp_utf8_dir();
    fs::create_dir_all(root.join("src/icons/brands")).unwrap();
    fs::write(root.join("src/index.ts"), "").unwrap();
    fs::write(root.join("src/server.tsx"), "").unwrap();
    fs::write(root.join("src/dual.ts"), "").unwrap();
    fs::write(root.join("src/dual.tsx"), "").unwrap();

    let pkg_json = r#"{
  "name": "@scope/ui",
  "type": "module",
  "sideEffects": false,
  "workspaces": ["packages/*"],
  "exports": {
    ".": {
      "types": "./dist/index.d.ts",
      "import": "./dist/index.js"
    },
    "./server": "./dist/server.js",
    "./icons/brands": {
      "import": {
        "default": "./dist/icons/brands/index.mjs"
      }
    },
    "./dual": "./dist/dual.js",
    "./missing": "./dist/missing/index.js",
    "./*": "./dist/*.js",
    "./package.json": "./package.json"
  }
}"#;
    fs::write(root.join("package.json"), pkg_json).unwrap();

    let out_dir = root.join("dist");
    let root_dir = root.join("src");
    let info = read_package_json(&root, Some(&out_dir), Some(&root_dir)).unwrap().unwrap();

    assert_eq!(info.path, root.join("package.json"));
    assert_eq!(info.name.as_deref(), Some("@scope/ui"));
    assert_eq!(info.module_type.as_deref(), Some("module"));
    assert!(info.has_workspaces);
    assert!(info.side_effects_false);

    assert_eq!(info.exports_entries.get("index"), Some(&root.join("src/index.ts")));
    assert_eq!(info.exports_entries.get("server"), Some(&root.join("src/server.tsx")));
    assert_eq!(info.exports_entries.get("icons/brands"), Some(&root.join("src/icons/brands/index.ts")));
    assert_eq!(info.exports_entries.len(), 3);

    assert_eq!(info.unmapped_exports, vec!["./*".to_owned(), "./dual".to_owned(), "./missing".to_owned(),]);
}

#[test]
fn read_package_json_falls_back_to_module_and_main() {
    let (_tmp, root) = temp_utf8_dir();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("package.json"),
        r#"{ "name": "lib", "main": "./dist/index.js", "module": "./dist/index.mjs" }"#,
    )
    .unwrap();

    let info = read_package_json(&root, Some(Utf8Path::new("dist")), None).unwrap().unwrap();
    assert_eq!(info.exports_entries.get("index"), Some(&root.join("src/index.ts")));
    assert_eq!(info.unmapped_exports, Vec::<String>::new());
}

#[test]
fn resolve_project_settings_precedence_and_provenance() {
    let root = Utf8Path::new("/repo/packages/ui");
    let ws_path = Utf8Path::new("/repo/firkin.toml");
    let proj_path = Utf8Path::new("/repo/packages/ui/firkin.toml");

    // 1. Built-in defaults only.
    let defaults_only = resolve_project_settings(root, None, None, None, None, &CliOverrides::default()).unwrap();
    assert_eq!(defaults_only.type_format.value, TypeFormat::Declaration);
    assert_eq!(defaults_only.type_format.source, ValueSource::Default);
    assert!(!defaults_only.strip_internal.value);
    assert_eq!(defaults_only.strip_internal.source, ValueSource::Default);
    assert_eq!(defaults_only.specifier_extension.value, ResolvedExtension::None);
    assert_eq!(defaults_only.specifier_extension.source, ValueSource::Default);
    assert_eq!(defaults_only.cycles.value, CyclePolicy::Warn);
    assert_eq!(defaults_only.cycles.source, ValueSource::Default);
    assert!(defaults_only.header.value);
    assert_eq!(defaults_only.header.source, ValueSource::Default);
    assert_eq!(defaults_only.exclude.value, Vec::<String>::new());
    assert_eq!(defaults_only.entries.value.len(), 1);
    assert_eq!(defaults_only.entries.value[0].name, "index");
    assert_eq!(defaults_only.entries.value[0].output_path, Utf8PathBuf::from("/repo/packages/ui/src/index.ts"));
    assert_eq!(defaults_only.entries.source, ValueSource::Default);

    // 2. Workspace defaults override built-in defaults.
    let ws_defaults = DefaultsToml {
        tsconfig: None,
        type_format: Some("modifier".to_owned()),
        strip_internal: Some(true),
        specifier_extension: Some("js".to_owned()),
        cycles: Some("error".to_owned()),
        header: Some(false),
        exclude: Some(vec!["**/*.mock.ts".to_owned()]),
        entries: None,
    };
    let with_ws =
        resolve_project_settings(root, None, Some((ws_path, &ws_defaults)), None, None, &CliOverrides::default())
            .unwrap();
    assert_eq!(with_ws.type_format.value, TypeFormat::Modifier);
    assert_eq!(with_ws.type_format.source, ValueSource::WorkspaceDefaults(ws_path.to_owned()));
    assert!(with_ws.strip_internal.value);
    assert_eq!(with_ws.specifier_extension.value, ResolvedExtension::Js);
    assert_eq!(with_ws.cycles.value, CyclePolicy::Error);
    assert!(!with_ws.header.value);
    assert_eq!(with_ws.exclude.value, vec!["**/*.mock.ts".to_owned()]);

    // 3. Project firkin.toml overrides workspace defaults; lists replace instead of merging.
    let proj_toml = FirkinToml {
        type_format: Some("declaration".to_owned()),
        cycles: Some("off".to_owned()),
        exclude: Some(vec!["**/local/**".to_owned()]),
        ..FirkinToml::default()
    };
    let with_proj = resolve_project_settings(
        root,
        Some((proj_path, &proj_toml)),
        Some((ws_path, &ws_defaults)),
        None,
        None,
        &CliOverrides::default(),
    )
    .unwrap();
    assert_eq!(with_proj.type_format.value, TypeFormat::Declaration);
    assert_eq!(with_proj.type_format.source, ValueSource::ProjectConfig(proj_path.to_owned()));
    assert_eq!(with_proj.cycles.value, CyclePolicy::Off);
    assert_eq!(with_proj.cycles.source, ValueSource::ProjectConfig(proj_path.to_owned()));
    assert_eq!(with_proj.exclude.value, vec!["**/local/**".to_owned()]);
    assert_eq!(with_proj.exclude.source, ValueSource::ProjectConfig(proj_path.to_owned()));
    // Unset in project config still inherits workspace default.
    assert!(with_proj.strip_internal.value);
    assert_eq!(with_proj.strip_internal.source, ValueSource::WorkspaceDefaults(ws_path.to_owned()));

    // 4. CLI flags override everything.
    let cli = CliOverrides {
        type_format: Some(TypeFormat::Modifier),
        strip_internal: Some(false),
        specifier_extension: Some(SpecifierExtension::Ts),
        cycles: Some(CyclePolicy::Warn),
        header: Some(true),
        ..CliOverrides::default()
    };
    let with_cli =
        resolve_project_settings(root, Some((proj_path, &proj_toml)), Some((ws_path, &ws_defaults)), None, None, &cli)
            .unwrap();
    assert_eq!(with_cli.type_format.value, TypeFormat::Modifier);
    assert_eq!(with_cli.type_format.source, ValueSource::CliFlag);
    assert!(!with_cli.strip_internal.value);
    assert_eq!(with_cli.strip_internal.source, ValueSource::CliFlag);
    assert_eq!(with_cli.specifier_extension.value, ResolvedExtension::Ts);
    assert_eq!(with_cli.specifier_extension.source, ValueSource::CliFlag);
    assert_eq!(with_cli.cycles.value, CyclePolicy::Warn);
    assert_eq!(with_cli.cycles.source, ValueSource::CliFlag);
    assert!(with_cli.header.value);
    assert_eq!(with_cli.header.source, ValueSource::CliFlag);
}

#[test]
fn resolve_entries_precedence_overrides_skip_and_peer_boundaries() {
    let root = Utf8Path::new("/repo/packages/ui");
    let proj_path = Utf8Path::new("/repo/packages/ui/firkin.toml");

    // Package.json exports used when firkin.toml has no [entries].
    let mut pkg_entries = BTreeMap::new();
    pkg_entries.insert("index".to_owned(), root.join("src/index.ts"));
    let pkg = PackageJsonInfo {
        path: root.join("package.json"),
        name: Some("@scope/ui".to_owned()),
        module_type: Some("module".to_owned()),
        has_workspaces: false,
        exports_entries: pkg_entries,
        unmapped_exports: Vec::new(),
        side_effects_false: false,
    };

    // By default, package.json exports are ignored so handwritten subpath modules stay safe.
    let default_entries =
        resolve_project_settings(root, None, None, None, Some(&pkg), &CliOverrides::default()).unwrap();
    assert_eq!(default_entries.entries.source, ValueSource::Default);
    assert_eq!(default_entries.entries.value.len(), 1);
    assert_eq!(default_entries.entries.value[0].output_path, root.join("src/index.ts"));

    // Opting in via `entries = "package-json"` derives entries from package.json.
    let pkg_opt_in =
        FirkinToml { entries: Some(EntriesToml::Mode("package-json".to_owned())), ..FirkinToml::default() };
    let from_pkg = resolve_project_settings(
        root,
        Some((proj_path, &pkg_opt_in)),
        None,
        None,
        Some(&pkg),
        &CliOverrides::default(),
    )
    .unwrap();
    assert_eq!(from_pkg.entries.source, ValueSource::PackageJson(root.join("package.json")));
    assert_eq!(from_pkg.entries.value.len(), 1);

    // Project [entries] + [entry.<name>] overrides + skip + CLI --entry & --skip.
    let mut toml_entries = BTreeMap::new();
    toml_entries.insert("index".to_owned(), "src/index.ts".to_owned());
    toml_entries.insert("icons".to_owned(), "src/icons/index.ts".to_owned());

    let mut entry_overrides = BTreeMap::new();
    entry_overrides.insert(
        "icons".to_owned(),
        EntryOverrideToml { depth: Some("directory-modules".to_owned()), exclude_dirs: Some(vec!["raw".to_owned()]) },
    );

    let proj_toml = FirkinToml {
        entries: Some(EntriesToml::Map(toml_entries)),
        entry: entry_overrides,
        skip: Some(vec!["icons".to_owned()]),
        ..FirkinToml::default()
    };

    let mut cli_entries = BTreeMap::new();
    cli_entries.insert("server".to_owned(), "src/server.ts".to_owned());
    let cli = CliOverrides { entries: cli_entries, skip: vec!["server".to_owned()], ..CliOverrides::default() };

    let settings = resolve_project_settings(root, Some((proj_path, &proj_toml)), None, None, Some(&pkg), &cli).unwrap();

    assert_eq!(settings.entries.source, ValueSource::CliFlag);
    assert_eq!(settings.entries.value.len(), 3);

    let icons = settings.entries.value.iter().find(|e| e.name == "icons").unwrap();
    assert_eq!(icons.depth, DepthMode::DirectoryModules);
    assert_eq!(icons.exclude_dirs, vec!["raw".to_owned()]);
    assert!(icons.skipped);

    let server = settings.entries.value.iter().find(|e| e.name == "server").unwrap();
    assert!(server.skipped);

    let index = settings.entries.value.iter().find(|e| e.name == "index").unwrap();
    assert!(!index.skipped);
    assert_eq!(index.peer_excluded_subtrees, vec![RelativePath::new("icons")]);
    assert_eq!(index.peer_output_paths, vec![root.join("src/server.ts")]);
}

#[test]
fn firkin_toml_predicates_and_io_errors_and_closest_key_ranking() {
    // is_workspace_only & has_project_entries
    let empty = FirkinToml::default();
    assert!(!empty.is_workspace_only());
    assert!(!empty.has_project_entries());

    let ws_only = FirkinToml { defaults: Some(DefaultsToml::default()), ..FirkinToml::default() };
    assert!(ws_only.is_workspace_only());

    let ws_with_enabled =
        FirkinToml { defaults: Some(DefaultsToml::default()), enabled: Some(true), ..FirkinToml::default() };
    assert!(!ws_with_enabled.is_workspace_only());

    let ws_with_entries = FirkinToml {
        defaults: Some(DefaultsToml::default()),
        entries: Some(EntriesToml::Mode("package-json".to_owned())),
        ..FirkinToml::default()
    };
    assert!(!ws_with_entries.is_workspace_only());
    assert!(ws_with_entries.has_project_entries());

    let empty_map_entries = FirkinToml { entries: Some(EntriesToml::Map(BTreeMap::new())), ..FirkinToml::default() };
    assert!(!empty_map_entries.has_project_entries());

    let auto_entries = FirkinToml { entries: Some(EntriesToml::Mode("auto".to_owned())), ..FirkinToml::default() };
    assert!(!auto_entries.has_project_entries());

    // Non-NotFound I/O errors (passing a directory path) must propagate instead of returning Ok(None).
    let (_tmp, root) = temp_utf8_dir();
    let cfg_dir = root.join("firkin.toml");
    fs::create_dir(&cfg_dir).unwrap();
    assert!(matches!(load_firkin_toml(&cfg_dir), Err(FirkinError::Io(_))));

    let pkg_dir = root.join("package.json");
    fs::create_dir(&pkg_dir).unwrap();
    assert!(matches!(read_package_json(&root, None, None), Err(FirkinError::Io(_))));

    // Closest-key suggestion chooses the highest Jaro-Winkler score when multiple keys exceed threshold.
    assert_eq!(find_closest_key(concat!("entr", "ie"), TOP_LEVEL_KEYS), Some("entries"));
}

#[test]
fn read_package_json_side_effects_and_root_out_dir_edge_cases() {
    let (_tmp, root) = temp_utf8_dir();
    fs::create_dir_all(root.join("lib")).unwrap();
    fs::write(root.join("lib/index.ts"), "").unwrap();
    fs::write(root.join("lib/direct.ts"), "").unwrap();

    fs::write(
        root.join("package.json"),
        r#"{
  "name": "edge-pkg",
  "sideEffects": true,
  "exports": {
    ".": "./index.js",
    "./direct": "./lib/direct.ts",
    "./parent": "../outside.js",
    "./abs": "/etc/passwd"
  }
}"#,
    )
    .unwrap();

    // outDir == project_root (empty relative_dir) and rootDir == lib/ (non-empty relative_dir).
    let info = read_package_json(&root, Some(&root), Some(&root.join("lib"))).unwrap().unwrap();
    assert!(!info.side_effects_false);
    assert_eq!(info.exports_entries.get("index"), Some(&root.join("lib/index.ts")));
    assert_eq!(info.exports_entries.get("direct"), Some(&root.join("lib/direct.ts")));
    assert_eq!(info.unmapped_exports, vec!["./abs".to_owned(), "./parent".to_owned()]);
}
