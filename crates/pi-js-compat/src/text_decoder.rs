//! Shared streaming UTF-8 TextDecoder semantics.

const REPLACEMENT_CHARACTER: char = '\u{FFFD}';

/// WHATWG "UTF-8 decode" of a complete body (`Response#text`, `TextDecoder#decode`): invalid
/// sequences become U+FFFD and one leading byte order mark is removed.
pub fn decode_utf8_body(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

/// Streaming UTF-8 decoder matching Node's `TextDecoder` with `{ stream: true }`.
#[derive(Debug, Default)]
pub struct Utf8StreamDecoder {
    pending: Vec<u8>,
    seen_first_scalar: bool,
    preserve_bom: bool,
}

impl Utf8StreamDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Match `TextDecoder` with `ignoreBOM: true`, including after `finish()`.
    pub fn with_bom_preserved() -> Self {
        Self {
            preserve_bom: true,
            ..Self::default()
        }
    }

    pub fn decode(&mut self, chunk: &[u8]) -> String {
        let mut pending = std::mem::take(&mut self.pending);
        let mut bytes = if pending.is_empty() {
            chunk
        } else {
            pending.extend_from_slice(chunk);
            &pending
        };
        let mut decoded = String::with_capacity(bytes.len());
        while !bytes.is_empty() {
            match std::str::from_utf8(bytes) {
                Ok(text) => {
                    decoded.push_str(text);
                    break;
                }
                Err(error) => {
                    let (valid, tail) = bytes.split_at(error.valid_up_to());
                    decoded.push_str(std::str::from_utf8(valid).expect("valid_up_to marks a UTF-8 prefix"));
                    let Some(invalid_len) = error.error_len() else {
                        self.pending.extend_from_slice(tail);
                        break;
                    };
                    decoded.push(REPLACEMENT_CHARACTER);
                    bytes = &tail[invalid_len..];
                }
            }
        }
        if !self.seen_first_scalar && !decoded.is_empty() {
            self.seen_first_scalar = true;
            if !self.preserve_bom && decoded.starts_with('\u{FEFF}') {
                decoded.remove(0);
            }
        }
        decoded
    }

    /// Flush an incomplete scalar and reset BOM handling for the next stream.
    pub fn finish(&mut self) -> String {
        self.seen_first_scalar = false;
        let pending = std::mem::take(&mut self.pending);
        if pending.is_empty() {
            return String::new();
        }
        REPLACEMENT_CHARACTER.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{Utf8StreamDecoder, decode_utf8_body};

    #[test]
    fn streaming_replaces_invalid_sequences_but_waits_for_incomplete_ones() {
        let mut decoder = Utf8StreamDecoder::new();
        assert_eq!(decoder.decode(b"\xef\xbb"), "");
        assert_eq!(decoder.decode(b"\xbfA\xf0\x9f"), "A");
        assert_eq!(decoder.decode(b"\x98\x80\xe2\x82"), "😀");
        assert_eq!(decoder.decode(b"X\xed\xa0\x80\xf0"), "�X���");
        assert_eq!(decoder.finish(), "�");
        assert_eq!(decoder.finish(), "");
    }

    #[test]
    fn default_decoder_strips_a_split_leading_bom() {
        let mut decoder = Utf8StreamDecoder::default();
        assert_eq!(decoder.decode(b"\xef"), "");
        assert_eq!(decoder.decode(b"\xbb\xbfA"), "A");
    }

    #[test]
    fn finish_resets_bom_handling_for_the_next_stream() {
        let mut decoder = Utf8StreamDecoder::new();
        assert_eq!(decoder.decode(b"\xef\xbb\xbfA"), "A");
        assert_eq!(decoder.decode(b"\xef\xbb\xbf"), "\u{feff}");
        assert_eq!(decoder.finish(), "");
        assert_eq!(decoder.decode(b"\xef\xbb\xbfB"), "B");
        assert_eq!(decoder.decode(b"\xe2\x82"), "");
        assert_eq!(decoder.finish(), "�");
        assert_eq!(decoder.decode(b"\xef\xbb"), "");
        assert_eq!(decoder.decode(b"\xbfC"), "C");
    }

    #[test]
    fn preserving_decoder_keeps_split_boms_and_replaces_malformed_utf8_across_resets() {
        let mut decoder = Utf8StreamDecoder::with_bom_preserved();
        assert_eq!(decoder.decode(b"\xef\xbb"), "");
        assert_eq!(decoder.decode(b"\xbfA\xe2\x82"), "\u{feff}A");
        assert_eq!(decoder.decode(b"X\xed\xa0\x80\xf0\x9f"), "�X���");
        assert_eq!(decoder.decode(b"\x98\x80\xef\xbb\xbf"), "😀\u{feff}");
        assert_eq!(decoder.finish(), "");
        assert_eq!(decoder.decode(b"\xef"), "");
        assert_eq!(decoder.decode(b"\xbb\xbfB\xe2\x82"), "\u{feff}B");
        assert_eq!(decoder.finish(), "�");
        assert_eq!(decoder.finish(), "");
        assert_eq!(decoder.decode(b"\xef\xbb\xbfC"), "\u{feff}C");
    }

    #[test]
    fn body_decode_drops_one_leading_bom_and_replaces_invalid_bytes() {
        assert_eq!(decode_utf8_body(b"\xEF\xBB\xBF{\"a\":1}"), "{\"a\":1}");
        assert_eq!(decode_utf8_body(b"\xEF\xBB\xBF\xEF\xBB\xBFx"), "\u{FEFF}x");
        assert_eq!(decode_utf8_body(b"a\xFFb"), "a\u{FFFD}b");
    }
}
