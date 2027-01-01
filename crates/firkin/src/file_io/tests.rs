use super::*;
use crate::error::FirkinError;
use tempfile::TempDir;

#[test]
fn write_if_changed_skips_when_lf_normalized_matches() {
    let dir = TempDir::new().unwrap();
    let dir_path = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let target = dir_path.join("src/index.ts");

    assert!(write_if_changed(&target, "export { A } from \"./a\";\n").unwrap());
    assert!(!write_if_changed(&target, "export { A } from \"./a\";\n").unwrap());

    // Write CRLF directly, then verify LF input does not trigger rewrite.
    std::fs::write(&target, "export { A } from \"./a\";\r\n").unwrap();
    assert!(!write_if_changed(&target, "export { A } from \"./a\";\n").unwrap());

    // Real content difference triggers rewrite.
    assert!(write_if_changed(&target, "export { B } from \"./b\";\n").unwrap());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "export { B } from \"./b\";\n");
}

#[test]
fn read_snapshot_captures_hash_and_stamp() {
    let dir = TempDir::new().unwrap();
    let dir_path = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let file = dir_path.join("a.ts");
    atomic_write(&file, b"export const x = 1;\n").unwrap();

    let snap = read_snapshot(&file).unwrap();
    assert_eq!(snap.content, "export const x = 1;\n");
    assert_eq!(snap.stamp.len, 20);
    assert_eq!(snap.hash, ContentHash::of(b"export const x = 1;\n"));
    assert_eq!(snap.hash.as_bytes().len(), 32);
    assert_eq!(read_stamp(&file).unwrap().len, 20);
}

#[test]
fn file_io_error_display_and_failure_paths() {
    let ops = [
        (FileIoOp::Read, "read"),
        (FileIoOp::Metadata, "stat"),
        (FileIoOp::CreateDir, "create directory"),
        (FileIoOp::CreateTemp, "create temp file near"),
        (FileIoOp::Write, "write"),
        (FileIoOp::Persist, "replace"),
        (FileIoOp::Canonicalize, "canonicalize"),
    ];
    for (op, label) in ops {
        assert_eq!(op.to_string(), label);
    }

    let dir = TempDir::new().unwrap();
    let dir_path = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let missing = dir_path.join("missing.ts");

    let stamp_err = read_stamp(&missing).unwrap_err();
    assert_eq!(stamp_err.op, FileIoOp::Metadata);
    assert_eq!(stamp_err.path, missing);

    let canon_err = canonicalize_utf8(&missing).unwrap_err();
    match canon_err {
        FirkinError::Io(io_err) => {
            assert_eq!(io_err.op, FileIoOp::Canonicalize);
            assert_eq!(io_err.path, missing);
        }
        other => panic!("expected FirkinError::Io(Canonicalize), got {other:?}"),
    }

    // Reading a directory as a file returns a structured Read error rather than NotFound.
    let dir_write_err = write_if_changed(&dir_path, "content").unwrap_err();
    assert_eq!(dir_write_err.op, FileIoOp::Read);
    assert_eq!(dir_write_err.path, dir_path);

    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let bad = std::path::PathBuf::from(OsString::from_vec(vec![0xff, 0xfe]));
        let err = into_utf8_path(bad).unwrap_err();
        match err {
            FirkinError::NonUtf8Path { display } => {
                assert_eq!(display, "\u{fffd}\u{fffd}");
            }
            other => panic!("expected FirkinError::NonUtf8Path, got {other:?}"),
        }
    }
}

#[cfg(unix)]
#[test]
fn atomic_write_into_read_only_parent_preserves_original_and_leaves_no_temp_files() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let dir_path = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let barrel = dir_path.join("index.ts");
    let original = "export { Original } from \"./orig\";\n";
    atomic_write(&barrel, original.as_bytes()).unwrap();

    // Lock the parent directory read-only so creating a temp file fails.
    std::fs::set_permissions(&dir_path, std::fs::Permissions::from_mode(0o555)).unwrap();
    let write_res = atomic_write(&barrel, b"export { Replaced } from \"./new\";\n");
    // Always restore writable permissions before assertions so TempDir cleanup succeeds.
    std::fs::set_permissions(&dir_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    // When running as root, chmod 0o555 may still allow writes; assert strictly for non-root.
    if let Err(err) = write_res {
        assert_eq!(err.op, FileIoOp::CreateTemp);
        assert_eq!(err.path, dir_path);
        assert_eq!(std::fs::read_to_string(&barrel).unwrap(), original);
    }

    let entries: Vec<String> = std::fs::read_dir(&dir_path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["index.ts".to_owned()]);
}

#[cfg(unix)]
#[test]
fn canonicalize_best_effort_resolves_parent_traversal_out_of_symlinked_dir() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new().unwrap();
    let root = canonicalize_utf8(&Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap()).unwrap();

    let real_parent = root.join("real/nested");
    let real_target = real_parent.join("target");
    std::fs::create_dir_all(&real_target).unwrap();
    let real_sibling = real_parent.join("sibling.ts");
    std::fs::write(&real_sibling, "export const s = 1;\n").unwrap();

    let link_dir = root.join("alias/link");
    std::fs::create_dir_all(link_dir.parent().unwrap()).unwrap();
    symlink(&real_target, &link_dir).unwrap();

    // Existing file reached via `..` from symlinked directory resolves to real target's parent.
    assert_eq!(canonicalize_best_effort(&link_dir.join("../sibling.ts")), real_sibling);

    // Non-existent file reached via `..` from symlinked directory still resolves through real parent.
    assert_eq!(canonicalize_best_effort(&link_dir.join("../future/new.ts")), real_parent.join("future/new.ts"));
}

#[test]
fn shared_path_and_filename_helpers_classify_correctly() {
    assert_eq!(normalize_lexical(Utf8Path::new("/a/b/../c/./d.ts")), "/a/c/d.ts");
    assert_eq!(normalize_lexical(Utf8Path::new("/../../a")), "/a");
    assert_eq!(normalize_lexical(Utf8Path::new("../a/../b")), "../b");

    assert!(is_ts_source_file(Utf8Path::new("a.ts")));
    assert!(is_ts_source_file(Utf8Path::new("a.tsx")));
    assert!(is_ts_source_file(Utf8Path::new("a.mts")));
    assert!(is_ts_source_file(Utf8Path::new("a.cts")));
    assert!(!is_ts_source_file(Utf8Path::new("a.js")));
    assert!(!is_ts_source_file(Utf8Path::new("a.css")));
    assert!(!is_ts_source_file(Utf8Path::new("README")));

    assert!(is_tsconfig_filename("tsconfig.json"));
    assert!(is_tsconfig_filename("tsconfig.build.json"));
    assert!(!is_tsconfig_filename("tsconfig.json.bak"));
    assert!(!is_tsconfig_filename("jsconfig.json"));

    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    assert!(!is_ts_project_dir(&root));
    std::fs::write(root.join("package.json"), "{}").unwrap();
    assert!(!is_ts_project_dir(&root));
    std::fs::write(root.join("tsconfig.json"), "{}").unwrap();
    assert!(is_ts_project_dir(&root));
}

#[test]
fn rel_display_renders_dot_for_the_base_itself() {
    let base = Utf8Path::new("/repo/packages/ui");
    assert_eq!(rel_display(base, base), ".");
    assert_eq!(rel_display(Utf8Path::new("/repo/packages/ui/src/index.ts"), base), "src/index.ts");
    assert_eq!(rel_display(Utf8Path::new("/elsewhere/a.ts"), base), "/elsewhere/a.ts");
}
