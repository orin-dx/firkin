//! Write path: output containment, LF-normalized idempotent writes, and durable atomic replacement.

use std::fs::{self, File};
use std::io::Write;

use camino::{Utf8Path, Utf8PathBuf};
use tempfile::NamedTempFile;

use super::{FileIoError, FileIoOp, canonicalize_best_effort, normalize_lexical};
use crate::error::FirkinError;

/// Requires the canonical parent directory of `output_path` to lie inside the canonical `project_root`.
///
/// Symlinks are resolved on both sides, so a symlinked `src` that points outside the project is refused even
/// though the lexical path stays inside. Missing trailing directories are resolved through their deepest existing
/// ancestor, so the check runs before anything (including a parent directory) is created. A dangling symlink on
/// the way is followed to its target, so `src -> /outside/missing` is refused too.
///
/// # Errors
/// Returns [`FirkinError::EntryPathEscapesRoot`] when the resolved parent is outside the resolved root.
pub(crate) fn ensure_output_contained(
    project_root: &Utf8Path,
    entry: &str,
    output_path: &Utf8Path,
) -> Result<(), FirkinError> {
    let parent = output_path.parent().filter(|p| !p.as_str().is_empty()).unwrap_or(Utf8Path::new("."));
    let canonical_parent = resolve_directory(parent);
    let canonical_root = canonicalize_best_effort(project_root);
    if canonical_parent.starts_with(&canonical_root) {
        return Ok(());
    }
    let mut resolved = canonical_parent;
    if let Some(name) = output_path.file_name() {
        resolved.push(name);
    }
    Err(FirkinError::EntryPathEscapesRoot {
        entry: entry.to_owned(),
        path: output_path.to_owned(),
        resolved: Some(resolved),
        root: project_root.to_owned(),
    })
}

/// Returns the key two outputs share exactly when they would land on the same file.
///
/// The key is the canonical parent directory joined with the file name, case-folded as a whole. Folding the whole
/// path, not only the file name, keeps the key independent of which directories already exist: a case-insensitive
/// file system folds a missing `src/A` onto an existing `src/a`, and canonicalization cannot see that yet.
#[must_use]
pub(crate) fn output_identity(output_path: &Utf8Path) -> String {
    let parent = output_path.parent().filter(|p| !p.as_str().is_empty()).unwrap_or(Utf8Path::new("."));
    let mut canonical = resolve_directory(parent);
    if let Some(name) = output_path.file_name() {
        canonical.push(name);
    }
    canonical.as_str().to_lowercase()
}

/// Most symlinks one path may pass through before resolution gives up, matching the usual kernel `ELOOP` limit.
const MAX_DANGLING_LINKS: usize = 40;

/// Resolves `dir` to where a write into it would land, following dangling symlinks as well as live ones.
///
/// `canonicalize_best_effort` stops at the deepest ancestor that exists and appends the rest verbatim, so a dangling
/// `src -> /outside/missing` would come back as `<root>/src`. Here the deepest ancestor that exists as a link is
/// read with `read_link` and the walk restarts from its target.
fn resolve_directory(dir: &Utf8Path) -> Utf8PathBuf {
    let mut current = dir.to_owned();
    for _ in 0..MAX_DANGLING_LINKS {
        match follow_dangling_ancestor(&current) {
            Some(next) => current = next,
            None => break,
        }
    }
    canonicalize_best_effort(&current)
}

/// Returns `path` rewritten through its deepest dangling-symlink ancestor, or `None` when it has none.
fn follow_dangling_ancestor(path: &Utf8Path) -> Option<Utf8PathBuf> {
    for ancestor in path.ancestors() {
        let Ok(meta) = fs::symlink_metadata(ancestor) else {
            continue;
        };
        if !meta.file_type().is_symlink() || fs::metadata(ancestor).is_ok() {
            return None;
        }
        let target = Utf8PathBuf::from_path_buf(fs::read_link(ancestor).ok()?).ok()?;
        let base = ancestor.parent().unwrap_or(Utf8Path::new(""));
        let mut rewritten = normalize_lexical(&base.join(target));
        if let Ok(rest) = path.strip_prefix(ancestor)
            && !rest.as_str().is_empty()
        {
            rewritten.push(rest);
        }
        return Some(rewritten);
    }
    None
}

/// Atomically writes `content` to `path` only if the existing LF-normalized content differs.
///
/// Returns `Ok(true)` when the file was written, or `Ok(false)` when existing content already matched.
#[cfg(any(test, feature = "internals"))]
pub fn write_if_changed(path: &Utf8Path, content: &str) -> Result<bool, FileIoError> {
    match fs::read_to_string(path) {
        Ok(existing) => {
            if super::normalize_lf(&existing) == super::normalize_lf(content) {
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
