//! Inline `insta` format snapshots and differential `text`/`json`/`toon` parity tests.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};
use firkin::output::{RenderFormat, RenderOptions, render_explain, render_generate, render_verify};
use firkin::types::{
    CyclePolicy, DepthMode, Diagnostic, DiagnosticCode, DiagnosticLevel, EntryGenerateResult, EntryPlan,
    EntryVerifyResult, ExcludeReason, FileDecision, FollowPolicy, ProjectPlan, ProjectSettings, Provenanced,
    ResolvedEntry, ResolvedExtension, RunStats, TypeFormat, ValueSource,
};

fn opts(format: RenderFormat) -> RenderOptions {
    RenderOptions { format, ..RenderOptions::default() }
}

fn sample_generate_fixture() -> (Utf8PathBuf, Vec<EntryGenerateResult>, RunStats) {
    let base = Utf8PathBuf::from("/proj");
    let mut excluded_counts = BTreeMap::new();
    excluded_counts.insert(ExcludeReason::DefaultFloor, 2);
    excluded_counts.insert(ExcludeReason::UserExclude, 1);

    let entries = vec![
        EntryGenerateResult {
            name: "index".to_owned(),
            file: base.join("src/index.ts"),
            content: String::new(),
            changed: true,
            export_count: 3,
            excluded_counts,
            diagnostics: vec![Diagnostic::new(
                DiagnosticLevel::Warn,
                DiagnosticCode::CycleBarrelSelfImport,
                "module imports its own barrel",
                Some(base.join("src/button.ts")),
            )],
            omitted_exports: BTreeMap::new(),
        },
        EntryGenerateResult {
            name: "server".to_owned(),
            file: base.join("src/server.ts"),
            content: String::new(),
            changed: false,
            export_count: 2,
            excluded_counts: BTreeMap::new(),
            diagnostics: Vec::new(),
            omitted_exports: BTreeMap::new(),
        },
    ];
    let stats = RunStats { files_scanned: 8, files_parsed: 5, cache_hits: 3, resolvers_created: 1 };
    (base, entries, stats)
}

fn sample_verify_fixture() -> (Utf8PathBuf, Vec<EntryVerifyResult>, RunStats) {
    let base = Utf8PathBuf::from("/proj");
    let entries = vec![
        EntryVerifyResult {
            name: "index".to_owned(),
            file: base.join("src/index.ts"),
            in_sync: true,
            diff: String::new(),
            missing_exports: Vec::new(),
            extra_exports: Vec::new(),
            diagnostics: Vec::new(),
        },
        EntryVerifyResult {
            name: "ui".to_owned(),
            file: base.join("src/ui/index.ts"),
            in_sync: false,
            diff: "+ Tooltip\n- OldThing".to_owned(),
            missing_exports: vec!["Tooltip".to_owned()],
            extra_exports: vec!["OldThing".to_owned()],
            diagnostics: vec![Diagnostic::new(
                DiagnosticLevel::Warn,
                DiagnosticCode::CycleBarrelSelfImport,
                "component imports its own barrel",
                Some(base.join("src/ui/tooltip.ts")),
            )],
        },
    ];
    let stats = RunStats { files_scanned: 6, files_parsed: 6, cache_hits: 0, resolvers_created: 1 };
    (base, entries, stats)
}

fn sample_explain_plan() -> ProjectPlan {
    let base = Utf8PathBuf::from("/proj");
    let mut excluded_counts = BTreeMap::new();
    excluded_counts.insert(ExcludeReason::DefaultFloor, 2);
    excluded_counts.insert(ExcludeReason::UserExclude, 1);

    let entries_cfg = vec![
        ResolvedEntry {
            name: "index".to_owned(),
            output_path: base.join("src/index.ts"),
            source_dir: base.join("src"),
            depth: DepthMode::Recursive,
            exclude_dirs: Vec::new(),
            peer_excluded_subtrees: Vec::new(),
            peer_output_paths: Vec::new(),
            skipped: false,
        },
        ResolvedEntry {
            name: "hooks".to_owned(),
            output_path: base.join("src/hooks/index.ts"),
            source_dir: base.join("src/hooks"),
            depth: DepthMode::Shallow,
            exclude_dirs: Vec::new(),
            peer_excluded_subtrees: Vec::new(),
            peer_output_paths: Vec::new(),
            skipped: true,
        },
    ];

    let entry_plan = EntryPlan {
        name: "index".to_owned(),
        output_path: base.join("src/index.ts"),
        content: "export { Button } from \"./button\";\n".to_owned(),
        export_count: 1,
        export_names: vec!["Button".to_owned()],
        inputs: Vec::new(),
        matched_files: vec![Utf8PathBuf::from("src/button.ts")],
        excluded_counts,
        file_decisions: vec![
            FileDecision {
                path: Utf8PathBuf::from("src/button.ts"),
                entry: Some("index".to_owned()),
                excluded_by: None,
                detail: None,
            },
            FileDecision {
                path: Utf8PathBuf::from("src/button.test.ts"),
                entry: None,
                excluded_by: Some(ExcludeReason::DefaultFloor),
                detail: Some("matches *.test.ts".to_owned()),
            },
        ],
        diagnostics: Vec::new(),
        omitted_exports: BTreeMap::new(),
    };

    ProjectPlan {
        project_root: base.clone(),
        settings: ProjectSettings {
            project_root: base.clone(),
            tsconfig_path: Provenanced::new(
                Some(base.join("tsconfig.build.json")),
                ValueSource::ProjectConfig(base.join("firkin.toml")),
            ),
            enabled: Provenanced::new(true, ValueSource::Default),
            tsconfig_extends: vec![base.join("tsconfig.base.json")],
            type_format: Provenanced::new(TypeFormat::Declaration, ValueSource::Default),
            strip_internal: Provenanced::new(
                true,
                ValueSource::WorkspaceDefaults(Utf8PathBuf::from("/ws/firkin.toml")),
            ),
            specifier_extension: Provenanced::new(ResolvedExtension::Js, ValueSource::CliFlag),
            cycles: Provenanced::new(CyclePolicy::Warn, ValueSource::Default),
            follow: Provenanced::new(FollowPolicy::Never, ValueSource::Default),
            header: Provenanced::new(false, ValueSource::ProjectConfig(base.join("firkin.toml"))),
            exclude: Provenanced::new(vec!["src/secret.ts".to_owned()], ValueSource::Default),
            entries: Provenanced::new(entries_cfg, ValueSource::ProjectConfig(base.join("firkin.toml"))),
            omit: Provenanced::new(Vec::new(), ValueSource::Default),
        },
        entries: vec![entry_plan],
        diagnostics: Vec::new(),
    }
}

fn assert_generate_json_snapshot(json: &str) {
    insta::assert_snapshot!(
        json,
        @r#"
    {
      "entries": [
        {
          "name": "index",
          "file": "src/index.ts",
          "changed": true,
          "exportCount": 3,
          "diagnostics": [
            {
              "level": "warn",
              "code": "cycle.barrel-self-import",
              "message": "module imports its own barrel",
              "file": "src/button.ts"
            }
          ]
        },
        {
          "name": "server",
          "file": "src/server.ts",
          "changed": false,
          "exportCount": 2,
          "diagnostics": []
        }
      ],
      "written": 1,
      "unchanged": 1,
      "skippedFiles": {
        "default floor (test/story/spec/.d.ts)": 2,
        "firkin.toml exclude": 1
      },
      "omittedExports": {},
      "diagnostics": [
        {
          "level": "warn",
          "code": "cycle.barrel-self-import",
          "message": "module imports its own barrel",
          "file": "src/button.ts"
        }
      ],
      "stats": {
        "filesScanned": 8,
        "filesParsed": 5,
        "cacheHits": 3,
        "resolversCreated": 1
      }
    }
    "#
    );
}

fn assert_generate_parity(text: &str, json: &str, toon: &str) {
    let parsed: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(parsed["written"], 1);
    assert_eq!(parsed["unchanged"], 1);
    assert_eq!(parsed["entries"].as_array().unwrap().len(), 2);
    assert_eq!(parsed["entries"][0]["file"], "src/index.ts");
    assert_eq!(parsed["entries"][0]["exportCount"], 3);
    assert_eq!(parsed["entries"][1]["file"], "src/server.ts");
    assert_eq!(parsed["entries"][1]["exportCount"], 2);
    assert_eq!(parsed["diagnostics"][0]["message"], "module imports its own barrel");

    let skipped_total: u64 = parsed["skippedFiles"].as_object().unwrap().values().map(|v| v.as_u64().unwrap()).sum();
    assert_eq!(skipped_total, 3);

    for rendered in [text, json, toon] {
        assert!(rendered.contains("src/index.ts"));
        assert!(rendered.contains("src/server.ts"));
        assert!(rendered.contains("src/button.ts"));
        assert!(rendered.contains("module imports its own barrel"));
    }
    assert!(text.contains("(3 exports)") && toon.contains("src/index.ts,wrote,3"));
    assert!(text.contains("(2 exports)") && toon.contains("src/server.ts,unchanged,2"));
    assert!(text.contains("1 written, 1 unchanged, 3 files skipped"));
    assert!(toon.contains("written: 1") && toon.contains("unchanged: 1") && toon.contains("skipped: 3"));
}

#[test]
fn generate_formats_snapshot_and_differential_parity() {
    let (base, entries, stats) = sample_generate_fixture();
    let text = render_generate(&base, &entries, &[], &stats, opts(RenderFormat::Text)).unwrap();
    let json = render_generate(&base, &entries, &[], &stats, opts(RenderFormat::Json)).unwrap();
    let toon = render_generate(&base, &entries, &[], &stats, opts(RenderFormat::Toon)).unwrap();

    insta::assert_snapshot!(
        text,
        @"
    wrote src/index.ts (3 exports)
    unchanged src/server.ts (2 exports)
    summary: 1 written, 1 unchanged, 3 files skipped (default floor (test/story/spec/.d.ts) 2, firkin.toml exclude 1)
    warn src/button.ts: module imports its own barrel
    help: firkin explain src/button.ts
    "
    );

    assert_generate_json_snapshot(&json);

    insta::assert_snapshot!(
        toon,
        @"
    barrels[2]{file,status,exports}:
      src/index.ts,wrote,3
      src/server.ts,unchanged,2
    written: 1
    unchanged: 1
    skipped: 3
    omittedExports: 0
    diagnostics[1]{level,code,file,message}:
      warn,cycle.barrel-self-import,src/button.ts,module imports its own barrel
    "
    );

    assert_generate_parity(&text, &json, &toon);
}

fn assert_verify_json_snapshot(json: &str) {
    insta::assert_snapshot!(
        json,
        @r#"
    {
      "inSync": false,
      "entries": [
        {
          "name": "index",
          "file": "src/index.ts",
          "inSync": true,
          "diff": "",
          "missingExports": [],
          "extraExports": [],
          "diagnostics": []
        },
        {
          "name": "ui",
          "file": "src/ui/index.ts",
          "inSync": false,
          "diff": "+ Tooltip\n- OldThing",
          "missingExports": [
            "Tooltip"
          ],
          "extraExports": [
            "OldThing"
          ],
          "diagnostics": [
            {
              "level": "warn",
              "code": "cycle.barrel-self-import",
              "message": "component imports its own barrel",
              "file": "src/ui/tooltip.ts"
            }
          ]
        }
      ],
      "stale": 1,
      "diagnostics": [
        {
          "level": "warn",
          "code": "cycle.barrel-self-import",
          "message": "component imports its own barrel",
          "file": "src/ui/tooltip.ts"
        }
      ],
      "stats": {
        "filesScanned": 6,
        "filesParsed": 6,
        "cacheHits": 0,
        "resolversCreated": 1
      }
    }
    "#
    );
}

fn assert_verify_parity(text: &str, json: &str, toon: &str) {
    let parsed: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(parsed["inSync"], false);
    assert_eq!(parsed["stale"], 1);
    assert_eq!(parsed["entries"][0]["file"], "src/index.ts");
    assert_eq!(parsed["entries"][0]["inSync"], true);
    assert_eq!(parsed["entries"][1]["file"], "src/ui/index.ts");
    assert_eq!(parsed["entries"][1]["inSync"], false);
    assert_eq!(parsed["entries"][1]["missingExports"], serde_json::json!(["Tooltip"]));
    assert_eq!(parsed["entries"][1]["extraExports"], serde_json::json!(["OldThing"]));
    assert_eq!(parsed["diagnostics"][0]["message"], "component imports its own barrel");

    for rendered in [text, json, toon] {
        assert!(rendered.contains("src/index.ts"));
        assert!(rendered.contains("src/ui/index.ts"));
        assert!(rendered.contains("component imports its own barrel"));
    }
    assert!(text.contains("ok src/index.ts") && toon.contains("src/index.ts,ok,0,0"));
    assert!(text.contains("stale src/ui/index.ts") && toon.contains("src/ui/index.ts,stale,1,1"));
    assert!(text.contains("+ Tooltip") && text.contains("- OldThing"));
    assert!(text.contains("firkin generate to update") && toon.contains("firkin generate to update"));
}

#[test]
fn verify_stale_formats_snapshot_and_differential_parity() {
    let (base, entries, stats) = sample_verify_fixture();
    let text = render_verify(&base, &entries, &[], &stats, opts(RenderFormat::Text)).unwrap();
    let json = render_verify(&base, &entries, &[], &stats, opts(RenderFormat::Json)).unwrap();
    let toon = render_verify(&base, &entries, &[], &stats, opts(RenderFormat::Toon)).unwrap();

    insta::assert_snapshot!(
        text,
        @"
    ok src/index.ts
    stale src/ui/index.ts
      + Tooltip
      - OldThing
    warn src/ui/tooltip.ts: component imports its own barrel
    help: firkin generate to update
    "
    );

    assert_verify_json_snapshot(&json);

    insta::assert_snapshot!(
        toon,
        @"
    error: conflict
    message: 1 of 2 barrels are stale
    verify[2]{file,status,missing,extra}:
      src/index.ts,ok,0,0
      src/ui/index.ts,stale,1,1
    inSync: false
    stale: 1
    ok: 1
    diagnostics[1]{level,code,file,message}:
      warn,cycle.barrel-self-import,src/ui/tooltip.ts,component imports its own barrel
    help[1]: firkin generate to update
    "
    );

    assert_verify_parity(&text, &json, &toon);
}

fn assert_explain_project_json_snapshot(json: &str) {
    insta::assert_snapshot!(
        json,
        @r#"
    {
      "projectRoot": "/proj",
      "tsconfig": "tsconfig.build.json",
      "tsconfigExtends": [
        "tsconfig.base.json"
      ],
      "settings": [
        {
          "setting": "tsconfig",
          "value": "tsconfig.build.json",
          "source": "/proj/firkin.toml"
        },
        {
          "setting": "type_format",
          "value": "declaration",
          "source": "default"
        },
        {
          "setting": "strip_internal",
          "value": "true",
          "source": "workspace defaults (/ws/firkin.toml)"
        },
        {
          "setting": "specifier_extension",
          "value": "js",
          "source": "CLI flag"
        },
        {
          "setting": "cycles",
          "value": "warn",
          "source": "default"
        },
        {
          "setting": "follow",
          "value": "never",
          "source": "default"
        },
        {
          "setting": "header",
          "value": "false",
          "source": "/proj/firkin.toml"
        },
        {
          "setting": "exclude",
          "value": "src/secret.ts",
          "source": "default"
        },
        {
          "setting": "omit",
          "value": "none",
          "source": "default"
        },
        {
          "setting": "enabled",
          "value": "true",
          "source": "default"
        }
      ],
      "entries": [
        {
          "name": "index",
          "output": "src/index.ts",
          "depth": "recursive",
          "skipped": false
        },
        {
          "name": "hooks",
          "output": "src/hooks/index.ts",
          "depth": "shallow",
          "skipped": true
        }
      ],
      "matchedFiles": 1,
      "excludedFiles": {
        "default floor (test/story/spec/.d.ts)": 2,
        "firkin.toml exclude": 1
      },
      "omittedExports": {}
    }
    "#
    );
}

fn assert_explain_project(plan: &ProjectPlan) {
    let text = render_explain(plan, None, opts(RenderFormat::Text)).unwrap();
    let json = render_explain(plan, None, opts(RenderFormat::Json)).unwrap();
    let toon = render_explain(plan, None, opts(RenderFormat::Toon)).unwrap();

    insta::assert_snapshot!(
        text,
        @"
    tsconfig: tsconfig.build.json (extends tsconfig.base.json) (/proj/firkin.toml)
    type_format: declaration (default)
    strip_internal: true (workspace defaults (/ws/firkin.toml))
    specifier_extension: js (CLI flag)
    cycles: warn (default)
    follow: never (default)
    header: false (/proj/firkin.toml)
    exclude: src/secret.ts (default)
    omit: none (default)
    enabled: true (default)
    entries: index=src/index.ts, hooks=src/hooks/index.ts (shallow) [skipped] (/proj/firkin.toml)
    files: 1 matched, 3 excluded (default floor (test/story/spec/.d.ts) 2, firkin.toml exclude 1)
    "
    );

    assert_explain_project_json_snapshot(&json);

    insta::assert_snapshot!(
        toon,
        @r#"
    tsconfig: tsconfig.build.json
    tsconfigExtends: tsconfig.base.json
    matchedFiles: 1
    excludedFiles: 3
    settings[10]{setting,value,source}:
      tsconfig,tsconfig.build.json,/proj/firkin.toml
      type_format,declaration,default
      strip_internal,"true",workspace defaults (/ws/firkin.toml)
      specifier_extension,js,CLI flag
      cycles,warn,default
      follow,never,default
      header,"false",/proj/firkin.toml
      exclude,src/secret.ts,default
      omit,none,default
      enabled,"true",default
    entries[2]{name,output,depth,skipped}:
      index,src/index.ts,recursive,false
      hooks,src/hooks/index.ts,shallow,true
    "default floor (test/story/spec/.d.ts)": 2
    "firkin.toml exclude": 1
    "#
    );

    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["matchedFiles"], 1);
    assert_eq!(parsed["settings"].as_array().unwrap().len(), 10);
    assert_eq!(parsed.get("fileQuery"), None);
    for rendered in [text.as_str(), json.as_str(), toon.as_str()] {
        for setting in [
            "tsconfig",
            "type_format",
            "strip_internal",
            "specifier_extension",
            "cycles",
            "follow",
            "header",
            "exclude",
            "omit",
            "enabled",
        ] {
            assert!(rendered.contains(setting));
        }
        assert!(rendered.contains("workspace defaults (/ws/firkin.toml)"));
        assert!(rendered.contains("CLI flag"));
        assert!(rendered.contains("/proj/firkin.toml"));
    }
}

fn assert_explain_included_json_snapshot(json: &str) {
    insta::assert_snapshot!(
        json,
        @r#"
    {
      "projectRoot": "/proj",
      "tsconfig": "tsconfig.build.json",
      "tsconfigExtends": [
        "tsconfig.base.json"
      ],
      "settings": [
        {
          "setting": "tsconfig",
          "value": "tsconfig.build.json",
          "source": "/proj/firkin.toml"
        },
        {
          "setting": "type_format",
          "value": "declaration",
          "source": "default"
        },
        {
          "setting": "strip_internal",
          "value": "true",
          "source": "workspace defaults (/ws/firkin.toml)"
        },
        {
          "setting": "specifier_extension",
          "value": "js",
          "source": "CLI flag"
        },
        {
          "setting": "cycles",
          "value": "warn",
          "source": "default"
        },
        {
          "setting": "follow",
          "value": "never",
          "source": "default"
        },
        {
          "setting": "header",
          "value": "false",
          "source": "/proj/firkin.toml"
        },
        {
          "setting": "exclude",
          "value": "src/secret.ts",
          "source": "default"
        },
        {
          "setting": "omit",
          "value": "none",
          "source": "default"
        },
        {
          "setting": "enabled",
          "value": "true",
          "source": "default"
        }
      ],
      "entries": [
        {
          "name": "index",
          "output": "src/index.ts",
          "depth": "recursive",
          "skipped": false
        },
        {
          "name": "hooks",
          "output": "src/hooks/index.ts",
          "depth": "shallow",
          "skipped": true
        }
      ],
      "matchedFiles": 1,
      "excludedFiles": {
        "default floor (test/story/spec/.d.ts)": 2,
        "firkin.toml exclude": 1
      },
      "omittedExports": {},
      "fileQuery": {
        "path": "src/button.ts",
        "included": true,
        "entry": "index",
        "barrel": "src/index.ts"
      }
    }
    "#
    );
}

fn assert_explain_included_file(plan: &ProjectPlan) {
    let query = Some(Utf8Path::new("src/button.ts"));
    let text = render_explain(plan, query, opts(RenderFormat::Text)).unwrap();
    let json = render_explain(plan, query, opts(RenderFormat::Json)).unwrap();
    let toon = render_explain(plan, query, opts(RenderFormat::Toon)).unwrap();

    insta::assert_snapshot!(
        text,
        @"
    file: src/button.ts
    status: included in entry `index` -> src/index.ts
    "
    );

    assert_explain_included_json_snapshot(&json);

    insta::assert_snapshot!(
        toon,
        @r#"
    tsconfig: tsconfig.build.json
    tsconfigExtends: tsconfig.base.json
    matchedFiles: 1
    excludedFiles: 3
    settings[10]{setting,value,source}:
      tsconfig,tsconfig.build.json,/proj/firkin.toml
      type_format,declaration,default
      strip_internal,"true",workspace defaults (/ws/firkin.toml)
      specifier_extension,js,CLI flag
      cycles,warn,default
      follow,never,default
      header,"false",/proj/firkin.toml
      exclude,src/secret.ts,default
      omit,none,default
      enabled,"true",default
    entries[2]{name,output,depth,skipped}:
      index,src/index.ts,recursive,false
      hooks,src/hooks/index.ts,shallow,true
    "default floor (test/story/spec/.d.ts)": 2
    "firkin.toml exclude": 1
    path: src/button.ts
    included: true
    entry: index
    barrel: src/index.ts
    "#
    );

    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["fileQuery"]["path"], "src/button.ts");
    assert_eq!(parsed["fileQuery"]["included"], true);
    assert_eq!(parsed["fileQuery"]["entry"], "index");
    for rendered in [text.as_str(), json.as_str(), toon.as_str()] {
        assert!(rendered.contains("src/button.ts"));
        assert!(rendered.contains("index"));
    }
    assert!(text.contains("included in entry `index`") && toon.contains("included: true"));
}

fn assert_explain_excluded_json_snapshot(json: &str) {
    insta::assert_snapshot!(
        json,
        @r#"
    {
      "projectRoot": "/proj",
      "tsconfig": "tsconfig.build.json",
      "tsconfigExtends": [
        "tsconfig.base.json"
      ],
      "settings": [
        {
          "setting": "tsconfig",
          "value": "tsconfig.build.json",
          "source": "/proj/firkin.toml"
        },
        {
          "setting": "type_format",
          "value": "declaration",
          "source": "default"
        },
        {
          "setting": "strip_internal",
          "value": "true",
          "source": "workspace defaults (/ws/firkin.toml)"
        },
        {
          "setting": "specifier_extension",
          "value": "js",
          "source": "CLI flag"
        },
        {
          "setting": "cycles",
          "value": "warn",
          "source": "default"
        },
        {
          "setting": "follow",
          "value": "never",
          "source": "default"
        },
        {
          "setting": "header",
          "value": "false",
          "source": "/proj/firkin.toml"
        },
        {
          "setting": "exclude",
          "value": "src/secret.ts",
          "source": "default"
        },
        {
          "setting": "omit",
          "value": "none",
          "source": "default"
        },
        {
          "setting": "enabled",
          "value": "true",
          "source": "default"
        }
      ],
      "entries": [
        {
          "name": "index",
          "output": "src/index.ts",
          "depth": "recursive",
          "skipped": false
        },
        {
          "name": "hooks",
          "output": "src/hooks/index.ts",
          "depth": "shallow",
          "skipped": true
        }
      ],
      "matchedFiles": 1,
      "excludedFiles": {
        "default floor (test/story/spec/.d.ts)": 2,
        "firkin.toml exclude": 1
      },
      "omittedExports": {},
      "fileQuery": {
        "path": "src/button.test.ts",
        "included": false,
        "excludedBy": "default floor (test/story/spec/.d.ts)",
        "detail": "matches *.test.ts"
      }
    }
    "#
    );
}

fn assert_explain_excluded_file(plan: &ProjectPlan) {
    let query = Some(Utf8Path::new("src/button.test.ts"));
    let text = render_explain(plan, query, opts(RenderFormat::Text)).unwrap();
    let json = render_explain(plan, query, opts(RenderFormat::Json)).unwrap();
    let toon = render_explain(plan, query, opts(RenderFormat::Toon)).unwrap();

    insta::assert_snapshot!(
        text,
        @"
    file: src/button.test.ts
    status: excluded (default floor (test/story/spec/.d.ts))
    detail: matches *.test.ts
    "
    );

    assert_explain_excluded_json_snapshot(&json);

    insta::assert_snapshot!(
        toon,
        @r#"
    tsconfig: tsconfig.build.json
    tsconfigExtends: tsconfig.base.json
    matchedFiles: 1
    excludedFiles: 3
    settings[10]{setting,value,source}:
      tsconfig,tsconfig.build.json,/proj/firkin.toml
      type_format,declaration,default
      strip_internal,"true",workspace defaults (/ws/firkin.toml)
      specifier_extension,js,CLI flag
      cycles,warn,default
      follow,never,default
      header,"false",/proj/firkin.toml
      exclude,src/secret.ts,default
      omit,none,default
      enabled,"true",default
    entries[2]{name,output,depth,skipped}:
      index,src/index.ts,recursive,false
      hooks,src/hooks/index.ts,shallow,true
    "default floor (test/story/spec/.d.ts)": 2
    "firkin.toml exclude": 1
    path: src/button.test.ts
    included: false
    excludedBy: default floor (test/story/spec/.d.ts)
    detail: matches *.test.ts
    "#
    );

    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["fileQuery"]["path"], "src/button.test.ts");
    assert_eq!(parsed["fileQuery"]["included"], false);
    assert_eq!(parsed["fileQuery"]["excludedBy"], "default floor (test/story/spec/.d.ts)");
    for rendered in [text.as_str(), json.as_str(), toon.as_str()] {
        assert!(rendered.contains("src/button.test.ts"));
        assert!(rendered.contains("default floor (test/story/spec/.d.ts)"));
    }
    assert!(text.contains("status: excluded") && toon.contains("included: false"));
}

#[test]
fn explain_project_and_file_formats_snapshot_and_differential_parity() {
    let plan = sample_explain_plan();
    assert_explain_project(&plan);
    assert_explain_included_file(&plan);
    assert_explain_excluded_file(&plan);
}

#[test]
fn truncation_marker_is_counted_across_text_and_toon() {
    let base = Utf8PathBuf::from("/proj");
    let entries: Vec<EntryGenerateResult> =
        [("a", true, 1), ("b", false, 2), ("c", true, 3), ("d", false, 4), ("e", true, 5)]
            .into_iter()
            .map(|(name, changed, export_count)| EntryGenerateResult {
                name: name.to_owned(),
                file: base.join(format!("src/{name}/index.ts")),
                content: String::new(),
                changed,
                export_count,
                excluded_counts: BTreeMap::new(),
                diagnostics: Vec::new(),
                omitted_exports: BTreeMap::new(),
            })
            .collect();
    let stats = RunStats { files_scanned: 15, files_parsed: 15, cache_hits: 0, resolvers_created: 1 };

    let limited = |format| RenderOptions { format, verbose: false, quiet: false, limit: 2 };
    let text = render_generate(&base, &entries, &[], &stats, limited(RenderFormat::Text)).unwrap();
    let toon = render_generate(&base, &entries, &[], &stats, limited(RenderFormat::Toon)).unwrap();
    let json = render_generate(&base, &entries, &[], &stats, limited(RenderFormat::Json)).unwrap();

    insta::assert_snapshot!(
        text,
        @"
    wrote src/a/index.ts (1 exports)
    unchanged src/b/index.ts (2 exports)
    help: showing 2 of 5 barrels; pass --limit 5
    summary: 3 written, 2 unchanged, 0 files skipped
    "
    );

    insta::assert_snapshot!(
        toon,
        @"
    barrels[2]{file,status,exports}:
      src/a/index.ts,wrote,1
      src/b/index.ts,unchanged,2
    totalCount: 5
    written: 3
    unchanged: 2
    skipped: 0
    omittedExports: 0
    help[1]: showing 2 of 5; pass --limit 5
    "
    );

    assert!(text.contains("showing 2 of 5") && text.contains("--limit 5"));
    assert!(toon.contains("showing 2 of 5") && toon.contains("--limit 5"));
    assert!(!text.contains("src/c/index.ts"));
    assert!(!toon.contains("src/c/index.ts"));

    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    let json_entries = parsed["entries"].as_array().unwrap();
    assert_eq!(json_entries.len(), 5);
    assert_eq!(parsed["written"], 3);
    assert_eq!(parsed["unchanged"], 2);
    assert_eq!(parsed["skippedFiles"], serde_json::json!({}));
    assert_eq!(parsed["diagnostics"], serde_json::json!([]));
    for (idx, name) in ["a", "b", "c", "d", "e"].into_iter().enumerate() {
        assert_eq!(json_entries[idx]["name"], name);
        assert_eq!(json_entries[idx]["file"], format!("src/{name}/index.ts"));
        assert_eq!(json_entries[idx]["exportCount"], idx + 1);
    }
}
