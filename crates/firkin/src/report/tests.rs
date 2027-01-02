use std::collections::BTreeMap;
use std::fs;

use camino::{Utf8Path, Utf8PathBuf};
use tempfile::TempDir;

use super::*;
use crate::config::ProjectOverrides;
use crate::session::Session;
use crate::types::{
    BarrelExport, CyclePolicy, EntryPlan, ExcludeReason, ExportKind, FileDecision, ProjectSettings, Provenanced,
    ResolvedEntry, ResolvedExtension, TypeFormat, ValueSource,
};

#[test]
fn explain_report_includes_exclude_provenance_and_file_diagnostics() {
    let base = Utf8PathBuf::from("/proj");
    let mut excluded_counts = BTreeMap::new();
    excluded_counts.insert(ExcludeReason::UserExclude, 1);

    let file_warn = Diagnostic::new(
        DiagnosticLevel::Warn,
        DiagnosticCode::CycleBarrelSelfImport,
        "module imports its own barrel",
        Some(base.join("src/button.ts")),
    );
    let other_warn = Diagnostic::new(
        DiagnosticLevel::Warn,
        DiagnosticCode::ExportDuplicate,
        "duplicate export",
        Some(base.join("src/other.ts")),
    );

    let plan = ProjectPlan {
        project_root: base.clone(),
        settings: ProjectSettings {
            project_root: base.clone(),
            tsconfig_path: Provenanced::new(Some(base.join("tsconfig.json")), ValueSource::Default),
            enabled: Provenanced::new(true, ValueSource::Default),
            tsconfig_extends: Vec::new(),
            type_format: Provenanced::new(TypeFormat::Declaration, ValueSource::Default),
            strip_internal: Provenanced::new(false, ValueSource::Default),
            specifier_extension: Provenanced::new(ResolvedExtension::None, ValueSource::Default),
            cycles: Provenanced::new(CyclePolicy::Warn, ValueSource::Default),
            header: Provenanced::new(true, ValueSource::Default),
            exclude: Provenanced::new(
                vec!["**/*.stories.ts".to_owned()],
                ValueSource::ProjectConfig(base.join("firkin.toml")),
            ),
            entries: Provenanced::new(
                vec![ResolvedEntry {
                    name: "index".to_owned(),
                    output_path: base.join("src/index.ts"),
                    source_dir: base.join("src"),
                    depth: DepthMode::DirectoryModules,
                    exclude_dirs: Vec::new(),
                    peer_excluded_subtrees: Vec::new(),
                    peer_output_paths: Vec::new(),
                    skipped: false,
                }],
                ValueSource::Default,
            ),
            omit: Provenanced::new(
                vec!["legacy".to_owned(), "old".to_owned()],
                ValueSource::ProjectConfig(base.join("firkin.toml")),
            ),
        },
        entries: vec![EntryPlan {
            name: "index".to_owned(),
            output_path: base.join("src/index.ts"),
            content: String::new(),
            export_count: 1,
            export_names: vec!["Button".to_owned()],
            exports: Vec::new(),
            inputs: Vec::new(),
            matched_files: vec![Utf8PathBuf::from("src/button.ts")],
            excluded_counts,
            file_decisions: vec![FileDecision {
                path: Utf8PathBuf::from("src/button.ts"),
                entry: Some("index".to_owned()),
                excluded_by: None,
                detail: None,
            }],
            diagnostics: vec![file_warn, other_warn],
            omitted_exports: BTreeMap::new(),
        }],
        diagnostics: vec![Diagnostic::new(
            DiagnosticLevel::Info,
            DiagnosticCode::DerivedSpecifierExtension,
            "derived info",
            Some(base.join("src/button.ts")),
        )],
    };

    let report = ExplainReport::from_plan(&plan, Some(Utf8Path::new("src/button.ts")), false);
    assert_eq!(report.settings.len(), 9);
    assert_eq!(
        report.settings[7],
        ExplainSetting {
            setting: "omit".to_owned(),
            value: "legacy, old".to_owned(),
            source: "/proj/firkin.toml".to_owned(),
        }
    );
    assert_eq!(
        report.settings[0],
        ExplainSetting {
            setting: "tsconfig".to_owned(),
            value: "tsconfig.json".to_owned(),
            source: "default".to_owned(),
        }
    );
    assert_eq!(
        report.settings[8],
        ExplainSetting { setting: "enabled".to_owned(), value: "true".to_owned(), source: "default".to_owned() }
    );
    assert_eq!(
        report.settings[6],
        ExplainSetting {
            setting: "exclude".to_owned(),
            value: "**/*.stories.ts".to_owned(),
            source: "/proj/firkin.toml".to_owned(),
        }
    );
    assert_eq!(report.entries[0].depth, DepthMode::DirectoryModules);

    let fq = report.file_query.unwrap();
    assert_eq!(fq.path, "src/button.ts");
    assert!(fq.included);
    assert_eq!(fq.file_diagnostics.len(), 1);
    assert_eq!(fq.file_diagnostics[0].code, "cycle.barrel-self-import");
    assert_eq!(fq.file_diagnostics[0].file.as_deref(), Some("src/button.ts"));

    let verbose_report = ExplainReport::from_plan(&plan, Some(Utf8Path::new("src/button.ts")), true);
    assert_eq!(verbose_report.file_query.unwrap().file_diagnostics.len(), 2);
}

#[test]
fn generate_and_verify_reports_aggregate_counts_and_filter_derived() {
    let base = Utf8PathBuf::from("/proj");
    let mut excluded_counts = BTreeMap::new();
    excluded_counts.insert(ExcludeReason::DefaultFloor, 2);

    let a_export = BarrelExport { name: "a".to_owned(), kind: ExportKind::Value, file: base.join("src/a.ts") };
    let gen_entries = vec![EntryGenerateResult {
        name: "index".to_owned(),
        file: base.join("src/index.ts"),
        content: String::new(),
        changed: true,
        export_count: 4,
        exports: vec![a_export.clone()],
        excluded_counts,
        diagnostics: vec![Diagnostic::new(
            DiagnosticLevel::Error,
            DiagnosticCode::CycleExportStar,
            "cycle detected",
            Some(base.join("src/a.ts")),
        )],
        omitted_exports: BTreeMap::new(),
    }];
    let project_diags =
        vec![Diagnostic::new(DiagnosticLevel::Info, DiagnosticCode::DerivedSpecifierExtension, "derived", None)];
    let stats = RunStats { files_scanned: 3, files_parsed: 2, cache_hits: 1, resolvers_created: 1 };

    let gen_report = GenerateReport::from_results(&base, &gen_entries, &project_diags, &stats, false);
    assert_eq!(gen_report.written, 1);
    assert_eq!(gen_report.entries[0].exports, vec![a_export]);
    assert_eq!(gen_report.unchanged, 0);
    assert_eq!(gen_report.skipped_files.get("default floor (test/story/spec/.d.ts)"), Some(&2));
    assert_eq!(gen_report.diagnostics.len(), 1);
    assert!(gen_report.has_error);
    assert_eq!(gen_report.stats, stats);

    let verify_entries = vec![EntryVerifyResult {
        name: "index".to_owned(),
        file: base.join("src/index.ts"),
        in_sync: false,
        diff: "+ A".to_owned(),
        missing_exports: vec!["A".to_owned()],
        extra_exports: Vec::new(),
        diagnostics: Vec::new(),
    }];
    let ver_report = VerifyReport::from_results(&base, &verify_entries, &project_diags, &stats, true);
    assert!(!ver_report.in_sync);
    assert_eq!(ver_report.stale, 1);
    assert_eq!(ver_report.diagnostics.len(), 1);
    assert!(!ver_report.has_error);
}

#[test]
fn explain_file_in_disabled_project_reports_project_disabled() {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/button.ts"), "export const Button = 1;\n").unwrap();
    fs::write(root.join("firkin.toml"), "enabled = false\n").unwrap();

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &ProjectOverrides::default()).unwrap();
    let report = ExplainReport::from_plan(&plan, Some(Utf8Path::new("src/button.ts")), false);
    let fq = report.file_query.unwrap();
    assert!(!fq.included);
    assert_eq!(fq.excluded_by.as_deref(), Some("project disabled"));
    assert_eq!(fq.detail.as_deref(), Some("enabled = false"));
}

#[test]
fn generate_report_has_no_error_when_only_warnings_and_infos_exist() {
    let base = Utf8PathBuf::from("/proj");
    let project_diags = vec![
        Diagnostic::new(DiagnosticLevel::Warn, DiagnosticCode::WorkspaceSkipUnchecked, "warning", None),
        Diagnostic::new(DiagnosticLevel::Info, DiagnosticCode::ScanNestedProject, "note", None),
    ];
    let report = GenerateReport::from_results(&base, &[], &project_diags, &RunStats::default(), true);
    assert_eq!(report.diagnostics.len(), 2);
    assert!(!report.has_error);
}

#[test]
fn explain_file_matches_diagnostics_by_relative_or_canonical_path() {
    let dir = TempDir::new().unwrap();
    let real = Utf8PathBuf::from_path_buf(dir.path().canonicalize().unwrap()).unwrap().join("real");
    let link = real.with_file_name("link");
    fs::create_dir_all(real.join("src")).unwrap();
    fs::write(real.join("src/button.ts"), "export const Button = 1;\n").unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let session = Session::new();
    let mut plan = session.plan_project(&link, None, None, &ProjectOverrides::default()).unwrap();
    plan.diagnostics.push(Diagnostic::new(
        DiagnosticLevel::Warn,
        DiagnosticCode::ExportDuplicate,
        "via link",
        Some(link.join("src/button.ts")),
    ));
    plan.diagnostics.push(Diagnostic::new(
        DiagnosticLevel::Warn,
        DiagnosticCode::StarUnresolved,
        "via real",
        Some(real.join("src/button.ts")),
    ));

    let report = ExplainReport::from_plan(&plan, Some(Utf8Path::new("src/button.ts")), false);
    let codes: Vec<String> = report.file_query.unwrap().file_diagnostics.into_iter().map(|diag| diag.code).collect();
    assert_eq!(codes, vec!["export.duplicate".to_owned(), "star.unresolved".to_owned()]);
}
