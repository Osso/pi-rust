//! A frame ends with its compressed byte count. A record ends with its range and projection size.

use super::super::FileRange;
use super::reduce::reduce;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};

const FRAME_BYTES: usize = 1024 * 1024;
const RECORD_FOOTER_BYTES: usize = 3 * size_of::<u64>();
const FRAME_FOOTER_BYTES: u64 = size_of::<u64>() as u64;
const COMPRESSION_LEVEL: i32 = 3;

pub(super) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(super) fn read_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes.try_into().expect("u64 field width"))
}

pub(super) fn read_at(file: &mut File, start: u64, bytes: &mut [u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(start))?;
    file.read_exact(bytes)
}

pub(in crate::core::session_history) struct Frames<'a> {
    file: &'a mut File,
    position: u64,
    frame: Vec<u8>,
    end: usize,
    /// The next record must end here, including its newline in the transcript.
    covered: u64,
}

impl<'a> Frames<'a> {
    pub(super) fn new(file: &'a mut File, position: u64, covered: u64) -> Self {
        Self {
            file,
            position,
            frame: Vec::new(),
            end: 0,
            covered,
        }
    }

    pub(in crate::core::session_history) fn next_line(&mut self) -> io::Result<Option<(FileRange, &[u8])>> {
        if self.end == 0 {
            if self.position == 0 {
                return if self.covered == 0 {
                    Ok(None)
                } else {
                    Err(invalid("missing search records"))
                };
            }
            self.read_frame()?;
        }
        let footer = self
            .end
            .checked_sub(RECORD_FOOTER_BYTES)
            .ok_or_else(|| invalid("cut search record"))?;
        let (frame, fields) = self.frame[..self.end].split_at(footer);
        let range = FileRange {
            start: read_u64(&fields[..8]),
            len: read_size(&fields[8..16])?,
        };
        let reduced = read_size(&fields[16..])?;
        let start = footer.checked_sub(reduced).ok_or_else(|| invalid("cut search line"))?;
        if range
            .start
            .checked_add(range.len as u64)
            .and_then(|end| end.checked_add(1))
            != Some(self.covered)
        {
            return Err(invalid("noncontiguous search records"));
        }
        self.covered = range.start;
        self.end = start;
        Ok(Some((range, &frame[start..])))
    }

    fn read_frame(&mut self) -> io::Result<()> {
        let footer = self
            .position
            .checked_sub(FRAME_FOOTER_BYTES)
            .ok_or_else(|| invalid("cut search frame"))?;
        let mut size = [0; FRAME_FOOTER_BYTES as usize];
        read_at(self.file, footer, &mut size)?;
        let length = read_u64(&size);
        self.position = footer
            .checked_sub(length)
            .ok_or_else(|| invalid("invalid search frame size"))?;
        self.file.seek(SeekFrom::Start(self.position))?;
        let mut decoder = zstd::stream::read::Decoder::new((&mut self.file).take(length))?;
        self.frame.clear();
        decoder.read_to_end(&mut self.frame)?;
        self.end = self.frame.len();
        Ok(())
    }
}

fn read_size(bytes: &[u8]) -> io::Result<usize> {
    usize::try_from(read_u64(bytes)).map_err(|_| invalid("search record size exceeds addressable memory"))
}

pub(super) fn write_frames(copy: &mut File, source: &mut File, start: u64, end: u64) -> io::Result<u64> {
    source.seek(SeekFrom::Start(start))?;
    let mut input = BufReader::with_capacity(super::super::READ_BUFFER_SIZE, source.take(end - start));
    let mut compressor = zstd::bulk::Compressor::new(COMPRESSION_LEVEL)?;
    compressor.include_checksum(true)?;
    let mut covered = start;
    let mut line = Vec::new();
    let mut frame = Vec::new();
    loop {
        line.clear();
        let count = input.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            break;
        }
        add_record(&mut frame, covered, &line[..count - 1]);
        covered += count as u64;
        if frame.len() >= FRAME_BYTES {
            write_frame(copy, &mut compressor, &mut frame)?;
        }
    }
    if !frame.is_empty() {
        write_frame(copy, &mut compressor, &mut frame)?;
    }
    Ok(covered)
}

fn add_record(frame: &mut Vec<u8>, start: u64, line: &[u8]) {
    let offset = frame.len();
    reduce(line, frame);
    let reduced = frame.len() - offset;
    for value in [start, line.len() as u64, reduced as u64] {
        frame.extend_from_slice(&value.to_le_bytes());
    }
}

fn write_frame(output: &mut File, compressor: &mut zstd::bulk::Compressor<'_>, frame: &mut Vec<u8>) -> io::Result<()> {
    let compressed = compressor.compress(frame)?;
    output.write_all(&compressed)?;
    output.write_all(&(compressed.len() as u64).to_le_bytes())?;
    frame.clear();
    Ok(())
}
