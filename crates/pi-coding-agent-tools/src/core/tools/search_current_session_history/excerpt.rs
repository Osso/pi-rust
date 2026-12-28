//! Cuts long text around the match, so that a page fits the part of a tool result that the model sees.

use super::*;
use crate::core::tools::truncate::DEFAULT_MAX_BYTES;

/// Shorter excerpts say too little to be useful.
const MIN_WINDOW: usize = 80;

/// Renders the page with the longest equal text window that fits [`DEFAULT_MAX_BYTES`].
pub(super) fn render_fitting(
    details: &SearchCurrentSessionHistoryDetails,
    normalized_query: &JsString,
) -> Result<(Value, String), ToolError> {
    let mut window = DEFAULT_MAX_BYTES;
    loop {
        let page = with_window(details, normalized_query, window);
        let value = pi_js_compat::js_json::to_value(&page).map_err(|error| ToolError::new(error.to_string()))?;
        let text = pi_js_compat::js_json::stringify_lossless_pretty(&value);
        if text.len() <= DEFAULT_MAX_BYTES || window == MIN_WINDOW {
            return Ok((value, text));
        }
        window = (window * 2 / 3).max(MIN_WINDOW);
    }
}

fn with_window(
    details: &SearchCurrentSessionHistoryDetails,
    normalized_query: &JsString,
    window: usize,
) -> SearchCurrentSessionHistoryDetails {
    let mut page = details.clone();
    for entry in &mut page.entries {
        entry.content = excerpt_value(&entry.content, normalized_query, window);
    }
    page
}

fn excerpt_value(value: &Value, normalized_query: &JsString, window: usize) -> Value {
    match value {
        Value::String(text) => Value::String(excerpt(text, normalized_query, window)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| excerpt_value(item, normalized_query, window))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, item)| (name.clone(), excerpt_value(item, normalized_query, window)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `window` UTF-16 units around the first match, or the start of a text without a match.
fn excerpt(text: &JsString, normalized_query: &JsString, window: usize) -> JsString {
    let length = text.units().len();
    if length <= window {
        return text.clone();
    }
    let query_length = normalized_query.units().len();
    let start = match_position(text, normalized_query)
        .map_or(0, |at| at.saturating_sub(window.saturating_sub(query_length) / 2))
        .min(length - window);
    let end = start + window;
    let omitted = |count: usize| match count {
        0 => String::new(),
        count => format!("[... {count} characters omitted ...]"),
    };
    js_format!("{}{}{}", omitted(start), text.slice(start, end), omitted(length - end))
}

fn match_position(text: &JsString, normalized_query: &JsString) -> Option<usize> {
    let query = normalized_query.units();
    text.units().windows(query.len()).position(|part| {
        part.iter()
            .zip(query)
            .all(|(unit, wanted)| lowercase_unit(*unit) == *wanted)
    })
}

fn lowercase_unit(unit: u16) -> u16 {
    char::from_u32(unit.into())
        .and_then(|character| character.to_lowercase().next())
        .and_then(|lower| u16::try_from(u32::from(lower)).ok())
        .unwrap_or(unit)
}
