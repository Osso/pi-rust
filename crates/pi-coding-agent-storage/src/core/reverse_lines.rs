//! Byte-oriented reverse JSONL traversal shared by restore and history search.

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

type Line<'a> = (u64, Cow<'a, [u8]>);

pub(super) struct ReverseLines {
    /// File offset of the current chunk. Other users may seek between refills.
    position: u64,
    chunk: Vec<u8>,
    /// End of the unread prefix, or None after returning the first line.
    end: Option<usize>,
}

impl ReverseLines {
    pub(super) fn new(file_size: u64, chunk_size: usize) -> Self {
        Self {
            position: file_size,
            chunk: vec![0; file_size.min(chunk_size as u64) as usize],
            end: Some(0),
        }
    }

    /// Borrow a whole line from one chunk. Only a split line needs a separate buffer.
    pub(super) fn read_line(&mut self, file: &mut File) -> io::Result<Option<Line<'_>>> {
        let mut reversed = Vec::new();
        while let Some(end) = self.end {
            let newline = self.chunk[..end].iter().rposition(|byte| *byte == b'\n');
            if newline.is_some() || self.position == 0 {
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
        let size = self.position.min(self.chunk.len() as u64) as usize;
        self.position -= size as u64;
        file.seek(SeekFrom::Start(self.position))?;
        self.end = Some(file.read(&mut self.chunk[..size])?);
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
