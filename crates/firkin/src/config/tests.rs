use std::fs;

use camino::{Utf8Path, Utf8PathBuf};
use tempfile::TempDir;

use super::firkin_toml::{TOP_LEVEL_KEYS, find_closest_key};
use super::*;
use crate::error::{EntryRefKey, FirkinError};
use crate::types::{Provenanced, RelativePath, ResolvedExtension, ValueSource};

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
    assert_eq!(cfg.common.tsconfig.as_deref(), Some("tsconfig.build.json"));
    assert_eq!(cfg.common.type_format, Some(TypeFormat::Modifier));
    assert_eq!(cfg.common.strip_internal, Some(true));
    assert_eq!(cfg.common.specifier_extension, Some(SpecifierExtension::Js));
    assert_eq!(cfg.common.cycles, Some(CyclePolicy::Error));
    assert_eq!(cfg.common.header, Some(false));
    assert_eq!(cfg.common.exclude, Some(vec!["**/*.stories.*".to_owned(), "**/__fixtures__/**".to_owned()]));
    assert_eq!(cfg.skip, Some(vec!["icons".to_owned()]));
    assert_eq!(cfg.enabled, Some(true));

    let Some(EntriesToml::Map(entries)) = cfg.entries else {
        panic!("expected entries table");
    };
    assert_eq!(entries.get("index").map(String::as_str), Some("src/index.ts"));
    assert_eq!(entries.get("icons/brands").map(String::as_str), Some("src/icons/brands/index.ts"));

    assert_eq!(cfg.entry.get("index").and_then(|e| e.depth), Some(DepthMode::Recursive));
    assert_eq!(cfg.entry.get("index").and_then(|e| e.exclude_dirs.as_ref()), Some(&vec!["internal".to_owned()]));
    assert_eq!(cfg.entry.get("icons/brands").and_then(|e| e.depth), Some(DepthMode::DirectoryModules));

    let defaults = cfg.defaults.unwrap();
    assert_eq!(defaults.common.cycles, Some(CyclePolicy::Warn));
    assert_eq!(defaults.common.header, Some(true));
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
        ("entries = \"magic\"\n", "entries", "magic"),
        ("[workspace]\nentries = \"magic\"\n", "workspace.entries", "magic"),
        ("[entry.index]\ndepth = \"flat\"\n", "depth", "flat"),
        ("[defaults]\ncycles = \"silent\"\n", "cycles", "silent"),
        ("[defaults]\nentries = \"bogus\"\n", "defaults.entries", "bogus"),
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
    assert_eq!(loaded.common.header, Some(false));
}

#[test]
fn json_schema_string_emits_valid_draft_2020_12_with_typed_enums() {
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
        "workspace",
        "defaults",
    ] {
        assert!(props.contains_key(key), "schema missing property `{key}`");
    }

    let defs = parsed.get("$defs").and_then(serde_json::Value::as_object).unwrap();
    let enum_values = |def_name: &str| -> Vec<&str> {
        let def = defs.get(def_name).unwrap_or_else(|| panic!("missing $defs.{def_name}"));
        if let Some(arr) = def.get("enum").and_then(serde_json::Value::as_array) {
            arr.iter().filter_map(serde_json::Value::as_str).collect()
        } else {
            def.get("oneOf")
                .and_then(serde_json::Value::as_array)
                .unwrap_or_else(|| panic!("expected enum or oneOf on $defs.{def_name}"))
                .iter()
                .filter_map(|branch| branch.get("const").and_then(serde_json::Value::as_str))
                .collect()
        }
    };
    assert_eq!(enum_values("TypeFormat"), vec!["declaration", "modifier"]);
    assert_eq!(enum_values("SpecifierExtension"), vec!["auto", "none", "js", "ts"]);
    assert_eq!(enum_values("CyclePolicy"), vec!["warn", "error", "off"]);
    assert_eq!(enum_values("DepthMode"), vec!["recursive", "shallow", "directory-modules"]);
    assert_eq!(enum_values("EntriesMode"), vec!["config", "package-json"]);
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

    assert_eq!(info.unmapped_exports, vec!["./*".to_owned(), "./dual".to_owned(), "./missing".to_owned()]);
}

#[test]
fn read_package_json_falls_back_to_module_main_types_and_typings() {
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

    // Type-only package with top-level `types` fallback.
    fs::write(root.join("src/types.ts"), "").unwrap();
    fs::write(root.join("package.json"), r#"{ "name": "types-only", "types": "./dist/types.d.ts" }"#).unwrap();
    let types_info = read_package_json(&root, Some(Utf8Path::new("dist")), None).unwrap().unwrap();
    assert_eq!(types_info.exports_entries.get("index"), Some(&root.join("src/types.ts")));

    // Legacy `typings` fallback.
    fs::write(root.join("package.json"), r#"{ "name": "typings-only", "typings": "./dist/types.d.ts" }"#).unwrap();
    let typings_info = read_package_json(&root, Some(Utf8Path::new("dist")), None).unwrap().unwrap();
    assert_eq!(typings_info.exports_entries.get("index"), Some(&root.join("src/types.ts")));
}

#[test]
fn read_nearest_package_type_walks_ancestors_and_stops_at_first_package_json() {
    let (_tmp, root) = temp_utf8_dir();
    let nested = root.join("packages/sub/deep");
    fs::create_dir_all(&nested).unwrap();

    fs::write(root.join("package.json"), r#"{ "type": "module" }"#).unwrap();
    assert_eq!(read_nearest_package_type(&nested).as_deref(), Some("module"));

    // An intervening package.json without `"type"` stops the walk (Node.js / tsc boundary).
    fs::write(root.join("packages/package.json"), r#"{ "name": "cjs-boundary" }"#).unwrap();
    assert_eq!(read_nearest_package_type(&nested), None);

    // Explicit `"type": "commonjs"` at the nearer boundary returns `"commonjs"`.
    fs::write(root.join("packages/sub/package.json"), r#"{ "type": "commonjs" }"#).unwrap();
    assert_eq!(read_nearest_package_type(&nested).as_deref(), Some("commonjs"));
}

#[test]
fn resolve_project_settings_precedence_and_provenance() {
    let root = Utf8Path::new("/repo/packages/ui");
    let ws_path = Utf8Path::new("/repo/firkin.toml");
    let proj_path = Utf8Path::new("/repo/packages/ui/firkin.toml");

    // 1. Built-in defaults only.
    let defaults_only = resolve_project_settings(root, None, None, None, None, &ProjectOverrides::default()).unwrap();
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
        common: CommonSettingsToml {
            tsconfig: None,
            type_format: Some(TypeFormat::Modifier),
            strip_internal: Some(true),
            specifier_extension: Some(SpecifierExtension::Js),
            cycles: Some(CyclePolicy::Error),
            header: Some(false),
            exclude: Some(vec!["**/*.mock.ts".to_owned()]),
        },
        entries: None,
    };
    let with_ws =
        resolve_project_settings(root, None, Some((ws_path, &ws_defaults)), None, None, &ProjectOverrides::default())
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
        common: CommonSettingsToml {
            type_format: Some(TypeFormat::Declaration),
            cycles: Some(CyclePolicy::Off),
            exclude: Some(vec!["**/local/**".to_owned()]),
            ..CommonSettingsToml::default()
        },
        ..FirkinToml::default()
    };
    let with_proj = resolve_project_settings(
        root,
        Some((proj_path, &proj_toml)),
        Some((ws_path, &ws_defaults)),
        None,
        None,
        &ProjectOverrides::default(),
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

    // 4. CLI flags override everything with CliFlag provenance.
    let cli = ProjectOverrides {
        type_format: Some(TypeFormat::Modifier),
        strip_internal: Some(false),
        specifier_extension: Some(SpecifierExtension::Ts),
        cycles: Some(CyclePolicy::Warn),
        header: Some(true),
        exclude: Some(vec!["**/cli/**".to_owned()]),
        ..ProjectOverrides::default()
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
    assert_eq!(with_cli.exclude.value, vec!["**/cli/**".to_owned()]);
    assert_eq!(with_cli.exclude.source, ValueSource::CliFlag);

    // 5. Programmatic overrides report ProgrammaticOverride provenance.
    let programmatic = ProjectOverrides {
        source: OverrideSource::Programmatic,
        exclude: Some(vec!["**/napi/**".to_owned()]),
        ..ProjectOverrides::default()
    };
    let with_programmatic = resolve_project_settings(
        root,
        Some((proj_path, &proj_toml)),
        Some((ws_path, &ws_defaults)),
        None,
        None,
        &programmatic,
    )
    .unwrap();
    assert_eq!(with_programmatic.exclude.source, ValueSource::ProgrammaticOverride);
    assert_eq!(with_programmatic.exclude.source.to_string(), "programmatic option");
}

#[test]
fn resolve_entries_precedence_overrides_skip_and_peer_boundaries() {
    let root = Utf8Path::new("/repo/packages/ui");
    let proj_path = Utf8Path::new("/repo/packages/ui/firkin.toml");

    let mut pkg_entries = BTreeMap::new();
    pkg_entries.insert("index".to_owned(), root.join("src/from-pkg.ts"));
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
        resolve_project_settings(root, None, None, None, Some(&pkg), &ProjectOverrides::default()).unwrap();
    assert_eq!(default_entries.entries.source, ValueSource::Default);
    assert_eq!(default_entries.entries.value.len(), 1);
    assert_eq!(default_entries.entries.value[0].output_path, root.join("src/index.ts"));

    // Opting in via `entries = "package-json"` derives entries from package.json.
    let pkg_opt_in = FirkinToml { entries: Some(EntriesToml::Mode(EntriesMode::PackageJson)), ..FirkinToml::default() };
    let from_pkg = resolve_project_settings(
        root,
        Some((proj_path, &pkg_opt_in)),
        None,
        None,
        Some(&pkg),
        &ProjectOverrides::default(),
    )
    .unwrap();
    assert_eq!(from_pkg.entries.source, ValueSource::PackageJson(root.join("package.json")));
    assert_eq!(from_pkg.entries.value[0].output_path, root.join("src/from-pkg.ts"));

    // Explicit `[entries]` in firkin.toml MUST NOT be overwritten by programmatic `entries_mode = PackageJson`.
    let mut explicit_entries = BTreeMap::new();
    explicit_entries.insert("index".to_owned(), "src/from-toml.ts".to_owned());
    let explicit_toml = FirkinToml { entries: Some(EntriesToml::Map(explicit_entries)), ..FirkinToml::default() };
    let pkg_mode_override = ProjectOverrides {
        source: OverrideSource::Programmatic,
        entries_mode: Some(EntriesMode::PackageJson),
        ..ProjectOverrides::default()
    };
    let explicit_wins =
        resolve_project_settings(root, Some((proj_path, &explicit_toml)), None, None, Some(&pkg), &pkg_mode_override)
            .unwrap();
    assert_eq!(explicit_wins.entries.source, ValueSource::ProjectConfig(proj_path.to_owned()));
    assert_eq!(explicit_wins.entries.value[0].output_path, root.join("src/from-toml.ts"));

    // Project [entries] + [entry.<name>] overrides + in-memory entry overrides + skip + CLI --entry & --skip.
    let mut toml_entries = BTreeMap::new();
    toml_entries.insert("index".to_owned(), "src/index.ts".to_owned());
    toml_entries.insert("icons".to_owned(), "src/icons/index.ts".to_owned());

    let mut entry_overrides = BTreeMap::new();
    entry_overrides.insert(
        "icons".to_owned(),
        EntryOverrideToml { depth: Some(DepthMode::DirectoryModules), exclude_dirs: Some(vec!["raw".to_owned()]) },
    );

    let proj_toml = FirkinToml {
        entries: Some(EntriesToml::Map(toml_entries)),
        entry: entry_overrides,
        skip: Some(vec!["icons".to_owned()]),
        ..FirkinToml::default()
    };

    let mut cli_entries = BTreeMap::new();
    cli_entries.insert("server".to_owned(), "src/server.ts".to_owned());
    let mut mem_entry_overrides = BTreeMap::new();
    mem_entry_overrides.insert(
        "index".to_owned(),
        EntryOverride { depth: Some(DepthMode::Shallow), exclude_dirs: Some(vec!["private".to_owned()]) },
    );
    let cli = ProjectOverrides {
        entries: cli_entries,
        entry: mem_entry_overrides,
        skip: Some(vec!["server".to_owned()]),
        ..ProjectOverrides::default()
    };

    let settings = resolve_project_settings(root, Some((proj_path, &proj_toml)), None, None, Some(&pkg), &cli).unwrap();

    assert_eq!(settings.entries.source, ValueSource::CliFlag);
    assert_eq!(settings.entries.value.len(), 3);

    let icons = settings.entries.value.iter().find(|e| e.name == "icons").unwrap();
    assert_eq!(icons.depth, DepthMode::DirectoryModules);
    assert_eq!(icons.exclude_dirs, vec!["raw".to_owned()]);
    assert!(!icons.skipped, "the CLI skip list replaces the file's list");

    let server = settings.entries.value.iter().find(|e| e.name == "server").unwrap();
    assert!(server.skipped);

    let index = settings.entries.value.iter().find(|e| e.name == "index").unwrap();
    assert!(!index.skipped);
    assert_eq!(index.depth, DepthMode::Shallow);
    assert_eq!(index.exclude_dirs, vec!["private".to_owned()]);
    assert_eq!(index.peer_excluded_subtrees, vec![RelativePath::new("icons")]);
    assert_eq!(index.peer_output_paths, vec![root.join("src/server.ts")]);
}

#[test]
fn firkin_toml_predicates_and_io_errors_and_closest_key_ranking() {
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
        entries: Some(EntriesToml::Mode(EntriesMode::PackageJson)),
        ..FirkinToml::default()
    };
    assert!(!ws_with_entries.is_workspace_only());
    assert!(ws_with_entries.has_project_entries());

    let empty_map_entries = FirkinToml { entries: Some(EntriesToml::Map(BTreeMap::new())), ..FirkinToml::default() };
    assert!(!empty_map_entries.has_project_entries());

    let config_entries = FirkinToml { entries: Some(EntriesToml::Mode(EntriesMode::Config)), ..FirkinToml::default() };
    assert!(!config_entries.has_project_entries());

    let (_tmp, root) = temp_utf8_dir();
    let cfg_dir = root.join("firkin.toml");
    fs::create_dir(&cfg_dir).unwrap();
    assert!(matches!(load_firkin_toml(&cfg_dir), Err(FirkinError::Io(_))));

    let pkg_dir = root.join("package.json");
    fs::create_dir(&pkg_dir).unwrap();
    assert!(matches!(read_package_json(&root, None, None), Err(FirkinError::Io(_))));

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
  "workspaces": false,
  "exports": {
    ".": "./index.js",
    "./direct": "./lib/direct.ts",
    "./parent": "../outside.js",
    "./abs": "/etc/passwd"
  }
}"#,
    )
    .unwrap();

    let info = read_package_json(&root, Some(&root), Some(&root.join("lib"))).unwrap().unwrap();
    assert!(!info.side_effects_false);
    assert!(!info.has_workspaces);
    assert_eq!(info.exports_entries.get("index"), Some(&root.join("lib/index.ts")));
    assert_eq!(info.exports_entries.get("direct"), Some(&root.join("lib/direct.ts")));
    assert_eq!(info.unmapped_exports, vec!["./abs".to_owned(), "./parent".to_owned()]);
}

fn two_entry_toml(skip: Option<Vec<&str>>, entry_tables: &[&str]) -> FirkinToml {
    let mut entries = BTreeMap::new();
    entries.insert("index".to_owned(), "src/index.ts".to_owned());
    entries.insert("icons".to_owned(), "src/icons/index.ts".to_owned());
    FirkinToml {
        entries: Some(EntriesToml::Map(entries)),
        skip: skip.map(|names| names.into_iter().map(str::to_owned).collect()),
        entry: entry_tables.iter().map(|name| ((*name).to_owned(), EntryOverrideToml::default())).collect(),
        ..FirkinToml::default()
    }
}

fn skipped_names(settings: &crate::types::ProjectSettings) -> Vec<&str> {
    settings.entries.value.iter().filter(|e| e.skipped).map(|e| e.name.as_str()).collect()
}

fn unknown_entry_fields(err: FirkinError) -> (EntryRefKey, String, ValueSource, Option<String>, Vec<String>) {
    match err {
        FirkinError::UnknownEntry { key, name, origin, suggestion, known } => (key, name, origin, suggestion, known),
        other => panic!("expected UnknownEntry, got {other:?}"),
    }
}

#[test]
fn skip_list_from_overrides_replaces_the_project_list_instead_of_unioning() {
    let root = Utf8Path::new("/repo/pkg");
    let proj_path = Utf8Path::new("/repo/pkg/firkin.toml");
    let toml = two_entry_toml(Some(vec!["icons"]), &[]);
    let resolve = |overrides: &ProjectOverrides| {
        resolve_project_settings(root, Some((proj_path, &toml)), None, None, None, overrides).unwrap()
    };

    assert_eq!(skipped_names(&resolve(&ProjectOverrides::default())), vec!["icons"]);

    let cli = ProjectOverrides { skip: Some(vec!["index".to_owned()]), ..ProjectOverrides::default() };
    assert_eq!(skipped_names(&resolve(&cli)), vec!["index"]);

    let cleared = ProjectOverrides {
        source: OverrideSource::Programmatic,
        skip: Some(Vec::new()),
        ..ProjectOverrides::default()
    };
    assert_eq!(skipped_names(&resolve(&cleared)), Vec::<&str>::new());
}

#[test]
fn unknown_skip_name_in_project_file_is_an_error_naming_the_closest_entry() {
    let root = Utf8Path::new("/repo/pkg");
    let proj_path = Utf8Path::new("/repo/pkg/firkin.toml");
    let toml = two_entry_toml(Some(vec!["icon"]), &[]);
    let err = resolve_project_settings(root, Some((proj_path, &toml)), None, None, None, &ProjectOverrides::default())
        .unwrap_err();
    assert_eq!(err.code(), "firkin::config::unknown_entry");
    assert!(err.is_config_or_usage_error());
    assert_eq!(
        err.to_string(),
        "unknown entry `icon` in `skip` (/repo/pkg/firkin.toml); did you mean `icons`?; entries are: icons, index"
    );
    assert_eq!(
        unknown_entry_fields(err),
        (
            EntryRefKey::Skip,
            "icon".to_owned(),
            ValueSource::ProjectConfig(proj_path.to_owned()),
            Some("icons".to_owned()),
            vec!["icons".to_owned(), "index".to_owned()],
        )
    );
}

#[test]
fn unknown_entry_table_in_project_file_is_an_error() {
    let root = Utf8Path::new("/repo/pkg");
    let proj_path = Utf8Path::new("/repo/pkg/firkin.toml");
    let toml = two_entry_toml(None, &["icons", "zzz"]);
    let err = resolve_project_settings(root, Some((proj_path, &toml)), None, None, None, &ProjectOverrides::default())
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "unknown entry `zzz` in `[entry.zzz]` (/repo/pkg/firkin.toml); entries are: icons, index"
    );
    assert_eq!(
        unknown_entry_fields(err),
        (
            EntryRefKey::EntryTable,
            "zzz".to_owned(),
            ValueSource::ProjectConfig(proj_path.to_owned()),
            None,
            vec!["icons".to_owned(), "index".to_owned()],
        )
    );
}

#[test]
fn unknown_entry_names_from_overrides_are_errors_with_override_provenance() {
    let root = Utf8Path::new("/repo/pkg");

    let cli_skip = ProjectOverrides { skip: Some(vec!["nope".to_owned()]), ..ProjectOverrides::default() };
    let err = resolve_project_settings(root, None, None, None, None, &cli_skip).unwrap_err();
    assert_eq!(
        unknown_entry_fields(err),
        (EntryRefKey::Skip, "nope".to_owned(), ValueSource::CliFlag, None, vec!["index".to_owned()])
    );

    let mut entry = BTreeMap::new();
    entry.insert("index2".to_owned(), EntryOverride::default());
    let programmatic_entry =
        ProjectOverrides { source: OverrideSource::Programmatic, entry, ..ProjectOverrides::default() };
    let err = resolve_project_settings(root, None, None, None, None, &programmatic_entry).unwrap_err();
    assert_eq!(
        unknown_entry_fields(err),
        (
            EntryRefKey::EntryTable,
            "index2".to_owned(),
            ValueSource::ProgrammaticOverride,
            Some("index".to_owned()),
            vec!["index".to_owned()],
        )
    );
}

#[test]
fn entry_references_accept_override_and_default_entries_and_skip_only_the_applied_list() {
    let root = Utf8Path::new("/repo/pkg");
    let proj_path = Utf8Path::new("/repo/pkg/firkin.toml");

    // `[entry.index]` names the built-in default entry.
    let default_entry = FirkinToml {
        entry: std::iter::once(("index".to_owned(), EntryOverrideToml::default())).collect(),
        ..FirkinToml::default()
    };
    let settings = resolve_project_settings(
        root,
        Some((proj_path, &default_entry)),
        None,
        None,
        None,
        &ProjectOverrides::default(),
    )
    .unwrap();
    assert_eq!(settings.entries.value.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), vec!["index"]);

    // A file `skip` naming an entry added by `--entry` is valid.
    let toml = two_entry_toml(Some(vec!["server"]), &[]);
    let with_cli_entry = ProjectOverrides {
        entries: std::iter::once(("server".to_owned(), "src/server/index.ts".to_owned())).collect(),
        ..ProjectOverrides::default()
    };
    let settings = resolve_project_settings(root, Some((proj_path, &toml)), None, None, None, &with_cli_entry).unwrap();
    assert_eq!(skipped_names(&settings), vec!["server"]);

    // A replaced file list is not applied, so its names are not checked.
    let replaced = ProjectOverrides { skip: Some(vec!["index".to_owned()]), ..ProjectOverrides::default() };
    let settings = resolve_project_settings(root, Some((proj_path, &toml)), None, None, None, &replaced).unwrap();
    assert_eq!(skipped_names(&settings), vec!["index"]);
}

#[test]
fn tsconfig_choice_and_enabled_carry_provenance_from_each_layer() {
    let root = Utf8Path::new("/repo/pkg");
    let ws_path = Utf8Path::new("/repo/firkin.toml");
    let proj_path = Utf8Path::new("/repo/pkg/firkin.toml");
    let ws = DefaultsToml {
        common: CommonSettingsToml { tsconfig: Some("tsconfig.ws.json".to_owned()), ..CommonSettingsToml::default() },
        entries: None,
    };
    let proj = FirkinToml {
        common: CommonSettingsToml {
            tsconfig: Some("tsconfig.build.json".to_owned()),
            ..CommonSettingsToml::default()
        },
        enabled: Some(false),
        ..FirkinToml::default()
    };
    let none = ProjectOverrides::default();
    let cli = ProjectOverrides {
        tsconfig: Some("/abs/tsconfig.json".to_owned()),
        enabled: Some(true),
        ..ProjectOverrides::default()
    };

    assert_eq!(configured_tsconfig(&none, None, None), None);
    assert_eq!(
        configured_tsconfig(&none, None, Some((ws_path, &ws))),
        Some(Provenanced::new("tsconfig.ws.json", ValueSource::WorkspaceDefaults(ws_path.to_owned())))
    );
    assert_eq!(
        configured_tsconfig(&none, Some((proj_path, &proj)), Some((ws_path, &ws))),
        Some(Provenanced::new("tsconfig.build.json", ValueSource::ProjectConfig(proj_path.to_owned())))
    );
    assert_eq!(
        configured_tsconfig(&cli, Some((proj_path, &proj)), Some((ws_path, &ws))),
        Some(Provenanced::new("/abs/tsconfig.json", ValueSource::CliFlag))
    );
    assert_eq!(
        join_configured_tsconfig(root, "tsconfig.build.json"),
        Utf8PathBuf::from("/repo/pkg/tsconfig.build.json")
    );
    assert_eq!(join_configured_tsconfig(root, "/abs/tsconfig.json"), Utf8PathBuf::from("/abs/tsconfig.json"));

    // Without a loaded tsconfig the path is `None`, labelled by the layer that would have chosen it.
    let defaults = resolve_project_settings(root, None, None, None, None, &none).unwrap();
    assert_eq!(defaults.tsconfig_path, Provenanced::new(None, ValueSource::Default));
    assert_eq!(defaults.enabled, Provenanced::new(true, ValueSource::Default));

    let from_file =
        resolve_project_settings(root, Some((proj_path, &proj)), Some((ws_path, &ws)), None, None, &none).unwrap();
    assert_eq!(from_file.tsconfig_path.source, ValueSource::ProjectConfig(proj_path.to_owned()));
    assert_eq!(from_file.enabled, Provenanced::new(false, ValueSource::ProjectConfig(proj_path.to_owned())));

    let from_cli = resolve_project_settings(root, Some((proj_path, &proj)), None, None, None, &cli).unwrap();
    assert_eq!(from_cli.tsconfig_path.source, ValueSource::CliFlag);
    assert_eq!(from_cli.enabled, Provenanced::new(true, ValueSource::CliFlag));
}

#[test]
fn workspace_skip_scope_defers_override_names_but_not_file_names() {
    let root = Utf8Path::new("/repo/pkg");
    let proj_path = Utf8Path::new("/repo/pkg/firkin.toml");
    let workspace_skip = |names: &[&str]| ProjectOverrides {
        skip: Some(names.iter().map(|n| (*n).to_owned()).collect()),
        ..ProjectOverrides::default()
    };
    let other = workspace_skip(&["other"]);

    let settings = resolve_project_settings_scoped(
        root,
        None,
        None,
        None,
        None,
        ScopedOverrides { overrides: &other, skip_scope: SkipScope::Workspace },
    )
    .unwrap();
    assert_eq!(skipped_names(&settings), Vec::<&str>::new());
    // The public entry point always checks override names against the project.
    let err = resolve_project_settings(root, None, None, None, None, &other).unwrap_err();
    assert_eq!(err.code(), "firkin::config::unknown_entry");

    let toml = two_entry_toml(Some(vec!["nope"]), &[]);
    let file_only = ProjectOverrides::default();
    let err = resolve_project_settings_scoped(
        root,
        Some((proj_path, &toml)),
        None,
        None,
        None,
        ScopedOverrides { overrides: &file_only, skip_scope: SkipScope::Workspace },
    )
    .unwrap_err();
    assert_eq!(err.code(), "firkin::config::unknown_entry");

    assert!(check_workspace_skip(&ProjectOverrides::default(), ["index"]).is_ok());
    assert!(check_workspace_skip(&workspace_skip(&["index"]), ["icons", "index"]).is_ok());
    let err = check_workspace_skip(&workspace_skip(&["index", "icon"]), ["icons", "index"]).unwrap_err();
    assert_eq!(
        unknown_entry_fields(err),
        (
            EntryRefKey::Skip,
            "icon".to_owned(),
            ValueSource::CliFlag,
            Some("icons".to_owned()),
            vec!["icons".to_owned(), "index".to_owned()],
        )
    );
}
