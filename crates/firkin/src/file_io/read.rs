//! Race-free reads: contents, stat stamp and content hash taken from one open handle.

use std::fs::{self, File};
use std::io::{self, Read};

use camino::Utf8Path;

use super::{ContentHash, FileIoError, FileIoOp, FileSnapshot, FileStamp};

/// Reads a UTF-8 file, its metadata stamp, and its BLAKE3 content hash from a single open handle.
pub fn read_snapshot(path: &Utf8Path) -> Result<FileSnapshot, FileIoError> {
    let mut file = File::open(path).map_err(|e| FileIoError::new(FileIoOp::Read, path, e))?;
    let meta = file.metadata().map_err(|e| FileIoError::new(FileIoOp::Metadata, path, e))?;
    let stamp = FileStamp { mtime: meta.modified().ok(), len: meta.len() };
    let bytes = read_sized(&mut file, usize::try_from(meta.len()).unwrap_or(0))
        .map_err(|e| FileIoError::new(FileIoOp::Read, path, e))?;
    let content = String::from_utf8(bytes)
        .map_err(|e| FileIoError::new(FileIoOp::Read, path, io::Error::new(io::ErrorKind::InvalidData, e)))?;
    let hash = ContentHash::of(content.as_bytes());
    Ok(FileSnapshot { content, stamp, hash })
}

/// Reads `reader` to EOF into a buffer one byte larger than `len_hint`.
///
/// For a regular file `len_hint` is the stat size, so the first read returns every byte and comes back short: that
/// short read is taken as EOF, which saves the zero-length probe read and the fstat and seek `read_to_end` does for its
/// own size hint. A file that grew since the stat fills the buffer, which then doubles until a read comes back short.
pub(super) fn read_sized(reader: &mut impl Read, len_hint: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0; len_hint.saturating_add(1)];
    let mut filled = 0;
    while let Some(spare) = buf.get_mut(filled..) {
        let n = match reader.read(spare) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        filled += n;
        if n == 0 || (filled >= len_hint && filled < buf.len()) {
            break;
        }
        if filled == buf.len() {
            buf.resize(buf.len().saturating_mul(2), 0);
        }
    }
    buf.truncate(filled);
    Ok(buf)
}

/// Reads the current filesystem stamp (`mtime`, `len`) for `path`.
pub fn read_stamp(path: &Utf8Path) -> Result<FileStamp, FileIoError> {
    let meta = fs::metadata(path).map_err(|e| FileIoError::new(FileIoOp::Metadata, path, e))?;
    Ok(FileStamp { mtime: meta.modified().ok(), len: meta.len() })
}

#[cfg(test)]
mod tests;
