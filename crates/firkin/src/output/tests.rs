use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};

use super::*;
use crate::error::FirkinError;
use crate::types::{
    CyclePolicy, DepthMode, Diagnostic, DiagnosticCode, EntryGenerateResult, EntryPlan, EntryVerifyResult,
    ExcludeReason, FileDecision, OmitReason, ProjectPlan, ProjectSettings, Provenanced, ResolvedEntry,
    ResolvedExtension, RunStats, TypeFormat, ValueSource,
};

fn sample_generate_entry(name: &str, file: Utf8PathBuf, changed: bool, export_count: usize) -> EntryGenerateResult {
    EntryGenerateResult {
        name: name.to_owned(),
        file,
        content: String::new(),
        changed,
        export_count,
        excluded_counts: BTreeMap::new(),
        diagnostics: Vec::new(),
        omitted_exports: BTreeMap::new(),
    }
}

fn sample_verify_entry(
    name: &str,
    file: Utf8PathBuf,
    in_sync: bool,
    missing_exports: Vec<String>,
    extra_exports: Vec<String>,
) -> EntryVerifyResult {
    EntryVerifyResult {
        name: name.to_owned(),
        file,
        in_sync,
        diff: String::new(),
        missing_exports,
        extra_exports,
        diagnostics: Vec::new(),
    }
}

fn sample_plan(tsconfig: Option<(&str, &[&str])>, with_excluded: bool) -> ProjectPlan {
    let base = Utf8PathBuf::from("/proj");
    let tsconfig_path = tsconfig.map(|(path, _)| base.join(path));
    let tsconfig_extends = tsconfig.map_or_else(Vec::new, |(_, ext)| ext.iter().map(|p| base.join(p)).collect());

    let mut excluded_counts = BTreeMap::new();
    if with_excluded {
        excluded_counts.insert(ExcludeReason::DefaultFloor, 2);
        excluded_counts.insert(ExcludeReason::UserExclude, 1);
    }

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
        content: "export { A } from \"./a\";\n".to_owned(),
        export_count: 1,
        export_names: vec!["A".to_owned()],
        inputs: Vec::new(),
        matched_files: vec![Utf8PathBuf::from("src/a.ts")],
        excluded_counts,
        file_decisions: vec![
            FileDecision {
                path: Utf8PathBuf::from("src/a.ts"),
                entry: Some("index".to_owned()),
                excluded_by: None,
                detail: None,
            },
            FileDecision {
                path: Utf8PathBuf::from("src/a.test.ts"),
                entry: None,
                excluded_by: Some(ExcludeReason::DefaultFloor),
                detail: Some("matches *.test.ts".to_owned()),
            },
            FileDecision {
                path: Utf8PathBuf::from("src/secret.ts"),
                entry: None,
                excluded_by: Some(ExcludeReason::UserExclude),
                detail: None,
            },
        ],
        diagnostics: vec![Diagnostic::new(
            DiagnosticLevel::Warn,
            DiagnosticCode::CycleBarrelSelfImport,
            "imports its own barrel",
            Some(base.join("src/a.ts")),
        )],
        omitted_exports: BTreeMap::new(),
    };

    ProjectPlan {
        project_root: base.clone(),
        settings: ProjectSettings {
            project_root: base.clone(),
            tsconfig_path: Provenanced::new(tsconfig_path, ValueSource::Default),
            tsconfig_extends,
            type_format: Provenanced::new(TypeFormat::Declaration, ValueSource::Default),
            strip_internal: Provenanced::new(
                true,
                ValueSource::WorkspaceDefaults(Utf8PathBuf::from("/ws/firkin.toml")),
            ),
            specifier_extension: Provenanced::new(ResolvedExtension::Js, ValueSource::CliFlag),
            cycles: Provenanced::new(CyclePolicy::Warn, ValueSource::Default),
            header: Provenanced::new(false, ValueSource::ProjectConfig(base.join("firkin.toml"))),
            exclude: Provenanced::new(vec!["src/secret.ts".to_owned()], ValueSource::Default),
            entries: Provenanced::new(entries_cfg, ValueSource::ProjectConfig(base.join("firkin.toml"))),
            enabled: Provenanced::new(true, ValueSource::Default),
            omit: Provenanced::new(Vec::new(), ValueSource::Default),
        },
        entries: vec![entry_plan],
        diagnostics: Vec::new(),
    }
}

#[test]
fn render_format_parse_accepts_known_values_and_rejects_unknown() {
    assert_eq!(RenderFormat::parse("text").unwrap(), RenderFormat::Text);
    assert_eq!(RenderFormat::parse("json").unwrap(), RenderFormat::Json);
    assert_eq!(RenderFormat::parse("toon").unwrap(), RenderFormat::Toon);

    let err = RenderFormat::parse("yaml").unwrap_err();
    match err {
        FirkinError::InvalidConfigValue { path: None, key, value, expected } => {
            assert_eq!(key, "format");
            assert_eq!(value, "yaml");
            assert_eq!(expected, "text, json, toon");
        }
        other => panic!("unexpected error variant: {other:?}"),
    }

    let defaults = RenderOptions::default();
    assert_eq!(defaults.format, RenderFormat::Text);
    assert!(!defaults.verbose);
    assert!(!defaults.quiet);
    assert_eq!(defaults.limit, DEFAULT_ROW_CAP);
}

#[test]
fn render_error_formats_text_json_and_toon() {
    let err = FirkinError::Usage { message: "invalid --entry".to_owned() };

    let text = render_error(&err, RenderFormat::Text).unwrap();
    assert_eq!(text, "error: invalid --entry\nhelp: run `firkin --help` to inspect command usage\n");

    let json = render_error(&err, RenderFormat::Json).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["error"]["code"], "firkin::usage");
    assert_eq!(parsed["error"]["message"], "invalid --entry");
    assert_eq!(parsed["error"]["help"], "run `firkin --help` to inspect command usage");

    let toon = render_error(&err, RenderFormat::Toon).unwrap();
    assert_eq!(
        toon,
        "error: invalid_input\nmessage: \"[firkin::usage] invalid --entry\"\nhelp[1]: run `firkin --help` to inspect command usage"
    );
}

#[test]
fn render_error_toon_states_the_error_class_without_an_exit_code_line() {
    let conflict = FirkinError::NonBarrelTarget { path: Utf8PathBuf::from("/proj/src/index.ts") };
    assert_eq!(
        render_error(&conflict, RenderFormat::Toon).unwrap(),
        "error: conflict\nmessage: \"[firkin::write::non_barrel_target] refusing to overwrite non-barrel file /proj/src/index.ts\"\nhelp[1]: \"move hand-written code to a separate module, skip this entry, or re-run with --force\""
    );
    let io = FirkinError::Io(crate::file_io::FileIoError::read("/proj/a.ts", std::io::Error::other("disk gone")));
    let rendered = render_error(&io, RenderFormat::Toon).unwrap();
    assert_eq!(rendered.lines().next(), Some("error: external_failure"));
    assert_eq!(rendered.lines().nth(2), Some("help[1]: check file permissions and that the path exists"));
    let too_deep = FirkinError::TsconfigExtendsDepth { path: Utf8PathBuf::from("/proj/tsconfig.json"), limit: 64 };
    assert_eq!(render_error(&too_deep, RenderFormat::Toon).unwrap().lines().next(), Some("error: invalid_input"));
    for err in [
        FirkinError::ConfigExtendsMissing {
            path: Utf8PathBuf::from("/p/firkin.toml"),
            target: Utf8PathBuf::from("/b"),
        },
        FirkinError::ConfigExtendsCycle { chain: vec![Utf8PathBuf::from("/a"), Utf8PathBuf::from("/a")] },
        FirkinError::ConfigExtendsDepth { path: Utf8PathBuf::from("/p/firkin.toml"), limit: 64 },
    ] {
        assert_eq!(render_error(&err, RenderFormat::Toon).unwrap().lines().next(), Some("error: invalid_input"));
    }
}

#[test]
fn render_error_toon_classes_unknown_entry_as_invalid_input() {
    let err = FirkinError::UnknownEntry {
        key: crate::error::EntryRefKey::Skip,
        name: "iconz".to_owned(),
        origin: ValueSource::CliFlag,
        suggestion: Some("icons".to_owned()),
        known: vec!["icons".to_owned(), "index".to_owned()],
    };
    assert_eq!(
        render_error(&err, RenderFormat::Toon).unwrap(),
        "error: invalid_input\nmessage: \"[firkin::config::unknown_entry] unknown entry `iconz` in `skip` (CLI flag); did you mean `icons`?; entries are: icons, index\"\nhelp[1]: \"name an entry declared under `[entries]`, or remove the reference; `firkin explain` lists entries\""
    );
}

#[test]
fn render_error_toon_classes_write_containment_errors() {
    let empty = FirkinError::EmptyBarrel {
        entry: "index".to_owned(),
        path: Utf8PathBuf::from("/proj/src/index.ts"),
        existing_exports: 2,
    };
    assert_eq!(
        render_error(&empty, RenderFormat::Toon).unwrap(),
        "error: conflict\nmessage: \"[firkin::write::empty_barrel] refusing to replace /proj/src/index.ts (2 existing exports) with an empty barrel: entry `index` matched no exports\"\nhelp[1]: \"the tsconfig file set may match no scanned files (for example a `files`-only tsconfig); run `firkin explain`, or re-run with --force\""
    );
    let collision = FirkinError::OutputCollision {
        output: Utf8PathBuf::from("/proj/src/index.ts"),
        first_entry: "a".to_owned(),
        first_project: Utf8PathBuf::from("/proj"),
        second_entry: "b".to_owned(),
        second_project: Utf8PathBuf::from("/proj/nested"),
    };
    assert_eq!(
        render_error(&collision, RenderFormat::Toon).unwrap(),
        "error: conflict\nmessage: \"[firkin::workspace::output_collision] output collision at /proj/src/index.ts: claimed by entry `a` in /proj and entry `b` in /proj/nested\"\nhelp[1]: give each entry a distinct barrel output path"
    );
    let escape = FirkinError::EntryPathEscapesRoot {
        entry: "index".to_owned(),
        path: Utf8PathBuf::from("/proj/src/index.ts"),
        resolved: Some(Utf8PathBuf::from("/outside/index.ts")),
        root: Utf8PathBuf::from("/proj"),
    };
    assert_eq!(
        render_error(&escape, RenderFormat::Toon).unwrap(),
        "error: invalid_input\nmessage: \"[firkin::config::entry_escape] entry `index` path `/proj/src/index.ts` resolves to `/outside/index.ts` outside project root `/proj`\"\nhelp[1]: keep every entry output path inside the project root"
    );
}

#[test]
fn render_generate_formats_text_json_and_toon_consistently() {
    let base = Utf8PathBuf::from("/proj");
    let entries = vec![
        sample_generate_entry("index", base.join("src/index.ts"), true, 1),
        sample_generate_entry("server", base.join("src/server.ts"), false, 2),
    ];
    let stats = RunStats { files_scanned: 3, files_parsed: 3, cache_hits: 0, resolvers_created: 1 };

    let text = render_generate(
        &base,
        &entries,
        &[],
        &stats,
        RenderOptions { format: RenderFormat::Text, ..RenderOptions::default() },
    )
    .unwrap();
    assert!(text.contains("wrote src/index.ts (1 exports)"));
    assert!(text.contains("unchanged src/server.ts (2 exports)"));
    assert!(text.contains("summary: 1 written, 1 unchanged, 0 files skipped"));

    let json = render_generate(
        &base,
        &entries,
        &[],
        &stats,
        RenderOptions { format: RenderFormat::Json, ..RenderOptions::default() },
    )
    .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["written"], 1);
    assert_eq!(parsed["unchanged"], 1);
    assert_eq!(parsed["entries"][0]["file"], "src/index.ts");
    assert_eq!(parsed["stats"]["filesScanned"], 3);

    let toon = render_generate(
        &base,
        &entries,
        &[],
        &stats,
        RenderOptions { format: RenderFormat::Toon, ..RenderOptions::default() },
    )
    .unwrap();
    assert!(toon.contains("barrels[2]{file,status,exports}:"));
    assert!(toon.contains("src/index.ts,wrote,1"));
    assert!(toon.contains("src/server.ts,unchanged,2"));
    assert!(toon.contains("written: 1"));
    assert!(toon.contains("unchanged: 1"));
    assert!(toon.contains("skipped: 0"));
    assert!(!toon.contains("diagnostics["));
}

#[test]
fn render_generate_counts_exports_left_out_by_reason_in_every_format() {
    let base = Utf8PathBuf::from("/proj");
    let mut index = sample_generate_entry("index", base.join("src/index.ts"), true, 1);
    index.omitted_exports = BTreeMap::from([(OmitReason::DefaultExport, 2), (OmitReason::Internal, 1)]);
    let mut server = sample_generate_entry("server", base.join("src/server.ts"), false, 2);
    server.omitted_exports = BTreeMap::from([(OmitReason::Internal, 3), (OmitReason::Configured, 1)]);
    let entries = vec![index, server];
    let render = |format: RenderFormat| {
        render_generate(
            &base,
            &entries,
            &[],
            &RunStats::default(),
            RenderOptions { format, ..RenderOptions::default() },
        )
        .unwrap()
    };

    assert!(render(RenderFormat::Text).contains(
        "summary: 1 written, 1 unchanged, 0 files skipped, 7 exports left out (@internal 4, export default 2, omit 1)\n"
    ));

    let parsed: serde_json::Value = serde_json::from_str(&render(RenderFormat::Json)).unwrap();
    assert_eq!(parsed["omittedExports"], serde_json::json!({ "@internal": 4, "export default": 2, "omit": 1 }));

    let toon = render(RenderFormat::Toon);
    assert!(toon.contains("omittedExports: 7"), "toon: {toon}");
}

#[test]
fn render_generate_text_handles_truncation_skipped_diagnostics_verbose_and_quiet() {
    let base = Utf8PathBuf::from("/proj");
    let mut e1 = sample_generate_entry("index", base.join("src/index.ts"), true, 1);
    e1.excluded_counts.insert(ExcludeReason::DefaultFloor, 2);

    let mut e2 = sample_generate_entry("server", base.join("src/server.ts"), false, 2);
    e2.excluded_counts.insert(ExcludeReason::Tsconfig, 1);
    e2.diagnostics.push(Diagnostic::new(
        DiagnosticLevel::Warn,
        DiagnosticCode::CycleBarrelSelfImport,
        "imports its own barrel",
        Some(base.join("src/server.ts")),
    ));

    let e3 = sample_generate_entry("outside", Utf8PathBuf::from("/external/index.ts"), false, 0);
    let entries = vec![e1, e2, e3];

    let project_diags = vec![
        Diagnostic::new(DiagnosticLevel::Warn, DiagnosticCode::WorkspaceSkipUnchecked, "project-wide warning", None),
        Diagnostic::new(
            DiagnosticLevel::Error,
            DiagnosticCode::CycleExportStar,
            "cycle detected",
            Some(base.join("src/broken.ts")),
        ),
        Diagnostic::new(
            DiagnosticLevel::Info,
            DiagnosticCode::DerivedSpecifierExtension,
            "derived specifier note",
            None,
        ),
        Diagnostic::new(DiagnosticLevel::Info, DiagnosticCode::ScanNestedProject, "non-derived note", None),
    ];
    let stats = RunStats { files_scanned: 10, files_parsed: 7, cache_hits: 3, resolvers_created: 2 };

    let truncated = render_generate(
        &base,
        &entries,
        &project_diags,
        &stats,
        RenderOptions { format: RenderFormat::Text, verbose: false, quiet: false, limit: 2 },
    )
    .unwrap();
    assert!(truncated.contains("wrote src/index.ts (1 exports)"));
    assert!(truncated.contains("unchanged src/server.ts (2 exports)"));
    assert!(!truncated.contains("/external/index.ts"));
    assert!(truncated.contains("help: showing 2 of 3 barrels; pass --limit 3"));
    assert!(truncated.contains(
        "summary: 1 written, 2 unchanged, 3 files skipped (default floor (test/story/spec/.d.ts) 2, tsconfig include/exclude 1)"
    ));
    assert!(truncated.contains("error src/broken.ts: cycle detected"));
    assert!(truncated.contains("help: showing 2 of 4 diagnostics; pass --limit 4"));
    assert!(!truncated.contains("derived specifier note"));
    assert!(truncated.contains("help: firkin explain src/server.ts"));
    assert!(!truncated.contains("stats:"));

    let verbose = render_generate(
        &base,
        &entries,
        &project_diags,
        &stats,
        RenderOptions { format: RenderFormat::Text, verbose: true, quiet: false, limit: 50 },
    )
    .unwrap();
    assert!(verbose.contains("unchanged /external/index.ts (0 exports)"));
    assert!(verbose.contains("warn src/server.ts: imports its own barrel"));
    assert!(verbose.contains("warn project-wide warning"));
    assert!(verbose.contains("info non-derived note"));
    assert!(verbose.contains("info derived specifier note"));
    assert!(verbose.contains("stats: scanned=10, parsed=7, cache_hits=3, resolvers=2"));

    let quiet = render_generate(
        &base,
        &entries,
        &project_diags,
        &stats,
        RenderOptions { format: RenderFormat::Text, verbose: true, quiet: true, limit: 2 },
    )
    .unwrap();
    assert_eq!(quiet, "error src/broken.ts: cycle detected\n");
}

#[test]
fn render_generate_json_includes_diagnostics_skipped_files_and_verbose_filtering() {
    let base = Utf8PathBuf::from("/proj");
    let mut e1 = sample_generate_entry("index", base.join("src/index.ts"), true, 3);
    e1.excluded_counts.insert(ExcludeReason::DefaultFloor, 2);
    e1.diagnostics.push(
        Diagnostic::new(
            DiagnosticLevel::Warn,
            DiagnosticCode::CycleBarrelSelfImport,
            "self import",
            Some(base.join("src/a.ts")),
        )
        .with_field("target", "src/index.ts"),
    );

    let project_diags = vec![
        Diagnostic::new(DiagnosticLevel::Error, DiagnosticCode::WorkspaceProjectError, "fatal issue", None),
        Diagnostic::new(DiagnosticLevel::Info, DiagnosticCode::DerivedLazyBarrel, "derived stripInternal", None),
    ];
    let stats = RunStats { files_scanned: 5, files_parsed: 4, cache_hits: 1, resolvers_created: 1 };

    let normal_json = render_generate(
        &base,
        std::slice::from_ref(&e1),
        &project_diags,
        &stats,
        RenderOptions { format: RenderFormat::Json, verbose: false, quiet: false, limit: 50 },
    )
    .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&normal_json).unwrap();
    assert_eq!(parsed["skippedFiles"]["default floor (test/story/spec/.d.ts)"], 2);
    assert_eq!(parsed["diagnostics"].as_array().unwrap().len(), 2);
    assert_eq!(parsed["diagnostics"][0]["level"], "error");
    assert!(parsed["diagnostics"][0].get("file").is_none());
    assert!(parsed["diagnostics"][0].get("fields").is_none());
    assert_eq!(parsed["diagnostics"][1]["file"], "src/a.ts");
    assert_eq!(parsed["diagnostics"][1]["fields"]["target"], "src/index.ts");
    assert_eq!(parsed["entries"][0]["diagnostics"].as_array().unwrap().len(), 1);

    let verbose_json = render_generate(
        &base,
        &[e1],
        &project_diags,
        &stats,
        RenderOptions { format: RenderFormat::Json, verbose: true, quiet: false, limit: 50 },
    )
    .unwrap();
    let verbose_parsed: serde_json::Value = serde_json::from_str(&verbose_json).unwrap();
    assert_eq!(verbose_parsed["diagnostics"].as_array().unwrap().len(), 3);
}

#[test]
fn render_generate_toon_renders_truncation_diagnostics_and_error_level() {
    let base = Utf8PathBuf::from("/proj");
    let mut e1 = sample_generate_entry("index", base.join("src/index.ts"), true, 1);
    e1.excluded_counts.insert(ExcludeReason::DefaultFloor, 2);
    let e2 = sample_generate_entry("server", base.join("src/server.ts"), false, 2);

    let diags = vec![
        Diagnostic::new(
            DiagnosticLevel::Error,
            DiagnosticCode::CycleBarrelSelfImport,
            "imports its own barrel",
            Some(base.join("src/a.ts")),
        ),
        Diagnostic::new(DiagnosticLevel::Warn, DiagnosticCode::WorkspaceSkipUnchecked, "workspace warning", None),
    ];

    let toon = render_generate(
        &base,
        &[e1, e2],
        &diags,
        &RunStats::default(),
        RenderOptions { format: RenderFormat::Toon, verbose: false, quiet: false, limit: 1 },
    )
    .unwrap();
    assert!(toon.contains("barrels[1]{file,status,exports}:"));
    assert!(toon.contains("pass --limit 2"));
    assert!(toon.contains("skipped: 2"));
    assert!(toon.contains("diagnostics[1]{level,code,file,message}:"));
    assert!(toon.contains("warn,workspace.skip-unchecked,"));
}

#[test]
fn render_verify_text_handles_in_sync_stale_diff_only_diagnostics_and_quiet() {
    let base = Utf8PathBuf::from("/proj");
    let ok_entry = sample_verify_entry("index", base.join("src/index.ts"), true, Vec::new(), Vec::new());

    let ok_text =
        render_verify(&base, std::slice::from_ref(&ok_entry), &[], &RunStats::default(), RenderOptions::default())
            .unwrap();
    assert_eq!(ok_text, "ok src/index.ts\n");

    let ok_quiet = render_verify(
        &base,
        &[ok_entry],
        &[],
        &RunStats::default(),
        RenderOptions { format: RenderFormat::Text, verbose: false, quiet: true, limit: 50 },
    )
    .unwrap();
    assert_eq!(ok_quiet, "");

    let stale_entry = sample_verify_entry(
        "index",
        base.join("src/index.ts"),
        false,
        vec!["Tooltip".to_owned()],
        vec!["OldThing".to_owned()],
    );
    let diags = vec![
        Diagnostic::new(
            DiagnosticLevel::Warn,
            DiagnosticCode::ExportDuplicate,
            "warning detail",
            Some(base.join("src/a.ts")),
        ),
        Diagnostic::new(
            DiagnosticLevel::Error,
            DiagnosticCode::ParseSyntaxError,
            "error detail",
            Some(base.join("src/b.ts")),
        ),
        Diagnostic::new(DiagnosticLevel::Info, DiagnosticCode::DerivedSpecifierExtension, "derived ext", None),
    ];

    let stale_text = render_verify(
        &base,
        std::slice::from_ref(&stale_entry),
        &diags,
        &RunStats::default(),
        RenderOptions::default(),
    )
    .unwrap();
    assert!(stale_text.contains("stale src/index.ts"));
    assert!(stale_text.contains("  + Tooltip"));
    assert!(stale_text.contains("  - OldThing"));
    assert!(stale_text.contains("warn src/a.ts: warning detail"));
    assert!(stale_text.contains("error src/b.ts: error detail"));
    assert!(!stale_text.contains("derived ext"));
    assert!(stale_text.contains("help: firkin generate to update"));

    let stale_quiet = render_verify(
        &base,
        &[stale_entry],
        &diags,
        &RunStats::default(),
        RenderOptions { format: RenderFormat::Text, verbose: true, quiet: true, limit: 50 },
    )
    .unwrap();
    assert!(stale_quiet.contains("stale src/index.ts"));
    assert!(stale_quiet.contains("error src/b.ts: error detail"));
    assert!(!stale_quiet.contains("warn src/a.ts"));
    assert!(!stale_quiet.contains("derived ext"));
    assert!(!stale_quiet.contains("help: firkin generate to update"));

    let mut diff_only = sample_verify_entry("index", base.join("src/index.ts"), false, Vec::new(), Vec::new());
    diff_only.diff = (1..=25).map(|i| format!("line-{i:02}")).collect::<Vec<_>>().join("\n");
    let diff_text = render_verify(&base, &[diff_only], &[], &RunStats::default(), RenderOptions::default()).unwrap();
    assert!(diff_text.contains("stale src/index.ts"));
    assert!(diff_text.contains("  line-01"));
    assert!(diff_text.contains("  line-20"));
    assert!(!diff_text.contains("line-21"));
    assert!(diff_text.contains("help: firkin generate to update"));
}

#[test]
fn render_verify_json_and_toon_cover_in_sync_and_stale_states() {
    let base = Utf8PathBuf::from("/proj");
    let ok_entry = sample_verify_entry("index", base.join("src/index.ts"), true, Vec::new(), Vec::new());
    let mut stale_entry = sample_verify_entry(
        "index",
        base.join("src/index.ts"),
        false,
        vec!["MissingOne".to_owned()],
        vec!["ExtraOne".to_owned()],
    );
    stale_entry.diff = "+ MissingOne\n- ExtraOne".to_owned();
    stale_entry.diagnostics.push(Diagnostic::new(
        DiagnosticLevel::Warn,
        DiagnosticCode::CycleBarrelSelfImport,
        "self import",
        Some(base.join("src/a.ts")),
    ));
    let stale_entry_2 = sample_verify_entry("server", base.join("src/server.ts"), true, Vec::new(), Vec::new());

    let ok_json = render_verify(
        &base,
        std::slice::from_ref(&ok_entry),
        &[],
        &RunStats::default(),
        RenderOptions { format: RenderFormat::Json, ..RenderOptions::default() },
    )
    .unwrap();
    let ok_parsed: serde_json::Value = serde_json::from_str(&ok_json).unwrap();
    assert_eq!(ok_parsed["inSync"], true);
    assert_eq!(ok_parsed["stale"], 0);
    assert_eq!(ok_parsed["diagnostics"], serde_json::json!([]));

    let stale_json = render_verify(
        &base,
        std::slice::from_ref(&stale_entry),
        &[],
        &RunStats::default(),
        RenderOptions { format: RenderFormat::Json, ..RenderOptions::default() },
    )
    .unwrap();
    let stale_parsed: serde_json::Value = serde_json::from_str(&stale_json).unwrap();
    assert_eq!(stale_parsed["inSync"], false);
    assert_eq!(stale_parsed["stale"], 1);
    assert_eq!(stale_parsed["entries"][0]["missingExports"], serde_json::json!(["MissingOne"]));
    assert_eq!(stale_parsed["entries"][0]["extraExports"], serde_json::json!(["ExtraOne"]));
    assert_eq!(stale_parsed["diagnostics"].as_array().unwrap().len(), 1);

    let ok_toon = render_verify(
        &base,
        &[ok_entry],
        &[],
        &RunStats::default(),
        RenderOptions { format: RenderFormat::Toon, ..RenderOptions::default() },
    )
    .unwrap();
    assert!(ok_toon.contains("verify[1]{file,status,missing,extra}:"));
    assert!(ok_toon.contains("src/index.ts,ok,0,0"));
    assert!(!ok_toon.contains("firkin generate to update"));

    let stale_toon = render_verify(
        &base,
        &[stale_entry, stale_entry_2],
        &[],
        &RunStats::default(),
        RenderOptions { format: RenderFormat::Toon, verbose: false, quiet: false, limit: 1 },
    )
    .unwrap();
    assert!(stale_toon.contains("verify[1]{file,status,missing,extra}:"));
    assert!(stale_toon.contains("src/index.ts,stale,1,1"));
    assert!(stale_toon.contains("diagnostics[1]{level,code,file,message}:"));
    assert!(stale_toon.contains("warn,cycle.barrel-self-import,src/a.ts,self import"));
    assert!(stale_toon.contains("pass --limit 2"));
    assert!(stale_toon.contains("firkin generate to update"));
}

#[test]
fn render_verify_limits_rows_in_text_and_toon() {
    let base = Utf8PathBuf::from("/proj");
    let ok_1 = sample_verify_entry("alpha", base.join("src/alpha.ts"), true, Vec::new(), Vec::new());
    let ok_2 = sample_verify_entry("beta", base.join("src/beta.ts"), true, Vec::new(), Vec::new());
    let stale_3 = sample_verify_entry("gamma", base.join("src/gamma.ts"), false, vec!["G".to_owned()], Vec::new());
    let limited_text = render_verify(
        &base,
        &[ok_1.clone(), ok_2.clone(), stale_3.clone()],
        &[],
        &RunStats::default(),
        RenderOptions { format: RenderFormat::Text, verbose: false, quiet: false, limit: 2 },
    )
    .unwrap();
    assert!(limited_text.contains("stale src/gamma.ts"));
    assert!(limited_text.contains("ok src/alpha.ts"));
    assert!(!limited_text.contains("ok src/beta.ts"));
    assert!(limited_text.contains("help: showing 2 of 3 barrels; pass --limit 3"));

    let limited_toon = render_verify(
        &base,
        &[ok_1, ok_2, stale_3.clone()],
        &[],
        &RunStats::default(),
        RenderOptions { format: RenderFormat::Toon, verbose: false, quiet: false, limit: 1 },
    )
    .unwrap();
    assert!(limited_toon.contains("src/gamma.ts,stale,1,0"));
    assert!(limited_toon.contains("inSync: false"));
    assert!(limited_toon.contains("stale: 1"));
    assert!(limited_toon.contains("ok: 2"));

    let stale_4 = sample_verify_entry("delta", base.join("src/delta.ts"), false, vec!["D".to_owned()], Vec::new());
    let quiet_truncated = render_verify(
        &base,
        &[stale_3, stale_4],
        &[],
        &RunStats::default(),
        RenderOptions { format: RenderFormat::Text, verbose: false, quiet: true, limit: 1 },
    )
    .unwrap();
    assert!(quiet_truncated.contains("help: showing 1 of 2 barrels; pass --limit 2"));
}

#[test]
fn render_explain_whole_project_covers_text_json_and_toon() {
    let plan_extends = sample_plan(Some(("tsconfig.build.json", &["tsconfig.base.json"])), true);

    let text = render_explain(&plan_extends, None, RenderOptions::default()).unwrap();
    assert!(text.contains("tsconfig: tsconfig.build.json (extends tsconfig.base.json) (default)\n"));
    assert!(text.contains("type_format: declaration (default)"));
    assert!(text.contains("strip_internal: true (workspace defaults (/ws/firkin.toml))"));
    assert!(text.contains("specifier_extension: js (CLI flag)"));
    assert!(text.contains("cycles: warn (default)"));
    assert!(text.contains("header: false (/proj/firkin.toml)"));
    assert!(text.contains("exclude: src/secret.ts (default)"));
    assert!(
        text.contains("entries: index=src/index.ts, hooks=src/hooks/index.ts (shallow) [skipped] (/proj/firkin.toml)")
    );
    assert!(text.contains("files: 1 matched, 3 excluded ("));
    assert!(text.contains("enabled: true (default)\n"));

    let json =
        render_explain(&plan_extends, None, RenderOptions { format: RenderFormat::Json, ..RenderOptions::default() })
            .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["projectRoot"], "/proj");
    assert_eq!(parsed["tsconfig"], "tsconfig.build.json");
    assert_eq!(parsed["tsconfigExtends"], serde_json::json!(["tsconfig.base.json"]));
    assert_eq!(parsed["settings"].as_array().unwrap().len(), 9);
    assert_eq!(
        parsed["settings"][0],
        serde_json::json!({"setting": "tsconfig", "value": "tsconfig.build.json", "source": "default"})
    );
    assert_eq!(parsed["settings"][6]["setting"], "exclude");
    assert_eq!(parsed["settings"][7], serde_json::json!({ "setting": "omit", "value": "none", "source": "default" }));
    assert_eq!(parsed["settings"][8], serde_json::json!({"setting": "enabled", "value": "true", "source": "default"}));
    assert_eq!(parsed["entries"][1]["skipped"], true);
    assert_eq!(parsed["matchedFiles"], 1);
    assert!(parsed.get("fileQuery").is_none());

    let toon =
        render_explain(&plan_extends, None, RenderOptions { format: RenderFormat::Toon, ..RenderOptions::default() })
            .unwrap();
    assert!(toon.contains("settings[9]{setting,value,source}:"));
    assert!(toon.contains("tsconfig,tsconfig.build.json,default"));
    assert!(toon.contains("enabled,\"true\",default"));
    assert!(toon.contains("type_format,declaration,default"));
    assert!(toon.contains("exclude,src/secret.ts,default"));
    assert!(!toon.contains("included:"));

    let plan_plain_ts = sample_plan(Some(("tsconfig.json", &[])), false);
    let plain_text = render_explain(&plan_plain_ts, None, RenderOptions::default()).unwrap();
    assert!(plain_text.contains("tsconfig: tsconfig.json (default)\n"));
    assert!(plain_text.contains("files: 1 matched, 0 excluded\n"));

    let plan_no_ts = sample_plan(None, false);
    let no_ts_text = render_explain(&plan_no_ts, None, RenderOptions::default()).unwrap();
    assert!(no_ts_text.contains("tsconfig: none (default)\n"));
    let no_ts_json =
        render_explain(&plan_no_ts, None, RenderOptions { format: RenderFormat::Json, ..RenderOptions::default() })
            .unwrap();
    let no_ts_parsed: serde_json::Value = serde_json::from_str(&no_ts_json).unwrap();
    assert!(no_ts_parsed["tsconfig"].is_null());
}

#[test]
fn render_explain_single_file_queries_cover_included_excluded_diagnostics_and_outside() {
    let plan = sample_plan(Some(("tsconfig.json", &[])), true);

    for query in [
        Utf8Path::new("src/a.ts"),
        Utf8Path::new("./src/a.ts"),
        Utf8Path::new("src/sub/../a.ts"),
        Utf8Path::new("/proj/src/a.ts"),
    ] {
        let text = render_explain(&plan, Some(query), RenderOptions::default()).unwrap();
        assert_eq!(
            text,
            "file: src/a.ts\nstatus: included in entry `index` -> src/index.ts\nwarn src/a.ts: imports its own barrel\n"
        );
    }

    let inc_json = render_explain(
        &plan,
        Some(Utf8Path::new("src/a.ts")),
        RenderOptions { format: RenderFormat::Json, ..RenderOptions::default() },
    )
    .unwrap();
    let inc_parsed: serde_json::Value = serde_json::from_str(&inc_json).unwrap();
    assert_eq!(inc_parsed["fileQuery"]["path"], "src/a.ts");
    assert_eq!(inc_parsed["fileQuery"]["included"], true);
    assert_eq!(inc_parsed["fileQuery"]["entry"], "index");
    assert_eq!(inc_parsed["fileQuery"]["barrel"], "src/index.ts");
    assert_eq!(inc_parsed["fileQuery"]["diagnostics"][0]["code"], "cycle.barrel-self-import");
    assert!(inc_parsed["fileQuery"].get("excludedBy").is_none());

    let inc_toon = render_explain(
        &plan,
        Some(Utf8Path::new("src/a.ts")),
        RenderOptions { format: RenderFormat::Toon, ..RenderOptions::default() },
    )
    .unwrap();
    assert!(inc_toon.contains("path: src/a.ts"));
    assert!(inc_toon.contains("included: true"));
    assert!(inc_toon.contains("entry: index"));
    assert!(inc_toon.contains("diagnostics[1]{level,code,file,message}:"));

    let exc_text = render_explain(&plan, Some(Utf8Path::new("src/a.test.ts")), RenderOptions::default()).unwrap();
    assert_eq!(
        exc_text,
        "file: src/a.test.ts\nstatus: excluded (default floor (test/story/spec/.d.ts))\ndetail: matches *.test.ts\n"
    );

    let exc_json = render_explain(
        &plan,
        Some(Utf8Path::new("src/a.test.ts")),
        RenderOptions { format: RenderFormat::Json, ..RenderOptions::default() },
    )
    .unwrap();
    let exc_parsed: serde_json::Value = serde_json::from_str(&exc_json).unwrap();
    assert_eq!(exc_parsed["fileQuery"]["included"], false);
    assert_eq!(exc_parsed["fileQuery"]["excludedBy"], "default floor (test/story/spec/.d.ts)");
    assert_eq!(exc_parsed["fileQuery"]["detail"], "matches *.test.ts");

    let exc_toon = render_explain(
        &plan,
        Some(Utf8Path::new("src/a.test.ts")),
        RenderOptions { format: RenderFormat::Toon, ..RenderOptions::default() },
    )
    .unwrap();
    assert!(exc_toon.contains("included: false"));
    assert!(exc_toon.contains("excludedBy: default floor (test/story/spec/.d.ts)"));

    let exc_no_detail = render_explain(&plan, Some(Utf8Path::new("src/secret.ts")), RenderOptions::default()).unwrap();
    assert_eq!(exc_no_detail, "file: src/secret.ts\nstatus: excluded (firkin.toml exclude)\n");

    let outside_text = render_explain(&plan, Some(Utf8Path::new("README.md")), RenderOptions::default()).unwrap();
    assert_eq!(outside_text, "file: README.md\nstatus: excluded (outside all entry territories)\n");

    let outside_abs_json = render_explain(
        &plan,
        Some(Utf8Path::new("/elsewhere/foo.ts")),
        RenderOptions { format: RenderFormat::Json, ..RenderOptions::default() },
    )
    .unwrap();
    let outside_parsed: serde_json::Value = serde_json::from_str(&outside_abs_json).unwrap();
    assert_eq!(outside_parsed["fileQuery"]["path"], "/elsewhere/foo.ts");
    assert_eq!(outside_parsed["fileQuery"]["included"], false);
    assert_eq!(outside_parsed["fileQuery"]["excludedBy"], "outside all entry territories");

    let outside_toon = render_explain(
        &plan,
        Some(Utf8Path::new("README.md")),
        RenderOptions { format: RenderFormat::Toon, ..RenderOptions::default() },
    )
    .unwrap();
    assert!(outside_toon.contains("excludedBy: outside all entry territories"));
}

#[test]
fn empty_entries_emit_counted_summary_and_workspace_explain_covers_all_formats() {
    let base = Utf8PathBuf::from("/ws");
    let gen_empty = render_generate(&base, &[], &[], &RunStats::default(), RenderOptions::default()).unwrap();
    assert_eq!(gen_empty, "summary: 0 written, 0 unchanged, 0 files skipped\n");

    let ver_empty = render_verify(&base, &[], &[], &RunStats::default(), RenderOptions::default()).unwrap();
    assert_eq!(ver_empty, "summary: 0 barrels checked, 0 stale\n");

    let empty_ws_explain = render_explain_workspace(&base, &[], &[], RenderOptions::default()).unwrap();
    assert_eq!(empty_ws_explain, "workspace: 0 projects discovered\n");

    let plan = sample_plan(Some(("tsconfig.json", &[])), true);
    let err_diag = Diagnostic::new(
        DiagnosticLevel::Error,
        DiagnosticCode::WorkspaceProjectError,
        "bad tsconfig",
        Some(base.join("packages/broken")),
    );

    let text = render_explain_workspace(
        &base,
        std::slice::from_ref(&plan),
        std::slice::from_ref(&err_diag),
        RenderOptions::default(),
    )
    .unwrap();
    assert!(text.contains("project: /proj"));
    assert!(text.contains("error packages/broken: bad tsconfig"));

    let truncated_ws_explain = render_explain_workspace(
        &base,
        &[plan.clone(), plan.clone()],
        &[],
        RenderOptions { format: RenderFormat::Text, verbose: false, quiet: false, limit: 1 },
    )
    .unwrap();
    assert!(truncated_ws_explain.contains("help: showing 1 of 2 projects; pass --limit 2"));

    let json = render_explain_workspace(
        &base,
        std::slice::from_ref(&plan),
        std::slice::from_ref(&err_diag),
        RenderOptions { format: RenderFormat::Json, ..RenderOptions::default() },
    )
    .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["workspaceRoot"], "/ws");
    assert_eq!(parsed["projects"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["diagnostics"].as_array().unwrap().len(), 1);

    let toon = render_explain_workspace(
        &base,
        &[plan],
        &[err_diag],
        RenderOptions { format: RenderFormat::Toon, ..RenderOptions::default() },
    )
    .unwrap();
    assert_eq!(
        toon.lines().take(2).collect::<Vec<_>>(),
        ["error: invalid_input", "message: \"[workspace.project-error] bad tsconfig\""]
    );
    assert!(toon.contains("projects[1]{project,tsconfig,entries,matched,excluded}:"));
    assert!(toon.contains("diagnostics[1]{level,code,file,message}:"));
}

#[test]
fn diagnostics_error_names_the_first_error_and_counts_all_of_them() {
    assert!(diagnostics_error(&[report_diag(DiagnosticLevel::Warn, "noise")]).is_none());
    let diags = vec![
        report_diag(DiagnosticLevel::Warn, "noise"),
        report_diag(DiagnosticLevel::Error, "one"),
        report_diag(DiagnosticLevel::Error, "two"),
    ];
    let error = diagnostics_error(&diags).unwrap();
    assert_eq!(
        error.render(MichiFormat::Text),
        "error: invalid_input\nmessage: \"[test.code] one\"\nhelp[1]: the `diagnostics` section lists all 2 errors"
    );
}

#[test]
fn toon_generate_with_an_error_diagnostic_leads_with_the_error_block() {
    let base = Utf8PathBuf::from("/proj");
    let entry = sample_generate_entry("index", base.join("src/index.ts"), true, 1);
    let diag = Diagnostic::new(DiagnosticLevel::Error, DiagnosticCode::CycleExportStar, "cycle detected", None);
    let toon = RenderOptions { format: RenderFormat::Toon, ..RenderOptions::default() };
    let rendered = render_generate(&base, &[entry], &[diag], &RunStats::default(), toon).unwrap();
    assert_eq!(
        rendered.lines().take(2).collect::<Vec<_>>(),
        ["error: invalid_input", "message: \"[cycle.export-star] cycle detected\""]
    );
    assert_eq!(rendered.lines().last(), Some("help[1]: the `diagnostics` section lists it"));
}

fn report_diag(level: DiagnosticLevel, message: &str) -> ReportDiagnostic {
    ReportDiagnostic {
        level,
        code: "test.code".to_owned(),
        message: message.to_owned(),
        file: None,
        fields: BTreeMap::new(),
    }
}

#[test]
fn text_diagnostics_keep_input_order_when_nothing_is_truncated() {
    let diags = vec![report_diag(DiagnosticLevel::Warn, "first"), report_diag(DiagnosticLevel::Error, "second")];
    let mut out = String::new();
    render_text_diagnostics(&mut out, &diags, 2, false);
    assert_eq!(out, "warn first\nerror second\n");
}

#[test]
fn quiet_text_diagnostics_still_hint_at_hidden_errors() {
    let diags = vec![
        report_diag(DiagnosticLevel::Error, "one"),
        report_diag(DiagnosticLevel::Warn, "noise"),
        report_diag(DiagnosticLevel::Error, "two"),
        report_diag(DiagnosticLevel::Error, "three"),
    ];
    let mut out = String::new();
    render_text_diagnostics(&mut out, &diags, 2, true);
    assert_eq!(out, "error one\nerror two\nhelp: showing 2 of 3 diagnostics; pass --limit 3\n");
}

#[test]
fn toon_explain_lists_omitted_exports_only_when_some_were_left_out() {
    let toon_opts = RenderOptions { format: RenderFormat::Toon, ..RenderOptions::default() };
    let mut plan = sample_plan(Some(("tsconfig.json", &[])), false);
    let without = render_explain(&plan, None, toon_opts).unwrap();
    assert_eq!(without.lines().last(), Some("  hooks,src/hooks/index.ts,shallow,true"));

    plan.entries[0].omitted_exports = BTreeMap::from([(OmitReason::DefaultExport, 2)]);
    let with = render_explain(&plan, None, toon_opts).unwrap();
    assert_eq!(with.lines().last(), Some("\"export default\": 2"));
}

#[test]
fn toon_verify_keeps_entry_order_when_nothing_is_truncated() {
    let base = Utf8PathBuf::from("/proj");
    let ok = sample_verify_entry("a", base.join("src/a.ts"), true, Vec::new(), Vec::new());
    let stale = sample_verify_entry("b", base.join("src/b.ts"), false, vec!["B".to_owned()], Vec::new());
    let toon = RenderOptions { format: RenderFormat::Toon, limit: 2, ..RenderOptions::default() };
    let rendered = render_verify(&base, &[ok, stale], &[], &RunStats::default(), toon).unwrap();
    assert_eq!(
        rendered,
        concat!(
            "error: conflict\n",
            "message: 1 of 2 barrels are stale\n",
            "verify[2]{file,status,missing,extra}:\n",
            "  src/a.ts,ok,0,0\n",
            "  src/b.ts,stale,1,0\n",
            "inSync: false\n",
            "stale: 1\n",
            "ok: 1\n",
            "help[1]: firkin generate to update",
        )
    );
}

#[test]
fn text_workspace_explain_separates_projects_with_one_blank_line() {
    let plan = sample_plan(Some(("tsconfig.json", &[])), false);
    let rendered =
        render_explain_workspace(Utf8Path::new("/"), &[plan.clone(), plan], &[], RenderOptions::default()).unwrap();
    let project_block = concat!(
        "project: proj\n",
        "tsconfig: tsconfig.json (default)\n",
        "type_format: declaration (default)\n",
        "strip_internal: true (workspace defaults (/ws/firkin.toml))\n",
        "specifier_extension: js (CLI flag)\n",
        "cycles: warn (default)\n",
        "header: false (/proj/firkin.toml)\n",
        "exclude: src/secret.ts (default)\n",
        "omit: none (default)\n",
        "enabled: true (default)\n",
        "entries: index=src/index.ts, hooks=src/hooks/index.ts (shallow) [skipped] (/proj/firkin.toml)\n",
        "files: 1 matched, 0 excluded\n",
    );
    assert_eq!(rendered, format!("{project_block}\n{project_block}"));
}

#[test]
fn text_explain_reports_left_out_exports_only_when_some_were() {
    let mut plan = sample_plan(Some(("tsconfig.json", &[])), false);
    let without = render_explain(&plan, None, RenderOptions::default()).unwrap();
    assert_eq!(without.lines().last(), Some("files: 1 matched, 0 excluded"));

    plan.entries[0].omitted_exports = BTreeMap::from([(OmitReason::DefaultExport, 2)]);
    let with = render_explain(&plan, None, RenderOptions::default()).unwrap();
    assert_eq!(with.lines().last(), Some("exports: 2 left out (export default 2)"));
}

#[test]
fn text_verify_keeps_entry_order_and_shows_the_diff_only_without_export_lists() {
    let base = Utf8PathBuf::from("/proj");
    let ok = sample_verify_entry("a", base.join("src/a.ts"), true, Vec::new(), Vec::new());
    let mut listed = sample_verify_entry("b", base.join("src/b.ts"), false, vec!["B".to_owned()], Vec::new());
    listed.diff = "+export { B } from \"./b\";".to_owned();
    let mut diff_only = sample_verify_entry("c", base.join("src/c.ts"), false, Vec::new(), Vec::new());
    diff_only.diff = "-// header".to_owned();

    let text = RenderOptions { limit: 3, ..RenderOptions::default() };
    let rendered = render_verify(&base, &[ok, listed, diff_only], &[], &RunStats::default(), text).unwrap();
    assert_eq!(
        rendered,
        "ok src/a.ts\nstale src/b.ts\n  + B\nstale src/c.ts\n  -// header\nhelp: firkin generate to update\n"
    );
}
