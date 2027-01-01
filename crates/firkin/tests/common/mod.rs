//! Helpers shared by integration test binaries.

use camino::{Utf8Path, Utf8PathBuf};
use tempfile::TempDir;

/// Copies `fixtures/<name>` into a fresh canonical temp directory, so a test can write a barrel without touching the
/// checked-in tree.
pub fn copy_fixture(name: &str) -> (TempDir, Utf8PathBuf) {
    let source = Utf8Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name);
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(std::fs::canonicalize(dir.path()).unwrap()).unwrap();
    copy_tree(&source, &root);
    (dir, root)
}

fn copy_tree(from: &Utf8Path, to: &Utf8Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in from.read_dir_utf8().unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(entry.path(), &target);
        } else {
            let _bytes = std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}
