//! Incrementally tracks streaming output with bounded memory.

use crate::utils::paths::node_join;
use crate::utils::private_paths::create_private_file;
use crate::utils::secret_filter::{SecretFilter, SecretStreamFilter};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use pi_js_compat::number::{js_math_max, js_slice_index};
use pi_js_compat::string::js_trim;
use std::fs::File;
#[cfg(unix)]
use std::io;
use std::io::Write;

use super::truncate::{
    DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, TruncatedBy, TruncationOptions, TruncationResult, truncate_tail,
};

const DEFAULT_TEMP_FILE_PREFIX: &str = "pi-output";
use pi_js_compat::text_decoder::Utf8StreamDecoder;

/// Limits and temp-file naming for [`OutputAccumulator`].
#[derive(Debug, Clone, PartialEq)]
pub struct OutputAccumulatorOptions {
    pub max_lines: f64,
    pub max_bytes: f64,
    pub temp_file_prefix: JsString,
}

impl Default for OutputAccumulatorOptions {
    fn default() -> Self {
        Self {
            max_lines: DEFAULT_MAX_LINES as f64,
            max_bytes: DEFAULT_MAX_BYTES as f64,
            temp_file_prefix: DEFAULT_TEMP_FILE_PREFIX.into(),
        }
    }
}

/// One display snapshot of the accumulated output.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputSnapshot {
    pub content: JsString,
    pub truncation: TruncationResult,
    pub full_output_path: Option<JsString>,
    pub full_output_error: Option<JsString>,
}

/// Snapshot options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SnapshotOptions {
    pub persist_if_truncated: bool,
}

/// Incrementally tracks streaming output, keeping only a decoded tail for display.
#[derive(Debug)]
pub struct OutputAccumulator {
    max_lines: f64,
    max_bytes: f64,
    max_rolling_bytes: f64,
    secrets: SecretStreamFilter,
    decoder: Utf8StreamDecoder,
    pending_raw_bytes: Vec<u8>,
    tail_text: String,
    tail_starts_at_line_boundary: bool,
    total_raw_bytes: usize,
    total_decoded_bytes: usize,
    completed_lines: usize,
    total_lines: usize,
    current_line_bytes: usize,
    has_open_line: bool,
    finished: bool,
    temp_file_prefix: JsString,
    configured_temp_file_path: Option<JsString>,
    temp_file_path: Option<JsString>,
    temp_file: Option<File>,
    temp_file_stream_exists: bool,
    temp_file_error: Option<JsString>,
}

impl OutputAccumulator {
    /// Creates an accumulator with the source defaults for unset fields.
    pub fn new(options: OutputAccumulatorOptions) -> Self {
        Self {
            max_lines: options.max_lines,
            max_bytes: options.max_bytes,
            max_rolling_bytes: js_math_max(options.max_bytes * 2.0, 1.0),
            secrets: SecretStreamFilter::new(SecretFilter::from_environment()),
            decoder: Utf8StreamDecoder::new(),
            pending_raw_bytes: Vec::new(),
            tail_text: String::new(),
            tail_starts_at_line_boundary: true,
            total_raw_bytes: 0,
            total_decoded_bytes: 0,
            completed_lines: 0,
            total_lines: 0,
            current_line_bytes: 0,
            has_open_line: false,
            finished: false,
            temp_file_prefix: options.temp_file_prefix,
            configured_temp_file_path: None,
            temp_file_path: None,
            temp_file: None,
            temp_file_stream_exists: false,
            temp_file_error: None,
        }
    }

    /// Creates an accumulator that persists full output to `temp_file_path`.
    pub fn new_with_temp_file_path(options: OutputAccumulatorOptions, temp_file_path: impl Into<JsString>) -> Self {
        let mut output = Self::new(options);
        output.configured_temp_file_path = Some(temp_file_path.into());
        output
    }

    /// Appends one raw chunk, decoding it as streaming UTF-8.
    ///
    /// Returns the original synchronous source error; stream failures are deferred.
    pub fn append(&mut self, data: &[u8]) -> Result<(), NativeNodeError> {
        if self.finished {
            return Err(NativeNodeError::from_constructor(
                NativeErrorClass::Error,
                "Cannot append to a finished output accumulator",
            ));
        }

        let data = self.secrets.push(data);
        self.append_masked(&data)
    }

    fn append_masked(&mut self, data: &[u8]) -> Result<(), NativeNodeError> {
        self.total_raw_bytes += data.len();
        let decoded = self.decoder.decode(data);
        self.append_decoded_text(&decoded);

        if self.temp_file.is_some() || self.should_use_temp_file() {
            self.ensure_temp_file()?;
            self.write_to_temp_file(data);
        } else {
            self.pending_raw_bytes.extend_from_slice(data);
        }
        Ok(())
    }

    /// Flushes pending decoder state and stops accepting chunks.
    pub fn finish(&mut self) -> Result<(), NativeNodeError> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        let kept_back = self.secrets.finish();
        self.append_masked(&kept_back)?;
        let decoded = self.decoder.finish();
        self.append_decoded_text(&decoded);
        if self.should_use_temp_file() {
            self.ensure_temp_file()?;
        }
        Ok(())
    }

    /// Returns the current display snapshot.
    pub fn snapshot(&mut self, options: SnapshotOptions) -> Result<OutputSnapshot, NativeNodeError> {
        let truncation = self.snapshot_truncation();
        if options.persist_if_truncated && truncation.truncated {
            self.ensure_temp_file()?;
        }

        let (full_output_path, full_output_error) = match &self.temp_file_error {
            Some(error) => (None, Some(error.clone())),
            None => (self.temp_file_path.clone(), None),
        };
        Ok(OutputSnapshot {
            content: truncation.content.clone(),
            truncation,
            full_output_path,
            full_output_error,
        })
    }

    /// Tail of the retained text, with truncation measured against everything received.
    fn snapshot_truncation(&self) -> TruncationResult {
        let tail_truncation = truncate_tail(
            self.snapshot_text(),
            TruncationOptions {
                max_lines: self.max_lines,
                max_bytes: self.max_bytes,
            },
        );
        let over_bytes = self.total_decoded_bytes as f64 - self.final_newline_bytes() > self.max_bytes;
        let truncated = self.total_lines as f64 > self.max_lines || over_bytes;
        let truncated_by = truncated.then(|| {
            tail_truncation.truncated_by.unwrap_or(if over_bytes {
                TruncatedBy::Bytes
            } else {
                TruncatedBy::Lines
            })
        });
        TruncationResult {
            truncated,
            truncated_by,
            total_lines: self.total_lines,
            total_bytes: self.total_decoded_bytes,
            max_lines: self.max_lines,
            max_bytes: self.max_bytes,
            ..tail_truncation
        }
    }

    /// Closes the temp file and records close failures for the next snapshot.
    pub fn close_temp_file(&mut self) -> Result<(), Box<NativeNodeError>> {
        if !self.temp_file_stream_exists {
            return Ok(());
        }
        self.temp_file_stream_exists = false;
        #[cfg(windows)]
        drop(self.temp_file.take());
        #[cfg(unix)]
        if let Some(file) = self.temp_file.take()
            && let Err(error) = nix::unistd::close(file).map_err(io::Error::from)
        {
            self.record_temp_file_error(NativeNodeError::from(pi_js_compat::node_fs::node_fs_error_record(
                &error,
                "close",
                &JsString::default(),
            )));
        }
        Ok(())
    }

    /// Returns the decoded byte length of the current or most recently ended line.
    pub fn last_line_bytes(&self) -> usize {
        self.current_line_bytes
    }

    fn append_decoded_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }

        self.total_decoded_bytes += text.len();
        self.tail_text.push_str(text);
        if self.tail_text.len() as f64 > self.max_rolling_bytes * 2.0 {
            self.trim_tail();
        }
        self.update_line_counters(text);
    }

    fn update_line_counters(&mut self, text: &str) {
        for segment in text.split_inclusive('\n') {
            if !self.has_open_line {
                self.current_line_bytes = 0;
            }
            if let Some(ended) = segment.strip_suffix('\n') {
                self.current_line_bytes += ended.len();
                self.completed_lines += 1;
                self.has_open_line = false;
            } else {
                self.current_line_bytes += segment.len();
                self.has_open_line = true;
            }
        }
        self.total_lines = self.completed_lines + usize::from(self.has_open_line);
    }

    fn trim_tail(&mut self) {
        let buffer = self.tail_text.as_bytes();

        let mut start = buffer.len() as f64 - self.max_rolling_bytes;
        while start < buffer.len() as f64 && start.fract() == 0.0 && (buffer[start as usize] & 0xC0) == 0x80 {
            start += 1.0;
        }

        if start > 0.0 {
            self.tail_starts_at_line_boundary = start.fract() == 0.0 && buffer[start as usize - 1] == b'\n';
        }
        let offset = js_slice_index(start, buffer.len());
        self.tail_text = String::from_utf8_lossy(&buffer[offset..]).into_owned();
    }

    fn snapshot_text(&self) -> &str {
        if !self.tail_starts_at_line_boundary
            && let Some((_, clipped)) = self.tail_text.split_once('\n')
            && !js_trim(clipped).is_empty()
        {
            return clipped;
        }
        &self.tail_text
    }

    fn final_newline_bytes(&self) -> f64 {
        if self.completed_lines > 0 && !self.has_open_line {
            1.0
        } else {
            0.0
        }
    }

    fn should_use_temp_file(&self) -> bool {
        let final_newline_bytes = self.final_newline_bytes();
        self.total_raw_bytes as f64 - final_newline_bytes > self.max_bytes
            || self.total_decoded_bytes as f64 - final_newline_bytes > self.max_bytes
            || self.total_lines as f64 > self.max_lines
    }

    fn ensure_temp_file(&mut self) -> Result<(), NativeNodeError> {
        if self.temp_file_path.is_some() {
            return Ok(());
        }
        let path = self
            .configured_temp_file_path
            .clone()
            .unwrap_or_else(|| default_temp_file_path(&self.temp_file_prefix));
        self.temp_file_path = Some(path.clone());
        if let Some(error) = pi_js_compat::node_fs::node_path_argument_error(&path) {
            return Err(NativeNodeError::from(error));
        }
        let pending = std::mem::take(&mut self.pending_raw_bytes);
        self.temp_file_stream_exists = true;
        match create_private_file(encode_node_utf8(&path)) {
            Ok(file) => self.temp_file = Some(file),
            Err(error) => {
                self.record_temp_file_error(NativeNodeError::from(pi_js_compat::node_fs::node_fs_error_record(
                    &error, "open", &path,
                )));
                return Ok(());
            }
        }
        self.write_to_temp_file(&pending);
        Ok(())
    }

    fn write_to_temp_file(&mut self, data: &[u8]) {
        let error = self.temp_file.as_mut().and_then(|file| file.write_all(data).err());
        if let Some(error) = error {
            self.record_temp_file_error(NativeNodeError::from(
                pi_js_compat::node_fs::node_file_write_error_record(&error),
            ));
        }
    }

    fn record_temp_file_error(&mut self, error: NativeNodeError) {
        if self.temp_file_error.is_none() {
            self.temp_file_error = Some(error.message);
        }
        self.temp_file.take();
    }
}

fn default_temp_file_path(prefix: &JsString) -> JsString {
    let id = generate_random_id();
    node_join(
        pi_js_compat::node_os::tmpdir(),
        js_format!("{}-{}.log", prefix, format!("{id:016x}")),
    )
}

fn generate_random_id() -> u64 {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("OS random source must be available");
    u64::from_be_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_trailing_bytes_are_buffered() {
        let mut decoder = Utf8StreamDecoder::new();
        assert_eq!(decoder.decode(&[0xE2]), "");
        assert_eq!(decoder.decode(&[0x82]), "");
        assert_eq!(decoder.decode(&[0xAC]), "€");
        assert_eq!(decoder.finish(), "");
    }

    #[test]
    fn invalid_sequences_reduce_errors_per_byte() {
        let mut decoder = Utf8StreamDecoder::new();
        assert_eq!(decoder.decode(&[0xFF, 0x61]), "\u{FFFD}a");
        assert_eq!(decoder.decode(&[0xE2, 0x28, 0xA1]), "\u{FFFD}(\u{FFFD}");
    }
}
