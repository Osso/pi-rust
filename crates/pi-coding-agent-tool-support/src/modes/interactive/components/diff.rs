//! Ported from `coding-agent/src/modes/interactive/components/diff.ts`.

use crate::core::tools::jsdiff::diff_words_with_space;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use pi_js_compat::string::is_js_whitespace_unit;

use crate::modes::interactive::theme::{ThemeColor, with_theme};

struct ParsedDiffLine {
    prefix: u16,
    line_num: JsString,
    content: JsString,
}

/// Match the source's prefix/whitespace/digits regex without decoding content.
fn parse_diff_line(line: &JsString) -> Option<ParsedDiffLine> {
    let units = line.units();
    let prefix = *units.first()?;
    if prefix != u16::from(b'+') && prefix != u16::from(b'-') && !is_js_whitespace_unit(prefix) {
        return None;
    }
    let separator = find_diff_separator(units)?;
    let content = line.slice(separator + 1, line.len());
    Some(ParsedDiffLine {
        prefix,
        line_num: line.slice(1, separator),
        content,
    })
}

fn find_diff_separator(units: &[u16]) -> Option<usize> {
    let whitespace_end = 1 + units[1..]
        .iter()
        .take_while(|unit| is_js_whitespace_unit(**unit))
        .count();
    let digits_end = whitespace_end
        + units[whitespace_end..]
            .iter()
            .take_while(|unit| (u16::from(b'0')..=u16::from(b'9')).contains(unit))
            .count();
    let separator = if units.get(digits_end).is_some_and(|unit| is_js_whitespace_unit(*unit)) {
        digits_end
    } else if whitespace_end > 1 {
        // Regex backtracking: the last space of the run becomes the separator and the line number is empty.
        whitespace_end - 1
    } else {
        return None;
    };
    Some(separator)
}

fn replace_tabs(text: &JsString) -> JsString {
    text.replace("\t", "   ")
}

fn shared_indentation_length(old_content: &JsString, new_content: &JsString) -> usize {
    leading_whitespace(old_content)
        .units()
        .iter()
        .zip(new_content.units())
        .take_while(|(old, new)| old == new)
        .count()
}

/// Diff raw text so whitespace and tab replacements remain visible as changes.
fn render_intra_line_diff(old_content: &JsString, new_content: &JsString) -> (JsString, JsString) {
    let shared_indent_length = shared_indentation_length(old_content, new_content);
    let shared_indent = replace_tabs(&old_content.slice(0, shared_indent_length));
    let old_text = old_content.slice(shared_indent_length, old_content.len());
    let new_text = new_content.slice(shared_indent_length, new_content.len());
    let word_diff = diff_words_with_space(old_text, new_text);
    let mut removed_line = shared_indent.clone();
    let mut added_line = shared_indent;
    let mut removed_at_start = true;
    let mut added_at_start = true;

    for part in &word_diff {
        if part.removed {
            removed_line.push_str(render_change_part(&part.value, removed_at_start));
            removed_at_start = false;
        } else if part.added {
            added_line.push_str(render_change_part(&part.value, added_at_start));
            added_at_start = false;
        } else {
            let unchanged = replace_tabs(&part.value);
            removed_line.push_str(&unchanged);
            added_line.push_str(&unchanged);
            removed_at_start = false;
            added_at_start = false;
        }
    }

    (removed_line, added_line)
}

fn render_change_part(value: &JsString, at_start: bool) -> JsString {
    let leading = if at_start {
        leading_whitespace(value)
    } else {
        JsString::default()
    };
    let changed = value.slice(leading.len(), value.len());
    let rendered_change = if changed.is_empty() {
        JsString::default()
    } else {
        with_theme(|theme| theme.inverse(replace_tabs(&changed)))
    };
    replace_tabs(&leading) + rendered_change
}

fn leading_whitespace(value: &JsString) -> JsString {
    let end = value
        .units()
        .iter()
        .take_while(|unit| is_js_whitespace_unit(**unit))
        .count();
    value.slice(0, end)
}

/// Render a diff string with colored lines and intra-line change highlighting.
pub fn render_diff(diff_text: &JsString) -> JsString {
    let lines: Vec<JsString> = diff_text.split('\n').collect();
    let mut result: Vec<JsString> = Vec::new();
    let mut index = 0;

    while index < lines.len() {
        let Some(parsed) = parse_diff_line(&lines[index]) else {
            result.push(with_theme(|theme| theme.fg(ThemeColor::ToolDiffContext, &lines[index])));
            index += 1;
            continue;
        };

        if parsed.prefix == u16::from(b'-') {
            let mut removed_lines: Vec<(JsString, JsString)> = Vec::new();
            while index < lines.len() {
                let Some(parsed) = parse_diff_line(&lines[index]) else {
                    break;
                };
                if parsed.prefix != u16::from(b'-') {
                    break;
                }
                removed_lines.push((parsed.line_num, parsed.content));
                index += 1;
            }

            let mut added_lines: Vec<(JsString, JsString)> = Vec::new();
            while index < lines.len() {
                let Some(parsed) = parse_diff_line(&lines[index]) else {
                    break;
                };
                if parsed.prefix != u16::from(b'+') {
                    break;
                }
                added_lines.push((parsed.line_num, parsed.content));
                index += 1;
            }

            if removed_lines.len() == 1 && added_lines.len() == 1 {
                let (removed_line_num, removed_content) = &removed_lines[0];
                let (added_line_num, added_content) = &added_lines[0];
                let (removed_line, added_line) = render_intra_line_diff(removed_content, added_content);
                result.push(with_theme(|theme| {
                    theme.fg(
                        ThemeColor::ToolDiffRemoved,
                        js_format!("-{} {}", removed_line_num, removed_line),
                    )
                }));
                result.push(with_theme(|theme| {
                    theme.fg(
                        ThemeColor::ToolDiffAdded,
                        js_format!("+{} {}", added_line_num, added_line),
                    )
                }));
            } else {
                for (line_num, content) in removed_lines {
                    result.push(with_theme(|theme| {
                        theme.fg(
                            ThemeColor::ToolDiffRemoved,
                            js_format!("-{} {}", line_num, replace_tabs(&content)),
                        )
                    }));
                }
                for (line_num, content) in added_lines {
                    result.push(with_theme(|theme| {
                        theme.fg(
                            ThemeColor::ToolDiffAdded,
                            js_format!("+{} {}", line_num, replace_tabs(&content)),
                        )
                    }));
                }
            }
        } else if parsed.prefix == u16::from(b'+') {
            result.push(with_theme(|theme| {
                theme.fg(
                    ThemeColor::ToolDiffAdded,
                    js_format!("+{} {}", parsed.line_num, replace_tabs(&parsed.content)),
                )
            }));
            index += 1;
        } else {
            result.push(with_theme(|theme| {
                theme.fg(
                    ThemeColor::ToolDiffContext,
                    js_format!(" {} {}", parsed.line_num, replace_tabs(&parsed.content)),
                )
            }));
            index += 1;
        }
    }

    JsString::join(&result, "\n")
}

#[cfg(test)]
mod lossless_tests {
    use super::*;
    use pi_js_compat::js_json::JsString;

    #[test]
    fn distinct_surrogates_are_highlighted_before_terminal_encoding() {
        crate::modes::interactive::theme::init_theme(Some(&JsString::from("dark")), false).unwrap();
        let old = JsString::from_utf16(vec![0x61, 0xd800, 0x62]);
        let new = JsString::from_utf16(vec![0x61, 0xd801, 0x62]);
        let (removed, added) = render_intra_line_diff(&old, &new);
        assert_eq!(
            removed,
            JsString::from("a") + with_theme(|theme| theme.inverse(JsString::from_utf16(vec![0xd800]))) + "b"
        );
        assert_eq!(
            added,
            JsString::from("a") + with_theme(|theme| theme.inverse(JsString::from_utf16(vec![0xd801]))) + "b"
        );
        assert_ne!(added, removed);
    }

    #[test]
    fn paired_surrogate_and_literal_replacement_remain_distinct() {
        crate::modes::interactive::theme::init_theme(Some(&JsString::from("dark")), false).unwrap();
        let input = JsString::from_utf16(vec![45, 49, 32, 0xd83d, 0xde00, 10, 43, 49, 32, 0xfffd]);
        let output = render_diff(&input);
        assert!(output.contains("😀"));
        assert!(output.contains(with_theme(|theme| theme.inverse("�"))));
    }
}
