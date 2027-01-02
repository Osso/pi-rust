//! Finds stored lines that cannot match, so that the search does not decode them.

use pi_js_compat::js_json::JsString;
use regex::bytes::{Regex, RegexBuilder};

/// Stored text that a search compares in another form than its bytes: escaped printable ASCII, the
/// two characters whose lowercase form contains an ASCII letter, and the summary of a hosted tool.
const DECODED_FORMS: &str = r"\\/|\\u00[2-7]|\\u212a|\\u0130|\xE2\x84\xAA|\xC4\xB0|anthropicHostedTool";

/// A number with an exponent is compared as JavaScript writes it: `1e-6` as `0.000001`, `1e400` as `null`.
/// This pattern takes most of the scan time, so only a query that can match such a number uses it.
const EXPONENT_NUMBER: &str = r"[\[:,]-?[0-9.]+e[-+]?[0-9]";

/// A number is compared alone, so the whole query must fit inside it. A sign stands only at the start
/// of a number or of its exponent, so a date does not fit.
fn can_match_written_number(query: &str) -> bool {
    "null".contains(query) || is_number_fragment(query)
}

fn is_number_fragment(part: &str) -> bool {
    let mut previous = None;
    part.bytes().all(|byte| {
        let fits = match byte {
            b'0'..=b'9' | b'.' | b'e' => true,
            b'-' | b'+' => matches!(previous, None | Some(b'e')),
            _ => false,
        };
        previous = Some(byte);
        fits
    })
}

pub(super) struct LineFilter {
    /// `None` when a stored match can look different from the query, so that each line must be decoded.
    pattern: Option<Regex>,
}

impl LineFilter {
    pub(super) fn new(normalized_query: &JsString) -> Self {
        let query = normalized_query.to_utf8_lossy();
        let is_stored_unchanged = query
            .bytes()
            .all(|byte| matches!(byte, b' '..=b'~') && !matches!(byte, b'"' | b'\\'));
        let pattern = is_stored_unchanged
            .then(|| {
                let mut pattern = format!("{}|{DECODED_FORMS}", regex::escape(&query));
                if can_match_written_number(&query) {
                    pattern = format!("{pattern}|{EXPONENT_NUMBER}");
                }
                // A query too long for a pattern also decodes each line.
                RegexBuilder::new(&pattern)
                    .unicode(false)
                    .case_insensitive(true)
                    .build()
                    .ok()
            })
            .flatten();
        Self { pattern }
    }

    pub(super) fn may_match(&self, line: &[u8]) -> bool {
        self.pattern.as_ref().is_none_or(|pattern| pattern.is_match(line))
    }
}

#[test]
fn only_a_query_that_fits_in_a_written_number_decodes_exponent_numbers() {
    let may_match = |query: &str, line: &[u8]| LineFilter::new(&query.into()).may_match(line);
    let line = br#"{"arguments":{"items":[true,1E5,1e-7,1e400]}}"#;
    for query in ["100000", "00", "e-7", "-7", "null", "ul"] {
        assert!(may_match(query, line), "{query}");
    }
    for query in ["8ef238fe5", "req-100000", "2026-12-31", "905 gb", "nullable"] {
        assert!(!may_match(query, line), "{query}");
    }
}
