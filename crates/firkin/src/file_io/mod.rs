//! Atomic file I/O, LF-normalized idempotent writes, and race-free content reading.

use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::time::SystemTime;

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use tempfile::NamedTempFile;
use thiserror::Error;

/// File I/O operation that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileIoOp {
    /// Opening or reading a file.
    Read,
    /// Reading filesystem metadata.
    Metadata,
    /// Creating parent directories.
    CreateDir,
    /// Creating a temporary file for atomic replacement.
    CreateTemp,
    /// Writing bytes to a file.
    Write,
    /// Atomically persisting a temporary file into place.
    Persist,
    /// Canonicalizing a path.
    Canonicalize,
}

impl fmt::Display for FileIoOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read => f.write_str("read"),
            Self::Metadata => f.write_str("stat"),
            Self::CreateDir => f.write_str("create directory"),
            Self::CreateTemp => f.write_str("create temp file near"),
            Self::Write => f.write_str("write"),
            Self::Persist => f.write_str("replace"),
            Self::Canonicalize => f.write_str("canonicalize"),
        }
    }
}

/// Structured filesystem error carrying the operation, target path, and underlying `io::Error`.
#[derive(Debug, Error)]
#[error("failed to {op} {path}: {source}")]
pub struct FileIoError {
    /// Operation that failed.
    pub op: FileIoOp,
    /// Path involved in the operation.
    pub path: Utf8PathBuf,
    /// Underlying OS error.
    #[source]
    pub source: std::io::Error,
}

impl FileIoError {
    /// Constructs a [`FileIoError`] for a read failure.
    ///
    /// # Examples
    /// ```
    /// # use firkin::file_io::FileIoError;
    /// let err = FileIoError::read("/a/b.ts", std::io::Error::other("boom"));
    /// assert_eq!(err.path, "/a/b.ts");
    /// ```
    pub fn read(path: impl Into<Utf8PathBuf>, source: std::io::Error) -> Self {
        Self::new(FileIoOp::Read, path, source)
    }

    /// Constructs a [`FileIoError`] for any operation.
    pub fn new(op: FileIoOp, path: impl Into<Utf8PathBuf>, source: std::io::Error) -> Self {
        Self { op, path: path.into(), source }
    }
}

/// Fixed 32-byte BLAKE3 digest of a file's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ContentHash([u8; 32]);

impl ContentHash {
    /// Computes the BLAKE3 digest of `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    /// Returns the raw 32-byte hash.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// Cheap stat stamp used as the cache fast path before hashing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    /// Last modification time.
    pub mtime: Option<SystemTime>,
    /// File length in bytes.
    pub len: u64,
}

/// File contents paired with the metadata and BLAKE3 digest captured from the same open handle.
#[derive(Debug, Clone)]
pub struct FileSnapshot {
    /// UTF-8 file contents.
    pub content: String,
    /// Stat stamp captured from the open file descriptor.
    pub stamp: FileStamp,
    /// BLAKE3 digest of the exact bytes read.
    pub hash: ContentHash,
}

/// Reads a UTF-8 file, its metadata stamp, and its BLAKE3 content hash from a single open handle.
pub fn read_snapshot(path: &Utf8Path) -> Result<FileSnapshot, FileIoError> {
    let mut file = File::open(path).map_err(|e| FileIoError::new(FileIoOp::Read, path, e))?;
    let meta = file.metadata().map_err(|e| FileIoError::new(FileIoOp::Metadata, path, e))?;
    let stamp = FileStamp { mtime: meta.modified().ok(), len: meta.len() };
    let mut content = String::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.read_to_string(&mut content).map_err(|e| FileIoError::new(FileIoOp::Read, path, e))?;
    let hash = ContentHash::of(content.as_bytes());
    Ok(FileSnapshot { content, stamp, hash })
}

/// Reads the current filesystem stamp (`mtime`, `len`) for `path`.
pub fn read_stamp(path: &Utf8Path) -> Result<FileStamp, FileIoError> {
    let meta = fs::metadata(path).map_err(|e| FileIoError::new(FileIoOp::Metadata, path, e))?;
    Ok(FileStamp { mtime: meta.modified().ok(), len: meta.len() })
}

/// Normalizes CRLF line endings to LF for idempotent comparison.
pub fn normalize_lf(input: &str) -> std::borrow::Cow<'_, str> {
    if input.contains('\r') {
        std::borrow::Cow::Owned(input.replace("\r\n", "\n"))
    } else {
        std::borrow::Cow::Borrowed(input)
    }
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

/// Writes `bytes` to `path` via a temporary file in the same directory and an atomic rename.
///
/// Preserves existing file permissions on Unix when overwriting, or defaults to `0o644` for new files.
pub fn atomic_write(path: &Utf8Path, bytes: &[u8]) -> Result<(), FileIoError> {
    let parent = path.parent().filter(|p| !p.as_str().is_empty()).unwrap_or(Utf8Path::new("."));
    fs::create_dir_all(parent).map_err(|e| FileIoError::new(FileIoOp::CreateDir, parent, e))?;

    let existing_perms = fs::metadata(path).ok().map(|m| m.permissions());

    let mut tmp = NamedTempFile::new_in(parent).map_err(|e| FileIoError::new(FileIoOp::CreateTemp, parent, e))?;
    tmp.write_all(bytes).map_err(|e| FileIoError::new(FileIoOp::Write, path, e))?;
    tmp.flush().map_err(|e| FileIoError::new(FileIoOp::Write, path, e))?;

    apply_permissions(tmp.as_file(), existing_perms, path)?;

    tmp.persist(path.as_std_path()).map_err(|e| FileIoError::new(FileIoOp::Persist, path, e.error))?;
    Ok(())
}

#[cfg(unix)]
fn apply_permissions(file: &File, existing: Option<fs::Permissions>, path: &Utf8Path) -> Result<(), FileIoError> {
    use std::os::unix::fs::PermissionsExt;

    let perms = existing.unwrap_or_else(|| fs::Permissions::from_mode(0o644));
    file.set_permissions(perms).map_err(|e| FileIoError::new(FileIoOp::Write, path, e))
}

#[cfg(not(unix))]
fn apply_permissions(file: &File, existing: Option<fs::Permissions>, path: &Utf8Path) -> Result<(), FileIoError> {
    if let Some(perms) = existing {
        file.set_permissions(perms).map_err(|e| FileIoError::new(FileIoOp::Write, path, e))?;
    }
    Ok(())
}

/// Converts a standard path to [`Utf8PathBuf`], returning a structured error on non-UTF-8 paths.
pub fn into_utf8_path(path: std::path::PathBuf) -> Result<Utf8PathBuf, crate::error::FirkinError> {
    Utf8PathBuf::from_path_buf(path)
        .map_err(|p| crate::error::FirkinError::NonUtf8Path { display: p.to_string_lossy().into_owned() })
}

/// Canonicalizes `path` as a UTF-8 path.
pub fn canonicalize_utf8(path: &Utf8Path) -> Result<Utf8PathBuf, crate::error::FirkinError> {
    let canon = fs::canonicalize(path).map_err(|e| FileIoError::new(FileIoOp::Canonicalize, path, e))?;
    into_utf8_path(canon)
}

/// Lexically normalizes `.` and `..` path components without querying the filesystem.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::file_io::normalize_lexical;
/// assert_eq!(normalize_lexical(Utf8Path::new("/a/b/../c/./d.ts")), "/a/c/d.ts");
/// assert_eq!(normalize_lexical(Utf8Path::new("../a/../b")), "../b");
/// ```
#[must_use]
pub fn normalize_lexical(path: &Utf8Path) -> Utf8PathBuf {
    let mut parts: Vec<Utf8Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Utf8Component::CurDir => {}
            Utf8Component::ParentDir => match parts.last() {
                Some(Utf8Component::Normal(_)) => {
                    parts.pop();
                }
                Some(Utf8Component::RootDir | Utf8Component::Prefix(_)) => {}
                Some(Utf8Component::ParentDir | Utf8Component::CurDir) | None => {
                    parts.push(component);
                }
            },
            Utf8Component::Prefix(_) | Utf8Component::RootDir | Utf8Component::Normal(_) => {
                parts.push(component);
            }
        }
    }
    let mut out = Utf8PathBuf::new();
    for part in parts {
        out.push(part.as_str());
    }
    out
}

/// Returns `true` when `path` has a supported TypeScript source extension (`.ts`, `.tsx`, `.mts`, or `.cts`).
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::file_io::is_ts_source_file;
/// assert!(is_ts_source_file(Utf8Path::new("src/mod.mts")));
/// assert!(is_ts_source_file(Utf8Path::new("src/mod.cts")));
/// assert!(!is_ts_source_file(Utf8Path::new("src/styles.css")));
/// ```
#[must_use]
pub fn is_ts_source_file(path: &Utf8Path) -> bool {
    matches!(path.extension(), Some("ts" | "tsx" | "mts" | "cts"))
}

/// Returns `true` when `name` is `tsconfig.json` or matches `tsconfig.*.json`.
///
/// # Examples
/// ```
/// # use firkin::file_io::is_tsconfig_filename;
/// assert!(is_tsconfig_filename("tsconfig.json"));
/// assert!(is_tsconfig_filename("tsconfig.build.json"));
/// assert!(!is_tsconfig_filename("package.json"));
/// ```
#[must_use]
pub fn is_tsconfig_filename(name: &str) -> bool {
    name == "tsconfig.json" || (name.starts_with("tsconfig.") && Utf8Path::new(name).extension() == Some("json"))
}

/// Returns `true` when `dir` contains both `package.json` and `tsconfig.json`.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::file_io::is_ts_project_dir;
/// assert!(!is_ts_project_dir(Utf8Path::new("/nonexistent/dir")));
/// ```
#[must_use]
pub fn is_ts_project_dir(dir: &Utf8Path) -> bool {
    dir.join("package.json").is_file() && dir.join("tsconfig.json").is_file()
}

/// Canonicalizes `path` when it exists, or canonicalizes its deepest existing ancestor and
/// re-appends the remaining normalized suffix (handling symlinks such as `/var` -> `/private/var`
/// and `..` traversal out of symlinked directories even when trailing segments do not yet exist).
#[must_use]
pub fn canonicalize_best_effort(path: &Utf8Path) -> Utf8PathBuf {
    // Attempt OS canonicalization on the raw path first so `..` out of a symlinked directory
    // resolves against the real target rather than being collapsed lexically.
    if let Ok(canon) = canonicalize_utf8(path) {
        return canon;
    }

    if path.as_str().is_empty() {
        return Utf8PathBuf::new();
    }

    let anchored = if path.is_relative() {
        std::env::current_dir()
            .ok()
            .and_then(|dir| into_utf8_path(dir).ok())
            .map_or_else(|| path.to_owned(), |cwd| cwd.join(path))
    } else {
        path.to_owned()
    };

    if let Some(canon) = canonicalize_ancestors(&anchored) {
        return canon;
    }

    let cleaned = normalize_lexical(&anchored);
    if let Ok(canon) = canonicalize_utf8(&cleaned) {
        return canon;
    }

    canonicalize_ancestors(&cleaned).unwrap_or(cleaned)
}

fn canonicalize_ancestors(path: &Utf8Path) -> Option<Utf8PathBuf> {
    let mut suffix = Vec::new();
    let mut cursor = path;
    while let Some(name) = cursor.file_name() {
        suffix.push(name.to_owned());
        let parent = cursor.parent().filter(|p| !p.as_str().is_empty())?;
        if let Ok(mut canon) = canonicalize_utf8(parent) {
            for part in suffix.iter().rev() {
                canon.push(part);
            }
            return Some(canon);
        }
        cursor = parent;
    }
    None
}

/// Resolves `path` to an absolute canonical path when possible, joining relative paths
/// against the current working directory and canonicalizing the deepest existing ancestor.
pub fn resolve_path(path: &Utf8Path) -> Result<Utf8PathBuf, crate::error::FirkinError> {
    let abs = if path.is_absolute() {
        path.to_owned()
    } else {
        let cur = std::env::current_dir().map_err(|e| FileIoError::new(FileIoOp::Read, ".", e))?;
        into_utf8_path(cur)?.join(path)
    };
    Ok(canonicalize_best_effort(&abs))
}

/// Normalizes a user-supplied file query relative to `project_root`.
///
/// Resolves `.` and `..` segments and canonicalizes symlinked ancestors (such as `/var` vs
/// `/private/var` on macOS) so queries match canonicalized project file decisions.
#[must_use]
pub fn normalize_project_relative(project_root: &Utf8Path, query: &Utf8Path) -> Utf8PathBuf {
    let root = canonicalize_best_effort(project_root);
    let candidate = if query.is_absolute() { query.to_owned() } else { root.join(query) };
    let resolved = canonicalize_best_effort(&candidate);

    if let Ok(rel) = resolved.strip_prefix(&root) {
        return rel.to_owned();
    }
    normalize_lexical(query)
}

/// Formats `path` relative to `base` for display, returning `"."` when `path == base`.
#[must_use]
pub fn rel_display(path: &Utf8Path, base: &Utf8Path) -> String {
    match path.strip_prefix(base) {
        Ok(rel) if rel.as_str().is_empty() => ".".to_owned(),
        Ok(rel) => rel.as_str().to_owned(),
        Err(_) => path.as_str().to_owned(),
    }
}

#[cfg(test)]
mod tests;
