//! Strict LF-only, incremental UTF-8 JSONL framing.

use pi_js_compat::node_string_decoder::NodeStringDecoder;
use std::mem;

/// Incrementally decodes UTF-8 bytes and emits LF-delimited records.
#[derive(Debug)]
pub struct JsonlLineDecoder {
    buffer: String,
    decoder: NodeStringDecoder,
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
            decoder: NodeStringDecoder::new(),
        }
    }

    /// Accepts a byte chunk using Node `StringDecoder("utf8")` replacement semantics.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<String> {
        let decoded = self.decoder.push(chunk);
        self.push_decoded(&decoded)
    }

    /// Accepts an already-decoded string chunk without changing pending byte-decoder state.
    pub fn push_str(&mut self, chunk: &str) -> Vec<String> {
        self.push_decoded(chunk)
    }

    /// Flushes incomplete UTF-8 and emits one final non-empty unterminated record.
    pub fn end(mut self) -> Vec<String> {
        self.buffer.push_str(&self.decoder.finish());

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
