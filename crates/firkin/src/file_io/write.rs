//! Write path: output containment, LF-normalized idempotent writes, and durable atomic replacement.

use std::fs::{self, File};
use std::io::Write;

use camino::Utf8Path;
use tempfile::NamedTempFile;

use super::{FileIoError, FileIoOp, canonicalize_best_effort, normalize_lf};
use crate::error::FirkinError;

/// Requires the canonical parent directory of `output_path` to lie inside the canonical `project_root`.
///
/// Symlinks are resolved on both sides, so a symlinked `src` that points outside the project is refused even
/// though the lexical path stays inside. Missing trailing directories are resolved through their deepest existing
/// ancestor, so the check runs before anything (including a parent directory) is created.
///
/// # Errors
/// Returns [`FirkinError::EntryPathEscapesRoot`] when the resolved parent is outside the resolved root.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::file_io::ensure_output_contained;
/// let root = Utf8Path::new("/nonexistent/repo/pkg");
/// assert!(ensure_output_contained(root, "index", &root.join("src/index.ts")).is_ok());
/// assert!(ensure_output_contained(root, "index", Utf8Path::new("/nonexistent/other/index.ts")).is_err());
/// ```
pub fn ensure_output_contained(
    project_root: &Utf8Path,
    entry: &str,
    output_path: &Utf8Path,
) -> Result<(), FirkinError> {
    let parent = output_path.parent().filter(|p| !p.as_str().is_empty()).unwrap_or(Utf8Path::new("."));
    let canonical_parent = canonicalize_best_effort(parent);
    let canonical_root = canonicalize_best_effort(project_root);
    if canonical_parent.starts_with(&canonical_root) {
        return Ok(());
    }
    Err(FirkinError::EntryPathEscapesRoot {
        entry: entry.to_owned(),
        path: output_path.to_owned(),
        root: project_root.to_owned(),
    })
}

/// Returns the key two outputs share exactly when they would land on the same file.
///
/// The key is the canonical parent directory joined with the file name, case-folded as a whole. Folding the whole
/// path, not only the file name, keeps the key independent of which directories already exist: a case-insensitive
/// file system folds a missing `src/A` onto an existing `src/a`, and canonicalization cannot see that yet.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::file_io::output_identity;
/// let lower = output_identity(Utf8Path::new("/nonexistent/pkg/src/a/index.ts"));
/// let upper = output_identity(Utf8Path::new("/nonexistent/pkg/src/A/Index.ts"));
/// assert_eq!(lower, upper);
/// ```
#[must_use]
pub fn output_identity(output_path: &Utf8Path) -> String {
    let parent = output_path.parent().filter(|p| !p.as_str().is_empty()).unwrap_or(Utf8Path::new("."));
    let mut canonical = canonicalize_best_effort(parent);
    if let Some(name) = output_path.file_name() {
        canonical.push(name);
    }
    canonical.as_str().to_lowercase()
}

/// Atomically writes `content` to `path` only if the existing LF-normalized content differs.
///
/// Returns `Ok(true)` when the file was written, or `Ok(false)` when existing content already matched.
pub fn write_if_changed(path: &Utf8Path, content: &str) -> Result<bool, FileIoError> {
    match fs::read_to_string(path) {
        Ok(existing) => {
            if normalize_lf(&existing) == normalize_lf(content) {
                return Ok(false);
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(FileIoError::new(FileIoOp::Read, path, err)),
    }

    atomic_write(path, content.as_bytes())?;
    Ok(true)
}

/// Writes `bytes` to `path` via a temporary file in the same directory, flushed to disk, then an atomic rename.
///
/// An overwritten file keeps its permissions. A new file gets mode `0o666` minus the process umask, as `touch`
/// would give it.
pub fn atomic_write(path: &Utf8Path, bytes: &[u8]) -> Result<(), FileIoError> {
    let parent = path.parent().filter(|p| !p.as_str().is_empty()).unwrap_or(Utf8Path::new("."));
    fs::create_dir_all(parent).map_err(|e| FileIoError::new(FileIoOp::CreateDir, parent, e))?;

    let existing_perms = fs::metadata(path).ok().map(|m| m.permissions());

    let mut tmp = new_temp_file(parent)?;
    tmp.write_all(bytes).map_err(|e| FileIoError::new(FileIoOp::Write, path, e))?;
    tmp.flush().map_err(|e| FileIoError::new(FileIoOp::Write, path, e))?;

    if let Some(perms) = existing_perms {
        tmp.as_file().set_permissions(perms).map_err(|e| FileIoError::new(FileIoOp::Write, path, e))?;
    }
    sync_to_disk(tmp.as_file(), path)?;

    tmp.persist(path.as_std_path()).map_err(|e| FileIoError::new(FileIoOp::Persist, path, e.error))?;
    Ok(())
}

fn sync_to_disk(file: &File, path: &Utf8Path) -> Result<(), FileIoError> {
    file.sync_all().map_err(|e| FileIoError::new(FileIoOp::Write, path, e))
}

/// Creates the temp file with a requested mode of `0o666`; the kernel applies the umask at `open`, which is how
/// a new file gets the same mode `touch` would give it without reading the umask.
#[cfg(unix)]
fn new_temp_file(parent: &Utf8Path) -> Result<NamedTempFile, FileIoError> {
    use std::os::unix::fs::PermissionsExt;

    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(NEW_FILE_MODE))
        .tempfile_in(parent)
        .map_err(|e| FileIoError::new(FileIoOp::CreateTemp, parent, e))
}

#[cfg(not(unix))]
fn new_temp_file(parent: &Utf8Path) -> Result<NamedTempFile, FileIoError> {
    NamedTempFile::new_in(parent).map_err(|e| FileIoError::new(FileIoOp::CreateTemp, parent, e))
}

/// Mode requested for a new file before the umask applies.
#[cfg(unix)]
const NEW_FILE_MODE: u32 = 0o666;

#[cfg(test)]
mod tests;
