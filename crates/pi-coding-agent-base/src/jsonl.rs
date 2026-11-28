//! Strict LF-only, incremental UTF-8 JSONL framing.

use std::{mem, str};

/// Incrementally decodes UTF-8 bytes and emits LF-delimited records.
#[derive(Debug)]
pub struct JsonlLineDecoder {
    buffer: String,
    pending_utf8: Vec<u8>,
}

impl Default for JsonlLineDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl JsonlLineDecoder {
    /// Creates an empty line decoder.
    pub const fn new() -> Self {
        Self {
            buffer: String::new(),
            pending_utf8: Vec::new(),
        }
    }

    /// Accepts a byte chunk using Node `StringDecoder("utf8")` replacement semantics.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<String> {
        let decoded = self.decode_bytes(chunk);
        self.push_decoded(&decoded)
    }

    /// Accepts an already-decoded string chunk without changing pending byte-decoder state.
    pub fn push_str(&mut self, chunk: &str) -> Vec<String> {
        self.push_decoded(chunk)
    }

    /// Flushes incomplete UTF-8 and emits one final non-empty unterminated record.
    pub fn end(mut self) -> Vec<String> {
        if !self.pending_utf8.is_empty() {
            self.buffer.push(char::REPLACEMENT_CHARACTER);
            self.pending_utf8.clear();
        }

        if self.buffer.is_empty() {
            Vec::new()
        } else {
            vec![strip_one_carriage_return(self.buffer)]
        }
    }

    /// UTF-8 size of the decoded line so far (not including pending undecoded bytes).
    pub fn pending_bytes(&self) -> usize {
        self.buffer.len()
    }

    fn decode_bytes(&mut self, chunk: &[u8]) -> String {
        let mut bytes = mem::take(&mut self.pending_utf8);
        bytes.extend_from_slice(chunk);

        let mut decoded = String::new();
        let mut remaining = bytes.as_slice();
        while !remaining.is_empty() {
            match str::from_utf8(remaining) {
                Ok(valid) => {
                    decoded.push_str(valid);
                    break;
                }
                Err(error) => {
                    let valid_length = error.valid_up_to();
                    // `valid_up_to` guarantees the prefix is well-formed UTF-8.
                    let valid = str::from_utf8(&remaining[..valid_length]).unwrap_or_else(|error| {
                        crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.to_string())
                    });
                    decoded.push_str(valid);

                    let Some(invalid_length) = error.error_len() else {
                        self.pending_utf8.extend_from_slice(&remaining[valid_length..]);
                        break;
                    };
                    decoded.push(char::REPLACEMENT_CHARACTER);
                    remaining = &remaining[valid_length + invalid_length..];
                }
            }
        }
        decoded
    }

    fn push_decoded(&mut self, decoded: &str) -> Vec<String> {
        let mut lines = Vec::new();
        for part in decoded.split_inclusive('\n') {
            if let Some(line) = part.strip_suffix('\n') {
                self.buffer.push_str(line);
                lines.push(strip_one_carriage_return(mem::take(&mut self.buffer)));
            } else {
                self.buffer.push_str(part);
            }
        }
        lines
    }
}

fn strip_one_carriage_return(mut line: String) -> String {
    if line.ends_with('\r') {
        line.pop();
    }
    line
}
