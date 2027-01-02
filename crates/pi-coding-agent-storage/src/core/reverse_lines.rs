//! Byte-oriented reverse JSONL traversal shared by restore and history search.

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

type Line<'a> = (u64, Cow<'a, [u8]>);

pub(super) struct ReverseLines {
    /// File offset of the current chunk. Other users may seek between refills.
    position: u64,
    floor: u64,
    chunk: Vec<u8>,
    /// End of the unread prefix, or None after returning the first line.
    end: Option<usize>,
}

impl ReverseLines {
    pub(super) fn new(file_size: u64, chunk_size: usize) -> Self {
        Self::between(0, file_size, chunk_size)
    }

    /// Start at `end` and read no bytes before `floor`, the start of a line.
    pub(super) fn between(floor: u64, end: u64, chunk_size: usize) -> Self {
        Self {
            position: end,
            floor,
            chunk: vec![0; (end - floor).min(chunk_size as u64) as usize],
            end: Some(0),
        }
    }

    /// Borrow a whole line from one chunk. Only a split line needs a separate buffer.
    pub(super) fn read_line(&mut self, file: &mut File) -> io::Result<Option<Line<'_>>> {
        let mut reversed = Vec::new();
        while let Some(end) = self.end {
            let newline = memchr::memrchr(b'\n', &self.chunk[..end]);
            if newline.is_some() || self.position == self.floor {
                self.end = newline;
                let start = newline.map_or(0, |index| index + 1);
                let offset = self.position + start as u64;
                let line = assemble_line(&self.chunk[start..end], reversed);
                return Ok(Some((offset, line)));
            }
            // Append in reverse byte order so each refill touches only the new fragment.
            self.chunk[..end].reverse();
            reversed.extend_from_slice(&self.chunk[..end]);
            self.refill(file)?;
        }
        Ok(None)
    }

    fn refill(&mut self, file: &mut File) -> io::Result<()> {
        let size = (self.position - self.floor).min(self.chunk.len() as u64) as usize;
        self.position -= size as u64;
        file.seek(SeekFrom::Start(self.position))?;
        file.read_exact(&mut self.chunk[..size])?;
        self.end = Some(size);
        Ok(())
    }
}

fn assemble_line<'a>(prefix: &'a [u8], mut reversed: Vec<u8>) -> Cow<'a, [u8]> {
    if reversed.is_empty() {
        return Cow::Borrowed(prefix);
    }
    reversed.extend(prefix.iter().rev());
    reversed.reverse();
    Cow::Owned(reversed)
}

#[test]
fn reverse_scan_rejects_a_gap_in_a_split_line_after_truncation() {
    use std::io::Write;

    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"abc\ndef\n").unwrap();
    let mut reader = ReverseLines::new(file.metadata().unwrap().len(), 4);
    let (offset, tail) = reader.read_line(&mut file).unwrap().unwrap();
    assert_eq!((offset, tail.as_ref()), (8, b"".as_slice()));

    // The reader still has "def" but the preceding chunk no longer contains "c\n".
    file.set_len(2).unwrap();
    let error = reader.read_line(&mut file).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
}

#[test]
fn reverse_subrange_stops_at_its_first_line() {
    use std::io::Write;
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"old\nnew\npartial suffix").unwrap();
    let mut reader = ReverseLines::between(4, 15, 2);
    let (start, partial) = reader.read_line(&mut file).unwrap().unwrap();
    assert_eq!((start, partial.as_ref()), (8, b"partial".as_slice()));
    let (start, new) = reader.read_line(&mut file).unwrap().unwrap();
    assert_eq!((start, new.as_ref()), (4, b"new".as_slice()));
    assert!(reader.read_line(&mut file).unwrap().is_none());
}

#[test]
fn reverse_lines_preserve_bytes_and_offsets_at_every_chunk_boundary() {
    use std::io::Write;

    let bytes = b"\nabc\r\n\n\xc3\xa9\xff\n";
    let expected: [(u64, &[u8]); 5] = [(11, b""), (7, b"\xc3\xa9\xff"), (6, b""), (1, b"abc\r"), (0, b"")];
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(bytes).unwrap();
    for width in 1..=bytes.len() + 1 {
        let mut reader = ReverseLines::new(bytes.len() as u64, width);
        for (offset, contents) in expected {
            let (start, line) = reader.read_line(&mut file).unwrap().unwrap();
            assert_eq!((start, line.as_ref()), (offset, contents), "chunk size {width}");
        }
        assert!(reader.read_line(&mut file).unwrap().is_none());
    }
}
