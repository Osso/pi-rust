//! Pure preview and highlight helpers for reverse history search.

use pi_js_compat::js_json::JsString;

/// Select the first displayable history line that contains the query, or the first displayable line.
pub(crate) fn history_search_preview_line(entry: &JsString, query: &JsString) -> JsString {
    let normalized = entry.replace("\r\n", "\n");
    let displayable_lines: Vec<JsString> = normalized
        .split('\n')
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty() && trimmed != "```"
        })
        .collect();
    let query_lower = query.to_lowercase();
    displayable_lines
        .iter()
        .find(|line| line.to_lowercase().contains(&query_lower))
        .or_else(|| displayable_lines.first())
        .cloned()
        .unwrap_or_default()
        .trim_start()
}

/// Highlight the first case-insensitive match without applying lowercased offsets to the original text.
pub(crate) fn highlight_history_search_match(text: &JsString, query: &JsString) -> JsString {
    if query.is_empty() || query.len() > text.len() {
        return text.clone();
    }
    let lower_query = query.to_lowercase();
    for index in 0..=text.len() - query.len() {
        let end = index + query.len();
        if text.slice(index, end).to_lowercase() == lower_query {
            return text.slice(0, index)
                + "\x1b[7m"
                + text.slice(index, end)
                + "\x1b[27m"
                + text.slice(end, text.len());
        }
    }
    text.clone()
}
