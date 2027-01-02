use camino::Utf8PathBuf;

use super::*;

#[test]
fn export_kind_merge_never_downgrades_value() {
    assert_eq!(ExportKind::Value.merge(ExportKind::Type), ExportKind::Value);
    assert_eq!(ExportKind::Type.merge(ExportKind::Value), ExportKind::Value);
    assert_eq!(ExportKind::Value.merge(ExportKind::Value), ExportKind::Value);
    assert_eq!(ExportKind::Type.merge(ExportKind::Type), ExportKind::Type);
}

#[test]
fn relative_path_normalizes_separators_and_dot_prefix() {
    assert_eq!(RelativePath::new("./src\\button.ts").as_str(), "src/button.ts");
    assert_eq!(RelativePath::new("utils/clamp.ts").as_str(), "utils/clamp.ts");
}

#[test]
fn diagnostics_sort_by_file_code_message() {
    let mut diags = vec![
        Diagnostic::new(DiagnosticLevel::Warn, DiagnosticCode::StarUnresolved, "msg", Some(Utf8PathBuf::from("b.ts"))),
        Diagnostic::new(
            DiagnosticLevel::Warn,
            DiagnosticCode::ConfigUnmatchedOmit,
            "msg2",
            Some(Utf8PathBuf::from("a.ts")),
        ),
        Diagnostic::new(
            DiagnosticLevel::Warn,
            DiagnosticCode::ConfigUnmatchedOmit,
            "msg1",
            Some(Utf8PathBuf::from("a.ts")),
        ),
        Diagnostic::new(DiagnosticLevel::Info, DiagnosticCode::DerivedSpecifierExtension, "info", None),
    ];
    Diagnostic::sort_deterministic(&mut diags);
    assert_eq!(diags[0].file, None);
    assert_eq!(diags[1].message, "msg1");
    assert_eq!(diags[2].message, "msg2");
    assert_eq!(diags[3].file, Some(Utf8PathBuf::from("b.ts")));
}

#[test]
fn enum_parsers_reject_unknown_values() {
    assert!(DepthMode::parse("directory-modules").is_ok());
    assert!(DepthMode::parse("invalid").is_err());
    assert!(TypeFormat::parse("modifier").is_ok());
    assert!(TypeFormat::parse("bad").is_err());
    assert!(SpecifierExtension::parse("js").is_ok());
    assert!(SpecifierExtension::parse("mjs").is_err());
    assert!(CyclePolicy::parse("error").is_ok());
    assert!(CyclePolicy::parse("ignore").is_err());
}

#[test]
fn follow_policy_parses_each_value_and_rejects_others() {
    assert_eq!(FollowPolicy::parse("never").ok(), Some(FollowPolicy::Never));
    assert_eq!(FollowPolicy::parse("workspace").ok(), Some(FollowPolicy::Workspace));
    match FollowPolicy::parse("always") {
        Err(crate::error::FirkinError::InvalidConfigValue { key, value, expected }) => {
            assert_eq!((key.as_str(), value.as_str(), expected), ("follow", "always", "never, workspace"));
        }
        other => assert_eq!(format!("{other:?}"), "InvalidConfigValue"),
    }
}

#[test]
fn display_implementations_cover_all_domain_types() {
    let rel = RelativePath::new("src/button.ts");
    assert_eq!(rel.as_ref(), "src/button.ts");
    assert_eq!(rel.to_string(), "src/button.ts");

    assert_eq!(DepthMode::Recursive.to_string(), "recursive");
    assert_eq!(DepthMode::Shallow.to_string(), "shallow");
    assert_eq!(DepthMode::DirectoryModules.to_string(), "directory-modules");

    assert_eq!(TypeFormat::Declaration.to_string(), "declaration");
    assert_eq!(TypeFormat::Modifier.to_string(), "modifier");

    assert_eq!(SpecifierExtension::Auto.to_string(), "auto");
    assert_eq!(SpecifierExtension::None.to_string(), "none");
    assert_eq!(SpecifierExtension::Js.to_string(), "js");
    assert_eq!(SpecifierExtension::Ts.to_string(), "ts");

    assert_eq!(ResolvedExtension::None.to_string(), "none");
    assert_eq!(ResolvedExtension::Js.to_string(), "js");
    assert_eq!(ResolvedExtension::Ts.to_string(), "ts");

    assert_eq!(CyclePolicy::Warn.to_string(), "warn");
    assert_eq!(CyclePolicy::Error.to_string(), "error");
    assert_eq!(CyclePolicy::Off.to_string(), "off");

    let sources = [
        (ValueSource::CliFlag, "CLI flag"),
        (ValueSource::ProjectConfig(Utf8PathBuf::from("firkin.toml")), "firkin.toml"),
        (ValueSource::WorkspaceDefaults(Utf8PathBuf::from("../firkin.toml")), "workspace defaults (../firkin.toml)"),
        (ValueSource::Tsconfig("stripInternal".to_owned()), "tsconfig (stripInternal)"),
        (ValueSource::PackageJson(Utf8PathBuf::from("package.json")), "package.json (package.json)"),
        (ValueSource::Default, "default"),
    ];
    for (src, expected) in sources {
        assert_eq!(src.to_string(), expected);
    }

    let reasons = [
        (ExcludeReason::DefaultFloor, "default floor (test/story/spec/.d.ts)"),
        (ExcludeReason::DenyDir, "denied directory"),
        (ExcludeReason::Tsconfig, "tsconfig include/exclude"),
        (ExcludeReason::UserExclude, "firkin.toml exclude"),
        (ExcludeReason::EntryExcludeDir, "entry exclude_dirs"),
        (ExcludeReason::PeerBoundary, "peer entry boundary"),
        (ExcludeReason::SelfOutput, "entry output file"),
        (ExcludeReason::NestedProject, "nested project"),
        (ExcludeReason::DepthBoundary, "entry depth boundary"),
        (ExcludeReason::UnsupportedExtension, "unsupported extension"),
    ];
    for (reason, expected) in reasons {
        assert_eq!(reason.to_string(), expected);
    }

    let d_file =
        Diagnostic::new(DiagnosticLevel::Error, DiagnosticCode::IoReadError, "boom", Some(Utf8PathBuf::from("a.ts")));
    assert_eq!(d_file.to_string(), "[error] a.ts: boom");
    let d_no_file = Diagnostic::new(DiagnosticLevel::Info, DiagnosticCode::DerivedSpecifierExtension, "note", None);
    assert_eq!(d_no_file.to_string(), "[info] note");
    assert!(d_no_file.is_derived_info());
}

/// Codes listed in the implemented diagnostic catalog, in table order.
fn catalog_codes() -> Vec<&'static str> {
    let spec = include_str!("../../../../docs/spec/04-cycles-and-diagnostics.md");
    let table = spec.split("## Implemented diagnostic catalog").nth(1).unwrap();
    table
        .lines()
        .skip_while(|line| !line.starts_with("| `"))
        .take_while(|line| line.starts_with("| `"))
        .map(|line| line.split('`').nth(1).unwrap())
        .collect()
}

#[test]
fn every_diagnostic_code_round_trips_through_its_wire_form() {
    for &code in DiagnosticCode::ALL {
        assert_eq!(code.as_str().parse::<DiagnosticCode>().unwrap(), code);
        assert_eq!(code.to_string(), code.as_str());
    }
}

#[test]
fn diagnostic_catalog_lists_exactly_the_enum_codes() {
    let mut enum_codes: Vec<&str> = DiagnosticCode::ALL.iter().map(|code| code.as_str()).collect();
    enum_codes.sort_unstable();
    let catalog = catalog_codes();
    let mut sorted = catalog.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), catalog.len(), "catalog lists a code twice");
    assert_eq!(sorted, enum_codes);
    for code in catalog {
        assert_eq!(code.parse::<DiagnosticCode>().unwrap().as_str(), code);
    }
}

#[test]
fn unknown_diagnostic_code_is_rejected_with_the_value() {
    let err = "cycle.export_star".parse::<DiagnosticCode>().unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid value `cycle.export_star` for `diagnostic code`; expected one of: the dotted codes in the diagnostic catalog"
    );
}
