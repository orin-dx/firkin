use super::*;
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
    assert!(read_stamp(&dir_path.join("missing.ts")).is_err());
    assert!(canonicalize_utf8(&dir_path.join("missing.ts")).is_err());
    // Reading a directory as a file returns an error rather than NotFound.
    assert!(write_if_changed(&dir_path, "content").is_err());

    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let bad = std::path::PathBuf::from(OsString::from_vec(vec![0xff, 0xfe]));
        assert!(into_utf8_path(bad).is_err());
    }
}
