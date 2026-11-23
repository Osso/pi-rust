//! GFM table-cell padding with visible-width-aware column alignment.

use pi_js_compat::js_json::JsString;

use crate::components::markdown::tokens::Align;
use crate::utils::visible_width;

pub(super) fn pad_table_cell(text: &JsString, width: usize, align: Option<Align>) -> JsString {
    let gap = width.saturating_sub(visible_width(text));
    let left_padding = match align {
        Some(Align::Right) => gap,
        Some(Align::Center) => gap / 2,
        _ => 0,
    };
    JsString::from(" ".repeat(left_padding)) + text + " ".repeat(gap - left_padding)
}
