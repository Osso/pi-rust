//! Pure preview and highlight helpers for reverse history search.

use pi_js_compat::js_json::JsString;

/// Select the first displayable history line that contains the query, or the first displayable line.
pub(crate) fn history_search_preview_line(entry: &JsString, query: &JsString) -> JsString {
    const LF: u16 = b'\n' as u16;
    const CR: u16 = b'\r' as u16;
    let lower_query = query.to_lowercase();
    let mut first = None;
    for raw_line in entry.units().split_inclusive(|&unit| unit == LF) {
        let units = match raw_line {
            [line @ .., CR, LF] | [line @ .., LF] => line,
            line => line,
        };
        let line = JsString::from_utf16(units.to_vec());
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "```" {
            continue;
        }
        if line.to_lowercase().contains(&lower_query) {
            return line.trim_start();
        }
        first.get_or_insert(line);
    }
    first.unwrap_or_default().trim_start()
}

/// Highlight the first case-insensitive match without applying lowercased offsets to the original text.
pub(crate) fn highlight_history_search_match(text: &JsString, query: &JsString) -> JsString {
    if query.is_empty() {
        return text.clone();
    }
    let lower_text = text.to_lowercase();
    let lower_query = query.to_lowercase();
    let Some(start) = lower_text.find(&lower_query) else {
        return text.clone();
    };
    let end = start + lower_query.len();
    let (from, to) = if lower_text.len() == text.len() {
        (start, end)
    } else {
        original_match_range(text, start, end)
    };
    text.slice(0, from) + "\x1b[7m" + text.slice(from, to) + "\x1b[27m" + text.slice(to, text.len())
}

/// Map lowercase UTF-16 offsets to the original text. An expanded grapheme is highlighted whole.
fn original_match_range(text: &JsString, start: usize, end: usize) -> (usize, usize) {
    let mut lower_offset = 0;
    let mut from = 0;
    for (index, segment) in crate::text_units::grapheme_indices(text) {
        let lower_len = segment.to_lowercase().len();
        let next_offset = lower_offset + lower_len;
        let same_length = lower_len == segment.len();
        if (lower_offset..next_offset).contains(&start) {
            from = if same_length {
                index + (start - lower_offset)
            } else {
                index
            };
        }
        if end <= next_offset {
            let to = index + if same_length { end - lower_offset } else { segment.len() };
            return (from, to);
        }
        lower_offset = next_offset;
    }
    unreachable!("History search match exceeds the lowercase preview length")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_distinguishes_crlf_from_a_final_bare_cr() {
        let entry = JsString::from("  ```\r\n\n  First  \r\n  Later") + JsString::from_utf16(vec![0xd800, 13]);
        assert_eq!(history_search_preview_line(&entry, &"absent".into()), "First  ");
        assert_eq!(
            history_search_preview_line(&entry, &"LATER".into()),
            JsString::from("Later") + JsString::from_utf16(vec![0xd800, 13])
        );
    }

    #[test]
    fn highlights_the_first_lowercase_match_in_its_original_spelling() {
        let text = JsString::from("İ / i\u{307}");
        assert_eq!(
            highlight_history_search_match(&text, &"i\u{307}".into()),
            "\x1b[7mİ\x1b[27m / i\u{307}"
        );
    }

    #[test]
    fn highlights_the_first_context_sensitive_final_sigma() {
        let text = JsString::from("ΟΣ / ς");
        assert_eq!(
            highlight_history_search_match(&text, &"ς".into()),
            "Ο\x1b[7mΣ\x1b[27m / ς"
        );
    }

    #[test]
    fn expands_only_match_boundaries_inside_length_changing_graphemes() {
        let text = JsString::from("İ / e\u{301}");
        assert_eq!(
            highlight_history_search_match(&text, &"\u{307}".into()),
            "\x1b[7mİ\x1b[27m / e\u{301}"
        );
        assert_eq!(
            highlight_history_search_match(&text, &"\u{301}".into()),
            "İ / e\x1b[7m\u{301}\x1b[27m"
        );
    }
}
