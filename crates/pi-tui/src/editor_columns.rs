//! Convert visual columns to legal cursor columns in wrapped editor text.

use pi_js_compat::js_json::JsString;

use crate::text_units::grapheme_indices;
use crate::utils::visible_width;

/// Return the last cursor cell on a visual line; only final segments allow an end position.
pub fn max_cursor_column(text: &JsString, allow_end: bool) -> usize {
    let end = if allow_end {
        text.len()
    } else {
        grapheme_indices(text).last().map_or(0, |(index, _)| index)
    };
    visible_width(&text.slice(0, end))
}
