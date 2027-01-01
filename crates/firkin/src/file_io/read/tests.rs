use std::collections::VecDeque;
use std::io;

use camino::Utf8PathBuf;
use tempfile::TempDir;

use super::*;

/// Hands out scripted chunks, one per `read` call, to drive `read_sized` through short and interrupted reads.
struct Chunks {
    steps: VecDeque<io::Result<Vec<u8>>>,
    calls: usize,
}

impl Chunks {
    fn new(steps: Vec<io::Result<Vec<u8>>>) -> Self {
        Self { steps: steps.into(), calls: 0 }
    }
}

impl Read for Chunks {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.calls += 1;
        match self.steps.pop_front() {
            None => Ok(0),
            Some(Err(e)) => Err(e),
            Some(Ok(mut chunk)) => {
                let n = chunk.len().min(buf.len());
                buf[..n].copy_from_slice(&chunk[..n]);
                if n < chunk.len() {
                    self.steps.push_front(Ok(chunk.split_off(n)));
                }
                Ok(n)
            }
        }
    }
}

#[test]
fn read_sized_stops_after_one_read_when_the_stat_size_arrives_whole() {
    let mut reader = Chunks::new(vec![Ok(b"export {};\n".to_vec())]);
    assert_eq!(read_sized(&mut reader, 11).unwrap(), b"export {};\n");
    assert_eq!(reader.calls, 1);
}

#[test]
fn read_sized_keeps_reading_through_short_and_interrupted_reads_until_the_stat_size() {
    let mut reader =
        Chunks::new(vec![Ok(b"abc".to_vec()), Err(io::Error::from(io::ErrorKind::Interrupted)), Ok(b"def".to_vec())]);
    assert_eq!(read_sized(&mut reader, 6).unwrap(), b"abcdef");
    assert_eq!(reader.calls, 3);
}

#[test]
fn read_sized_grows_past_a_stale_stat_size_and_reads_to_eof() {
    let content = b"grown after the stat call".to_vec();
    let mut reader = Chunks::new(vec![Ok(content.clone())]);
    assert_eq!(read_sized(&mut reader, 3).unwrap(), content);
}

#[test]
fn read_sized_returns_what_a_shrunk_file_holds_and_an_empty_file_as_empty() {
    let mut shrunk = Chunks::new(vec![Ok(b"ab".to_vec())]);
    assert_eq!(read_sized(&mut shrunk, 10).unwrap(), b"ab");
    let mut empty = Chunks::new(vec![]);
    assert_eq!(read_sized(&mut empty, 0).unwrap(), b"");
    assert_eq!(empty.calls, 1);
}

#[test]
fn read_sized_propagates_a_read_error() {
    let mut reader = Chunks::new(vec![Ok(b"ab".to_vec()), Err(io::Error::from(io::ErrorKind::PermissionDenied))]);
    assert_eq!(read_sized(&mut reader, 4).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn read_snapshot_rejects_non_utf8_content_as_invalid_data() {
    let dir = TempDir::new().unwrap();
    let path = Utf8PathBuf::from_path_buf(dir.path().join("bad.ts")).unwrap();
    std::fs::write(&path, [b'a', 0xff, b'b']).unwrap();
    let err = read_snapshot(&path).unwrap_err();
    assert_eq!((err.op, err.path, err.source.kind()), (FileIoOp::Read, path, io::ErrorKind::InvalidData));
}
