use std::fs;

use camino::{Utf8Path, Utf8PathBuf};
use tempfile::TempDir;

use super::*;
use crate::types::{DEFAULT_EXCLUDE, ValueSource};

fn tempdir_utf8() -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    (dir, root)
}

fn touch(path: &Utf8Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, "export const x = 1;\n").unwrap();
}

fn make_entry(name: &str, output_path: Utf8PathBuf, depth: DepthMode) -> ResolvedEntry {
    let source_dir = output_path.parent().unwrap().to_owned();
    ResolvedEntry {
        name: name.to_owned(),
        output_path,
        source_dir,
        depth,
        exclude_dirs: Vec::new(),
        peer_excluded_subtrees: Vec::new(),
        peer_output_paths: Vec::new(),
        skipped: false,
    }
}

fn rel_paths(result: &ScanResult) -> Vec<&str> {
    result.files.iter().map(|(rel, _)| rel.as_str()).collect()
}

#[test]
fn default_floor_excludes_tests_stories_specs_and_declarations() {
    for name in [
        "button.test.ts",
        "button.test.tsx",
        "card.stories.tsx",
        "card.stories.ts",
        "utils.spec.ts",
        "utils.spec.tsx",
        "ambient.d.ts",
        "module.d.mts",
        "legacy.d.cts",
    ] {
        assert!(is_default_floor_excluded(name), "expected {name} to be excluded");
    }

    for name in ["button.ts", "button.tsx", "testing.ts", "stories.tsx", "specs.ts", "d.ts", "mytest.ts"] {
        assert!(!is_default_floor_excluded(name), "expected {name} to be included");
    }
}

#[test]
fn depth_mode_shallow_scans_only_direct_files() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("index.ts"));
    touch(&src.join("alpha.ts"));
    touch(&src.join("beta.tsx"));
    touch(&src.join("styles.css"));
    touch(&src.join("nested/gamma.ts"));
    touch(&src.join("nested/deep/delta.ts"));

    let entry = make_entry("index", src.join("index.ts"), DepthMode::Shallow);
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["alpha.ts", "beta.tsx"]);
    assert_eq!(result.excluded_counts.get(&ExcludeReason::SelfOutput), Some(&1));
    assert_eq!(result.excluded_counts.get(&ExcludeReason::DepthBoundary), Some(&1));
    assert_eq!(result.excluded_counts.len(), 2);
    assert_eq!(result.diagnostics, Vec::<Diagnostic>::new());
}

#[test]
fn depth_mode_recursive_scans_all_subdirectories_in_sorted_order() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("index.ts"));
    touch(&src.join("z.ts"));
    touch(&src.join("a.ts"));
    touch(&src.join("sub/m.tsx"));
    touch(&src.join("sub/deep/b.ts"));
    touch(&src.join("README.md"));

    let entry = make_entry("index", src.join("index.ts"), DepthMode::Recursive);
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["a.ts", "sub/deep/b.ts", "sub/m.tsx", "z.ts"]);
    assert_eq!(
        result.file_decisions.iter().map(|d| d.path.as_str()).collect::<Vec<_>>(),
        vec!["src/a.ts", "src/index.ts", "src/sub/deep/b.ts", "src/sub/m.tsx", "src/z.ts",]
    );
}

#[test]
fn depth_mode_directory_modules_prefers_index_tsx_and_exempts_root() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    // Root has both index.ts and loose files; root is exempt from the boundary check.
    touch(&src.join("index.ts"));
    touch(&src.join("loose.ts"));
    // Subdirectory with both index.tsx and index.ts emits only index.tsx and does not descend.
    touch(&src.join("icons/payments/index.tsx"));
    touch(&src.join("icons/payments/index.ts"));
    touch(&src.join("icons/payments/visa.ts"));
    touch(&src.join("icons/payments/nested/deep.ts"));
    // Subdirectory with only index.ts emits only index.ts and does not descend.
    touch(&src.join("icons/arrows/index.ts"));
    touch(&src.join("icons/arrows/left.ts"));
    // Directory without an index file descends to loose files.
    touch(&src.join("icons/standalone.ts"));

    let entry = make_entry("index", src.join("index.ts"), DepthMode::DirectoryModules);
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(
        rel_paths(&result),
        vec!["icons/arrows/index.ts", "icons/payments/index.tsx", "icons/standalone.ts", "loose.ts",]
    );
}

#[test]
fn directory_modules_applies_pruning_rules_before_boundary_check() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("ok.ts"));
    // Default deny dir with index.tsx must still be pruned.
    touch(&src.join("dist/index.tsx"));
    // Entry exclude_dirs with index.ts must still be pruned.
    touch(&src.join("internal/index.ts"));
    // Nested project with index.ts must still be pruned.
    touch(&src.join("child_pkg/package.json"));
    touch(&src.join("child_pkg/tsconfig.json"));
    touch(&src.join("child_pkg/index.ts"));
    // Peer-excluded subtree with index.ts must still be pruned.
    touch(&src.join("peer/index.ts"));

    let mut entry = make_entry("index", src.join("index.ts"), DepthMode::DirectoryModules);
    entry.exclude_dirs.push("internal".to_owned());
    entry.peer_excluded_subtrees.push(RelativePath::new("peer"));

    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["ok.ts"]);
    assert_eq!(result.excluded_counts.get(&ExcludeReason::DenyDir), Some(&1));
    assert_eq!(result.excluded_counts.get(&ExcludeReason::EntryExcludeDir), Some(&1));
    assert_eq!(result.excluded_counts.get(&ExcludeReason::NestedProject), Some(&1));
    assert_eq!(result.excluded_counts.get(&ExcludeReason::PeerBoundary), Some(&1));
}

#[test]
fn default_floor_files_are_excluded_and_counted() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("button.tsx"));
    touch(&src.join("button.test.tsx"));
    touch(&src.join("button.stories.tsx"));
    touch(&src.join("button.spec.ts"));
    touch(&src.join("types.d.ts"));

    let entry = make_entry("index", src.join("index.ts"), DepthMode::Recursive);
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["button.tsx"]);
    assert_eq!(result.excluded_counts.get(&ExcludeReason::DefaultFloor), Some(&4));
    assert_eq!(result.file_decisions.len(), 5);
}

#[test]
fn deny_dirs_pruned_as_subdirectories_but_exempt_as_scan_root() {
    let (_dir, root) = tempdir_utf8();
    // Target a denied directory name directly as the scan root.
    let dist_root = root.join("dist");
    touch(&dist_root.join("exported.ts"));
    touch(&dist_root.join("node_modules/hidden.ts"));
    touch(&dist_root.join(".moon/hidden.ts"));
    touch(&dist_root.join("coverage/hidden.ts"));

    let entry = make_entry("index", dist_root.join("index.ts"), DepthMode::Recursive);
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["exported.ts"]);
    assert_eq!(result.excluded_counts.get(&ExcludeReason::DenyDir), Some(&3));
}

#[test]
fn peer_boundaries_use_path_components_and_path_rooted_subtrees() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");

    // Prefix collision pair: src/foo vs src/foobar must not exclude each other.
    touch(&src.join("foo/a.ts"));
    touch(&src.join("foobar/b.ts"));
    // Path-rooted subtree: peer at src/hooks must NOT hide src/utils/hooks/legacy.ts.
    touch(&src.join("hooks/useAuth.ts"));
    touch(&src.join("utils/hooks/legacy.ts"));
    // Multi-segment nested peer: src/icons/brands must not hide src/icons/other.ts.
    touch(&src.join("icons/brands/logo.ts"));
    touch(&src.join("icons/other.ts"));
    // Sibling entry sharing src/ must exclude server.ts from index and vice versa.
    touch(&src.join("index.ts"));
    touch(&src.join("server.ts"));
    // Skipped nested entry still projects its peer boundary.
    touch(&src.join("generated/schema.ts"));

    let mut generated = make_entry("generated", src.join("generated/index.ts"), DepthMode::Recursive);
    generated.skipped = true;

    let mut entries = vec![
        make_entry("index", src.join("index.ts"), DepthMode::Recursive),
        make_entry("server", src.join("server.ts"), DepthMode::Recursive),
        make_entry("foo", src.join("foo/index.ts"), DepthMode::Recursive),
        make_entry("foobar", src.join("foobar/index.ts"), DepthMode::Recursive),
        make_entry("hooks", src.join("hooks/index.ts"), DepthMode::Recursive),
        make_entry("icons/brands", src.join("icons/brands/index.ts"), DepthMode::Recursive),
        generated,
    ];

    compute_peer_boundaries(&mut entries);

    // Verify foo and foobar do not affect each other.
    assert_eq!(entries[2].peer_excluded_subtrees, Vec::<RelativePath>::new());
    assert_eq!(entries[2].peer_output_paths, Vec::<Utf8PathBuf>::new());
    assert_eq!(entries[3].peer_excluded_subtrees, Vec::<RelativePath>::new());
    assert_eq!(entries[3].peer_output_paths, Vec::<Utf8PathBuf>::new());

    // Verify index entry boundaries are sorted, deduped, and path-rooted.
    assert_eq!(
        entries[0].peer_excluded_subtrees,
        vec![
            RelativePath::new("foo"),
            RelativePath::new("foobar"),
            RelativePath::new("generated"),
            RelativePath::new("hooks"),
            RelativePath::new("icons/brands"),
        ]
    );
    assert_eq!(entries[0].peer_output_paths, vec![src.join("server.ts")]);

    let index_scan = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entries[0],
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&index_scan), vec!["icons/other.ts", "utils/hooks/legacy.ts"]);
    // 5 excluded peer subtrees + 1 sibling peer output file (server.ts).
    assert_eq!(index_scan.excluded_counts.get(&ExcludeReason::PeerBoundary), Some(&6));
    assert_eq!(index_scan.excluded_counts.get(&ExcludeReason::SelfOutput), Some(&1));

    let foo_scan = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entries[2],
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();
    assert_eq!(rel_paths(&foo_scan), vec!["a.ts"]);

    let foobar_scan = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entries[3],
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();
    assert_eq!(rel_paths(&foobar_scan), vec!["b.ts"]);
}

#[test]
fn invalid_exclude_glob_warns_without_aborting_and_valid_globs_apply() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("keep.ts"));
    touch(&src.join("drop.generated.ts"));
    touch(&src.join("legacy/old.ts"));

    let entry = make_entry("index", src.join("index.ts"), DepthMode::Recursive);
    let patterns = vec!["[unclosed".to_owned(), "*.generated.ts".to_owned(), "src/legacy/**".to_owned()];

    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &patterns,
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["keep.ts"]);
    assert_eq!(result.excluded_counts.get(&ExcludeReason::UserExclude), Some(&2));
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(result.diagnostics[0].code, "scan.invalid-pattern");
    assert_eq!(result.diagnostics[0].fields.get("pattern").map(String::as_str), Some("[unclosed"));
    assert!(result.diagnostics[0].fields.contains_key("error"));
    let drop_decision =
        result.file_decisions.iter().find(|d| d.path == Utf8Path::new("src/drop.generated.ts")).unwrap();
    assert_eq!(drop_decision.excluded_by, Some(ExcludeReason::UserExclude));
    assert_eq!(drop_decision.detail.as_deref(), Some("*.generated.ts"));
}

#[test]
fn scan_request_debug_formats_with_and_without_tsconfig_filter() {
    let (_dir, root) = tempdir_utf8();
    let entry = make_entry("index", root.join("src/index.ts"), DepthMode::Recursive);
    let without = ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    };
    let predicate = |_path: &Utf8Path| true;
    let with = ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: Some(&predicate),
        exclude_reason: ExcludeReason::UserExclude,
    };

    assert!(format!("{without:?}").contains("tsconfig_filter: None"));
    assert!(format!("{with:?}").contains("tsconfig_filter: Some(\"<fn>\")"));
}

#[test]
fn entry_exclude_dirs_matches_component_name_at_any_depth() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("public.ts"));
    touch(&src.join("private.ts"));
    touch(&src.join("private/secret.ts"));
    touch(&src.join("features/auth/private/deep.ts"));

    let mut entry = make_entry("index", src.join("index.ts"), DepthMode::Recursive);
    entry.exclude_dirs.push("private".to_owned());

    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["private.ts", "public.ts"]);
    assert_eq!(result.excluded_counts.get(&ExcludeReason::EntryExcludeDir), Some(&2));
}

#[test]
fn nested_project_boundary_prunes_and_emits_info_diagnostic() {
    let (_dir, root) = tempdir_utf8();
    // Root itself is a project; scanning root directly must not prune root.
    touch(&root.join("package.json"));
    touch(&root.join("tsconfig.json"));
    touch(&root.join("root_file.ts"));

    // Nested directory with BOTH package.json and tsconfig.json is pruned.
    let nested = root.join("packages/child");
    touch(&nested.join("package.json"));
    touch(&nested.join("tsconfig.json"));
    touch(&nested.join("src/hidden.ts"));

    // Directory with only package.json is NOT a nested project.
    touch(&root.join("only_pkg/package.json"));
    touch(&root.join("only_pkg/visible.ts"));

    // Directory with only tsconfig.json is NOT a nested project.
    touch(&root.join("only_ts/tsconfig.json"));
    touch(&root.join("only_ts/visible.ts"));

    let entry = make_entry("index", root.join("index.ts"), DepthMode::Recursive);
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["only_pkg/visible.ts", "only_ts/visible.ts", "root_file.ts"]);
    assert_eq!(result.excluded_counts.get(&ExcludeReason::NestedProject), Some(&1));
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].level, DiagnosticLevel::Info);
    assert_eq!(result.diagnostics[0].code, "scan.nested-project");
    assert_eq!(result.diagnostics[0].file, Some(nested));
}

#[test]
fn tsconfig_filter_excludes_rejected_files_and_records_decisions() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("included.ts"));
    touch(&src.join("excluded.ts"));

    let entry = make_entry("index", src.join("index.ts"), DepthMode::Recursive);
    let predicate = |path: &Utf8Path| path.file_name() != Some("excluded.ts");

    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: Some(&predicate),
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["included.ts"]);
    assert_eq!(result.excluded_counts.get(&ExcludeReason::Tsconfig), Some(&1));
    assert_eq!(
        result.file_decisions,
        vec![
            FileDecision {
                path: Utf8PathBuf::from("src/excluded.ts"),
                entry: None,
                excluded_by: Some(ExcludeReason::Tsconfig),
                detail: None,
            },
            FileDecision {
                path: Utf8PathBuf::from("src/included.ts"),
                entry: Some("index".to_owned()),
                excluded_by: None,
                detail: None,
            },
        ]
    );
}

#[test]
fn missing_source_dir_returns_empty_result_with_warning() {
    let (_dir, root) = tempdir_utf8();
    let missing_src = root.join("src");
    let entry = make_entry("index", missing_src.join("index.ts"), DepthMode::Recursive);

    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(result.files, Vec::<(RelativePath, Utf8PathBuf)>::new());
    assert_eq!(result.excluded_counts, BTreeMap::new());
    assert_eq!(result.file_decisions, Vec::<FileDecision>::new());
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(result.diagnostics[0].code, "scan.missing-source-dir");
    assert_eq!(result.diagnostics[0].file, Some(missing_src));
}

#[test]
fn gitignore_files_do_not_hide_source_files() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(root.join(".gitignore"), "ignored.ts\n").unwrap();
    touch(&src.join("ignored.ts"));

    let entry = make_entry("index", src.join("index.ts"), DepthMode::Recursive);
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["ignored.ts"]);
}

#[cfg(unix)]
#[test]
fn non_utf8_paths_emit_warning_and_continue() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("valid.ts"));

    let bad_path = src.as_std_path().join(OsStr::from_bytes(b"bad_\xff.ts"));
    if fs::write(&bad_path, b"export const x = 1;\n").is_err() {
        // Filesystems such as macOS APFS reject non-UTF-8 filenames at creation time.
        return;
    }

    let entry = make_entry("index", src.join("index.ts"), DepthMode::Recursive);
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["valid.ts"]);
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(result.diagnostics[0].code, "scan.non-utf8-path");
}

#[test]
fn peer_boundaries_dedup_and_hidden_files_and_literal_separator_and_diagnostic_sort() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join(".helper.ts"));
    touch(&src.join(".custom/mod.ts"));
    touch(&src.join("top.gen.ts"));
    touch(&src.join("nested/keep.gen.ts"));

    // Two peers sharing src/hooks/ and two sibling outputs in reverse order must sort and dedup.
    let mut entries = vec![
        make_entry("index", src.join("index.ts"), DepthMode::Recursive),
        make_entry("z", src.join("z.ts"), DepthMode::Recursive),
        make_entry("a", src.join("a.ts"), DepthMode::Recursive),
        make_entry("hooks_a", src.join("hooks/a.ts"), DepthMode::Recursive),
        make_entry("hooks_b", src.join("hooks/b.ts"), DepthMode::Recursive),
    ];
    compute_peer_boundaries(&mut entries);
    assert_eq!(entries[0].peer_excluded_subtrees, vec![RelativePath::new("hooks")]);
    assert_eq!(entries[0].peer_output_paths, vec![src.join("a.ts"), src.join("z.ts")]);

    // Single-star glob with `/` must not cross path separators, hidden non-denied paths stay included,
    // and multiple invalid-pattern diagnostics are sorted deterministically.
    let patterns = vec!["[z".to_owned(), "[a".to_owned(), "src/*.gen.ts".to_owned()];
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entries[0],
        user_exclude_globs: &patterns,
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec![".custom/mod.ts", ".helper.ts", "nested/keep.gen.ts"]);
    assert_eq!(result.diagnostics.len(), 2);
    assert_eq!(result.diagnostics[0].fields.get("pattern").map(String::as_str), Some("[a"));
    assert_eq!(result.diagnostics[1].fields.get("pattern").map(String::as_str), Some("[z"));
}

#[test]
fn scans_mts_and_cts_files_and_directory_module_indexes() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("esm.mts"));
    touch(&src.join("cjs.cts"));
    touch(&src.join("types.d.mts"));
    touch(&src.join("legacy.d.cts"));
    touch(&src.join("mod_mts/index.mts"));
    touch(&src.join("mod_mts/internal.mts"));
    touch(&src.join("mod_cts/index.cts"));
    touch(&src.join("mod_cts/internal.cts"));

    let entry = make_entry("index", src.join("index.ts"), DepthMode::DirectoryModules);
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["cjs.cts", "esm.mts", "mod_cts/index.cts", "mod_mts/index.mts"]);
    assert_eq!(result.excluded_counts.get(&ExcludeReason::DefaultFloor), Some(&2));
    assert_eq!(result.excluded_counts.get(&ExcludeReason::DepthBoundary), Some(&2));
}

#[test]
fn user_exclude_globs_with_slash_match_project_rel_only_not_source_rel() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("utils/keep.ts"));
    touch(&src.join("drop/old.ts"));

    let entry = make_entry("index", src.join("index.ts"), DepthMode::Recursive);
    let patterns = vec!["utils/**".to_owned(), "src/drop/**".to_owned()];
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &patterns,
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["utils/keep.ts"]);
    assert_eq!(result.excluded_counts.get(&ExcludeReason::UserExclude), Some(&1));
}

#[test]
fn empty_tsconfig_match_emits_info_diagnostic() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("a.ts"));
    touch(&src.join("b.ts"));

    let entry = make_entry("index", src.join("index.ts"), DepthMode::Recursive);
    let reject_all = |_path: &Utf8Path| false;
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: Some(&reject_all),
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), Vec::<&str>::new());
    assert_eq!(result.excluded_counts.get(&ExcludeReason::Tsconfig), Some(&2));
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].level, DiagnosticLevel::Info);
    assert_eq!(result.diagnostics[0].code, "scan.empty-tsconfig-match");
}

#[cfg(unix)]
#[test]
fn scanner_follows_symlinked_files_and_reports_symlink_cycles() {
    use std::os::unix::fs::symlink;

    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    let shared = root.join("shared");
    touch(&shared.join("real.ts"));
    touch(&src.join("local.ts"));
    symlink(shared.join("real.ts"), src.join("linked.ts")).unwrap();
    fs::create_dir_all(src.join("sub")).unwrap();
    symlink(&src, src.join("sub/loop_back")).unwrap();

    let entry = make_entry("index", src.join("index.ts"), DepthMode::Recursive);
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &[],
        tsconfig_filter: None,
        exclude_reason: ExcludeReason::UserExclude,
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["linked.ts", "local.ts"]);
    assert!(
        result.diagnostics.iter().any(|d| d.level == DiagnosticLevel::Warn && d.code == "scan.walk-error"),
        "expected scan.walk-error for symlink cycle, got: {:?}",
        result.diagnostics
    );
}

#[test]
fn default_exclude_counts_internal_and_underscore_paths_under_their_own_reason() {
    let (_dir, root) = tempdir_utf8();
    let src = root.join("src");
    touch(&src.join("index.ts"));
    touch(&src.join("public.ts"));
    touch(&src.join("internal/secret.ts"));
    touch(&src.join("nested/internal/deep.ts"));
    touch(&src.join("_private.ts"));
    touch(&src.join("_impl/helper.ts"));
    touch(&src.join("not_private.ts"));

    let entry = make_entry("index", src.join("index.ts"), DepthMode::Recursive);
    let globs: Vec<String> = DEFAULT_EXCLUDE.iter().map(|glob| (*glob).to_owned()).collect();
    let result = scan_entry(&ScanRequest {
        project_root: &root,
        entry: &entry,
        user_exclude_globs: &globs,
        tsconfig_filter: None,
        exclude_reason: exclude_reason(&ValueSource::Default),
    })
    .unwrap();

    assert_eq!(rel_paths(&result), vec!["not_private.ts", "public.ts"]);
    assert_eq!(result.excluded_counts.get(&ExcludeReason::ConventionInternal), Some(&4));
    assert_eq!(result.excluded_counts.get(&ExcludeReason::UserExclude), None);
    assert_eq!(ExcludeReason::ConventionInternal.to_string(), "internal/ or _-prefixed path");

    // The same globs written by the user count as a user exclusion.
    assert_eq!(exclude_reason(&ValueSource::ProjectConfig(root.join("firkin.toml"))), ExcludeReason::UserExclude);
    assert_eq!(exclude_reason(&ValueSource::CliFlag), ExcludeReason::UserExclude);
}
