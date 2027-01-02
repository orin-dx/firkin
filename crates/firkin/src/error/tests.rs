use super::*;

#[test]
fn unknown_key_formats_suggestion() {
    let with_suggestion = FirkinError::UnknownConfigKey {
        path: Utf8PathBuf::from("firkin.toml"),
        key: "type_formats".to_owned(),
        suggestion: Some("type_format".to_owned()),
    };
    assert_eq!(
        with_suggestion.to_string(),
        "unknown config key `type_formats` in firkin.toml; did you mean `type_format`?"
    );

    let without_suggestion = FirkinError::UnknownConfigKey {
        path: Utf8PathBuf::from("firkin.toml"),
        key: "zzz".to_owned(),
        suggestion: None,
    };
    assert_eq!(without_suggestion.to_string(), "unknown config key `zzz` in firkin.toml");
}

#[test]
fn io_error_converts_via_from() {
    let io_err = FileIoError::read("/tmp/missing.ts", std::io::Error::other("not found"));
    let err: FirkinError = io_err.into();
    assert_eq!(err.to_string(), "failed to read /tmp/missing.ts: not found");
    assert_eq!(err.code(), "firkin::io");
    assert!(!err.is_config_or_usage_error());
    assert_ne!(err.help_text(), "");
}

#[test]
fn every_error_variant_has_code_help_and_exit_classification() {
    let cases = vec![
        (FirkinError::Io(FileIoError::read("/a", std::io::Error::other("io"))), "firkin::io", false),
        (
            FirkinError::InvalidConfig { path: Utf8PathBuf::from("firkin.toml"), detail: "bad".to_owned() },
            "firkin::config::invalid",
            true,
        ),
        (
            FirkinError::UnknownConfigKey {
                path: Utf8PathBuf::from("firkin.toml"),
                key: "foo".to_owned(),
                suggestion: None,
            },
            "firkin::config::unknown_key",
            true,
        ),
        (
            FirkinError::InvalidConfigValue {
                path: None,
                key: "cycles".to_owned(),
                value: "bad".to_owned(),
                expected: "warn, error, off",
            },
            "firkin::config::invalid_value",
            true,
        ),
        (
            FirkinError::EntryPathEscapesRoot {
                entry: "index".to_owned(),
                path: Utf8PathBuf::from("../x.ts"),
                resolved: None,
                root: Utf8PathBuf::from("/proj"),
            },
            "firkin::config::entry_escape",
            true,
        ),
        (
            FirkinError::UnknownEntry {
                key: EntryRefKey::Skip,
                name: "nope".to_owned(),
                origin: ValueSource::CliFlag,
                suggestion: None,
                known: vec!["index".to_owned()],
            },
            "firkin::config::unknown_entry",
            true,
        ),
        (FirkinError::Usage { message: "bad usage".to_owned() }, "firkin::usage", true),
        (
            FirkinError::TsconfigLoad { path: Utf8PathBuf::from("tsconfig.json"), reason: "bad".to_owned() },
            "firkin::tsconfig::load",
            false,
        ),
        (
            FirkinError::TsconfigExtendsDepth { path: Utf8PathBuf::from("tsconfig.json"), limit: 64 },
            "firkin::tsconfig::extends_depth",
            false,
        ),
        (FirkinError::PlanningThreads { source: thread_pool_build_error() }, "firkin::threads", false),
        (
            FirkinError::PackageJsonParse { path: Utf8PathBuf::from("package.json"), reason: "bad".to_owned() },
            "firkin::package_json::parse",
            false,
        ),
        (
            FirkinError::NonBarrelTarget { path: Utf8PathBuf::from("src/index.ts") },
            "firkin::write::non_barrel_target",
            false,
        ),
        (
            FirkinError::EmptyBarrel {
                entry: "index".to_owned(),
                path: Utf8PathBuf::from("src/index.ts"),
                existing_exports: 3,
            },
            "firkin::write::empty_barrel",
            false,
        ),
        (
            FirkinError::OutputCollision {
                output: Utf8PathBuf::from("/ws/shared.ts"),
                first_project: Utf8PathBuf::from("/ws/a"),
                first_entry: "index".to_owned(),
                second_project: Utf8PathBuf::from("/ws/b"),
                second_entry: "main".to_owned(),
            },
            "firkin::workspace::output_collision",
            false,
        ),
        (FirkinError::NonUtf8Path { display: "/bad".to_owned() }, "firkin::path::non_utf8", false),
        (FirkinError::PromptAborted { detail: "ctrl-c".to_owned() }, "firkin::init::aborted", false),
    ];

    for (err, expected_code, expected_config_class) in cases {
        assert_eq!(err.code(), expected_code);
        assert_eq!(err.is_config_or_usage_error(), expected_config_class);
        assert!(!err.help_text().is_empty(), "missing help_text for {expected_code}");
    }
}

#[test]
fn extends_depth_and_non_barrel_errors_render_their_messages() {
    let too_deep = FirkinError::TsconfigExtendsDepth { path: Utf8PathBuf::from("/p/tsconfig.json"), limit: 64 };
    assert_eq!(too_deep.to_string(), "tsconfig `extends` chain from /p/tsconfig.json is deeper than 64 configs");
    assert_eq!(too_deep.help_text(), "shorten the `extends` chain; real chains are a handful of configs deep");

    let non_barrel = FirkinError::NonBarrelTarget { path: Utf8PathBuf::from("src/index.ts") };
    assert_eq!(non_barrel.to_string(), "refusing to overwrite non-barrel file src/index.ts");
}

/// A real build failure: the second global pool initialization is always refused.
fn thread_pool_build_error() -> rayon::ThreadPoolBuildError {
    let first = rayon::ThreadPoolBuilder::new().build_global();
    match first {
        Err(err) => err,
        Ok(()) => rayon::ThreadPoolBuilder::new().build_global().unwrap_err(),
    }
}

#[test]
fn planning_threads_error_names_the_build_failure() {
    let source = thread_pool_build_error();
    let detail = source.to_string();
    let err = FirkinError::PlanningThreads { source };
    assert_eq!(err.to_string(), format!("failed to start the planning thread pool: {detail}"));
    assert_eq!(std::error::Error::source(&err).map(ToString::to_string), Some(detail));
}

#[test]
fn write_containment_errors_render_entry_names_and_counts() {
    let empty = FirkinError::EmptyBarrel {
        entry: "index".to_owned(),
        path: Utf8PathBuf::from("src/index.ts"),
        existing_exports: 3,
    };
    assert_eq!(
        empty.to_string(),
        "refusing to replace src/index.ts (3 existing exports) with an empty barrel: entry `index` matched no exports"
    );
    assert_eq!(
        empty.help_text(),
        "the tsconfig file set may match no scanned files (for example a `files`-only tsconfig); run `firkin explain`, or re-run with --force"
    );

    let collision = FirkinError::OutputCollision {
        output: Utf8PathBuf::from("/ws/a/src/A/index.ts"),
        first_project: Utf8PathBuf::from("/ws/a"),
        first_entry: "lower".to_owned(),
        second_project: Utf8PathBuf::from("/ws/a"),
        second_entry: "upper".to_owned(),
    };
    assert_eq!(
        collision.to_string(),
        "output collision at /ws/a/src/A/index.ts: claimed by entry `lower` in /ws/a and entry `upper` in /ws/a"
    );
}

#[test]
fn entry_escape_message_names_the_resolved_target_only_for_symlink_escapes() {
    let lexical = FirkinError::EntryPathEscapesRoot {
        entry: "index".to_owned(),
        path: Utf8PathBuf::from("../x.ts"),
        resolved: None,
        root: Utf8PathBuf::from("/proj"),
    };
    assert_eq!(lexical.to_string(), "entry `index` path `../x.ts` escapes project root `/proj`");

    let symlinked = FirkinError::EntryPathEscapesRoot {
        entry: "index".to_owned(),
        path: Utf8PathBuf::from("/proj/src/index.ts"),
        resolved: Some(Utf8PathBuf::from("/outside/index.ts")),
        root: Utf8PathBuf::from("/proj"),
    };
    assert_eq!(
        symlinked.to_string(),
        "entry `index` path `/proj/src/index.ts` resolves to `/outside/index.ts` outside project root `/proj`"
    );
}

#[test]
fn firkin_toml_extends_errors_render_their_messages() {
    let missing = FirkinError::ConfigExtendsMissing {
        path: Utf8PathBuf::from("/p/firkin.toml"),
        target: Utf8PathBuf::from("/shared/base.toml"),
    };
    assert_eq!(missing.to_string(), "`extends` in /p/firkin.toml names /shared/base.toml, which does not exist");
    assert_eq!(missing.help_text(), "fix the `extends` path; it is relative to the file that declares it");

    let cycle = FirkinError::ConfigExtendsCycle {
        chain: vec![Utf8PathBuf::from("/a.toml"), Utf8PathBuf::from("/b.toml"), Utf8PathBuf::from("/a.toml")],
    };
    assert_eq!(cycle.to_string(), "`extends` cycle: /a.toml -> /b.toml -> /a.toml");
    assert_eq!(cycle.help_text(), "remove one `extends` in the cycle so the chain ends");

    let deep = FirkinError::ConfigExtendsDepth { path: Utf8PathBuf::from("/p/firkin.toml"), limit: 64 };
    assert_eq!(deep.to_string(), "firkin.toml `extends` chain from /p/firkin.toml holds more than 64 files");
    assert_eq!(deep.help_text(), "shorten the `extends` chain; real chains are a handful of files deep");

    let codes: Vec<(&str, u8)> = [missing, cycle, deep].iter().map(|err| (err.code(), err.exit_code())).collect();
    assert_eq!(
        codes,
        vec![
            ("firkin::config::extends_missing", 2),
            ("firkin::config::extends_cycle", 2),
            ("firkin::config::extends_depth", 2)
        ]
    );
}
