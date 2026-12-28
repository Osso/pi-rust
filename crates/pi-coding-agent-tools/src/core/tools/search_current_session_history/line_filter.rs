//! Finds stored lines that cannot match, so that the search does not decode them.

use pi_js_compat::js_json::JsString;
use regex::bytes::{Regex, RegexBuilder};

/// Stored text that a search compares in another form than its bytes: escaped printable ASCII, the
/// two characters whose lowercase form contains an ASCII letter, numbers with an exponent, and the
/// summary of a hosted tool.
const DECODED_FORMS: &str =
    r"\\/|\\u00[2-7]|\\u212a|\\u0130|\xE2\x84\xAA|\xC4\xB0|[\[:,]-?[0-9.]+e[-+]?[0-9]|anthropicHostedTool";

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
                // A query too long for a pattern also decodes each line.
                RegexBuilder::new(&format!("{}|{DECODED_FORMS}", regex::escape(&query)))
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
