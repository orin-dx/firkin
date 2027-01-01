use camino::Utf8PathBuf;
use tempfile::TempDir;

use super::*;

fn temp_root() -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let path = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    (dir, path)
}

#[test]
fn ensure_output_contained_accepts_missing_parents_inside_the_root() {
    let (_dir, root) = temp_root();
    assert!(ensure_output_contained(&root, "index", &root.join("src/new/deeper/index.ts")).is_ok());
    assert!(ensure_output_contained(&root, "index", &root.join("index.ts")).is_ok());
}

#[cfg(unix)]
#[test]
fn ensure_output_contained_refuses_a_symlinked_parent_that_resolves_outside() {
    let (_dir, base) = temp_root();
    let root = base.join("p1");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(base.join("outside")).unwrap();
    std::os::unix::fs::symlink(base.join("outside"), root.join("src")).unwrap();

    let outside = canonicalize_best_effort(&base.join("outside"));
    for (output, expected_resolved) in [
        (root.join("src/index.ts"), outside.join("index.ts")),
        (root.join("src/missing/index.ts"), outside.join("missing/index.ts")),
    ] {
        let err = ensure_output_contained(&root, "index", &output).unwrap_err();
        match err {
            FirkinError::EntryPathEscapesRoot { entry, path, resolved, root: reported_root } => {
                assert_eq!(entry, "index");
                assert_eq!(path, output);
                assert_eq!(resolved, Some(expected_resolved));
                assert_eq!(reported_root, root);
            }
            other => panic!("expected EntryPathEscapesRoot, got {other:?}"),
        }
    }
    assert_eq!(fs::read_dir(base.join("outside")).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn ensure_output_contained_accepts_a_symlinked_parent_that_stays_inside() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.join("real")).unwrap();
    std::os::unix::fs::symlink(root.join("real"), root.join("src")).unwrap();
    assert!(ensure_output_contained(&root, "index", &root.join("src/index.ts")).is_ok());
}

#[test]
fn ensure_output_contained_refuses_a_sibling_whose_name_extends_the_root() {
    let (_dir, base) = temp_root();
    let root = base.join("pkg");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(base.join("pkg-other")).unwrap();
    let err = ensure_output_contained(&root, "index", &base.join("pkg-other/index.ts")).unwrap_err();
    assert_eq!(err.code(), "firkin::config::entry_escape");
}

#[test]
fn output_identity_folds_case_and_resolves_existing_parents() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.join("src/a")).unwrap();
    let canonical_root = canonicalize_best_effort(&root);

    assert_eq!(
        output_identity(&root.join("src/a/index.ts")),
        canonical_root.join("src/a/index.ts").as_str().to_lowercase()
    );
    assert_eq!(output_identity(&root.join("src/A/Index.ts")), output_identity(&root.join("src/a/index.ts")));
    assert_eq!(output_identity(&root.join("src/./a/../a/index.ts")), output_identity(&root.join("src/a/index.ts")));
    assert_ne!(output_identity(&root.join("src/a/index.ts")), output_identity(&root.join("src/b/index.ts")));
}

#[test]
fn atomic_write_leaves_no_temp_file_and_writes_exact_bytes() {
    let (_dir, root) = temp_root();
    let target = root.join("src/index.ts");
    atomic_write(&target, b"export { A } from \"./a\";\n").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"export { A } from \"./a\";\n");
    let names: Vec<String> = fs::read_dir(root.join("src"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["index.ts".to_owned()]);
}

#[cfg(unix)]
#[test]
fn atomic_write_gives_new_files_the_umask_mode_and_keeps_existing_modes() {
    use std::os::unix::fs::PermissionsExt;

    let (_dir, root) = temp_root();

    // What the process umask makes of 0o666, measured the way `touch` would create a file.
    let probe = root.join("probe");
    fs::OpenOptions::new().write(true).create_new(true).open(&probe).unwrap();
    let expected_new_mode = fs::metadata(&probe).unwrap().permissions().mode() & 0o777;

    let fresh = root.join("fresh.ts");
    atomic_write(&fresh, b"x").unwrap();
    assert_eq!(fs::metadata(&fresh).unwrap().permissions().mode() & 0o777, expected_new_mode);

    let existing = root.join("existing.ts");
    fs::write(&existing, b"old").unwrap();
    fs::set_permissions(&existing, fs::Permissions::from_mode(0o640)).unwrap();
    atomic_write(&existing, b"new").unwrap();
    assert_eq!(fs::metadata(&existing).unwrap().permissions().mode() & 0o777, 0o640);
    assert_eq!(fs::read(&existing).unwrap(), b"new");
}

#[cfg(unix)]
#[test]
fn ensure_output_contained_refuses_a_dangling_symlinked_parent_that_points_outside() {
    let (_dir, base) = temp_root();
    let root = base.join("p1");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(base.join("outside")).unwrap();
    std::os::unix::fs::symlink(base.join("outside/missing"), root.join("src")).unwrap();

    let outside = canonicalize_best_effort(&base.join("outside"));
    for (output, expected_resolved) in [
        (root.join("src/index.ts"), outside.join("missing/index.ts")),
        (root.join("src/deep/index.ts"), outside.join("missing/deep/index.ts")),
    ] {
        let err = ensure_output_contained(&root, "index", &output).unwrap_err();
        match err {
            FirkinError::EntryPathEscapesRoot { entry, path, resolved, root: reported_root } => {
                assert_eq!(entry, "index");
                assert_eq!(path, output);
                assert_eq!(resolved, Some(expected_resolved));
                assert_eq!(reported_root, root);
            }
            other => panic!("expected EntryPathEscapesRoot, got {other:?}"),
        }
    }
    assert_eq!(fs::read_dir(base.join("outside")).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn dangling_relative_symlinks_are_followed_through_chains_and_stay_contained_inside_the_root() {
    let (_dir, root) = temp_root();
    // src -> link2 -> real/missing, all inside the root: contained, and keyed by the final target.
    fs::create_dir_all(root.join("real")).unwrap();
    std::os::unix::fs::symlink("real/missing", root.join("link2")).unwrap();
    std::os::unix::fs::symlink("link2", root.join("src")).unwrap();

    assert!(ensure_output_contained(&root, "index", &root.join("src/index.ts")).is_ok());
    assert_eq!(output_identity(&root.join("src/index.ts")), output_identity(&root.join("real/missing/index.ts")));
}

#[cfg(unix)]
#[test]
fn a_symlink_cycle_stops_after_the_link_limit() {
    let (_dir, root) = temp_root();
    std::os::unix::fs::symlink("b", root.join("a")).unwrap();
    std::os::unix::fs::symlink("a", root.join("b")).unwrap();
    assert!(ensure_output_contained(&root, "index", &root.join("a/index.ts")).is_ok());
}

#[test]
fn live_symlinks_resolve_physically_not_lexically() {
    let (_dir, root) = temp_root();
    let root = canonicalize_best_effort(&root);
    std::fs::create_dir_all(root.join("real/deep/sub")).unwrap();
    std::fs::create_dir_all(root.join("real/deep/x")).unwrap();
    std::os::unix::fs::symlink(root.join("real/deep/sub"), root.join("link_sub")).unwrap();
    // `link_sub/..` is `real/deep` on disk but `root` when read lexically.
    std::os::unix::fs::symlink("link_sub/../x", root.join("out")).unwrap();

    assert_eq!(resolve_directory(&root.join("out")), root.join("real/deep/x"));
}
