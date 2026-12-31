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
        Diagnostic::new(DiagnosticLevel::Warn, "b.code", "msg", Some(Utf8PathBuf::from("b.ts"))),
        Diagnostic::new(DiagnosticLevel::Warn, "a.code", "msg2", Some(Utf8PathBuf::from("a.ts"))),
        Diagnostic::new(DiagnosticLevel::Warn, "a.code", "msg1", Some(Utf8PathBuf::from("a.ts"))),
        Diagnostic::new(DiagnosticLevel::Info, "derived.x", "info", None),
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

    let d_file = Diagnostic::new(DiagnosticLevel::Error, "e.1", "boom", Some(Utf8PathBuf::from("a.ts")));
    assert_eq!(d_file.to_string(), "[error] a.ts: boom");
    let d_no_file = Diagnostic::new(DiagnosticLevel::Info, "derived.x", "note", None);
    assert_eq!(d_no_file.to_string(), "[info] note");
    assert!(d_no_file.is_derived_info());
}
