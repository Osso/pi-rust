//! Shared Node readline byte boundary: CR, LF, CRLF and lossy UTF-8 decoding.

#[derive(Default)]
pub struct LineBuffer {
    lines: Vec<String>,
    pending: Vec<u8>,
    skip_lf: bool,
}

impl LineBuffer {
    /// Append bytes until the configured line limit is reached, or consume the chunk.
    pub fn feed(&mut self, mut bytes: &[u8], max_lines: Option<f64>) -> bool {
        while !bytes.is_empty() {
            if std::mem::take(&mut self.skip_lf) && bytes[0] == b'\n' {
                bytes = &bytes[1..];
            }
            let Some(delimiter) = bytes.iter().position(|&byte| matches!(byte, b'\r' | b'\n')) else {
                self.pending.extend_from_slice(bytes);
                break;
            };
            self.push_line(&bytes[..delimiter]);
            self.skip_lf = bytes[delimiter] == b'\r';
            if max_lines.is_some_and(|limit| self.lines.len() as f64 >= limit) {
                return true;
            }
            bytes = &bytes[delimiter + 1..];
        }
        false
    }

    fn push_line(&mut self, suffix: &[u8]) {
        let line = if self.pending.is_empty() {
            suffix
        } else {
            self.pending.extend_from_slice(suffix);
            &self.pending
        };
        self.lines.push(String::from_utf8_lossy(line).into_owned());
        self.pending.clear();
    }

    /// Take completed lines without discarding a partial UTF-8 line or CRLF state.
    pub fn take_completed_lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.lines)
    }

    /// Finish with a final nonempty unterminated line.
    pub fn finish(mut self) -> Vec<String> {
        if !self.pending.is_empty() {
            self.push_line(&[]);
        }
        self.lines
    }
}
