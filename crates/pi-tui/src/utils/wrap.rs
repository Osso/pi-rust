//! ANSI-aware word wrapping: tokenizing, line splitting and breaking words longer than the width.

use super::*;

fn is_whitespace_token(token: &JsString) -> bool {
    let mut index = 0;
    while index < token.len() {
        if let Some(ansi) = ansi_code_at(token, index) {
            index += ansi.length;
        } else {
            if !pi_js_compat::string::is_js_whitespace_unit(token.units()[index]) {
                return false;
            }
            index += 1;
        }
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Space,
    Word,
    Cjk,
}

impl TokenKind {
    fn from_grapheme(units: &[u16]) -> Self {
        if units == [u16::from(b' ')] {
            Self::Space
        } else if char::decode_utf16(units.iter().copied())
            .filter_map(Result::ok)
            .any(is_cjk_break)
        {
            Self::Cjk
        } else {
            Self::Word
        }
    }
}

fn split_into_tokens_with_ansi(text: &JsString) -> Vec<JsString> {
    let mut tokens = Vec::new();
    let mut token_start = 0;
    let mut previous_end = 0;
    let mut previous_kind = None;
    let mut index = 0;

    while index < text.len() {
        if let Some(ansi) = ansi_code_at(text, index) {
            index += ansi.length;
            continue;
        }

        let end = text_run_end(text.units(), index);
        let units = &text.units()[index..end];
        for (start, stop) in grapheme_ranges(units) {
            let kind = TokenKind::from_grapheme(&units[start..stop]);
            if previous_kind.is_some_and(|previous| previous != kind || kind == TokenKind::Cjk) {
                // Intervening ANSI codes belong to the following token.
                tokens.push(text.slice(token_start, previous_end));
                token_start = previous_end;
            }
            previous_kind = Some(kind);
            previous_end = index + stop;
        }
        index = end;
    }
    if token_start < text.len() {
        tokens.push(text.slice(token_start, text.len()));
    }
    tokens
}

/// Wrap text with ANSI codes preserved. Performs word wrapping only; lines are
/// not padded and carry no background colors.
pub fn wrap_text_with_ansi(text: impl Into<JsString>, width: usize) -> Vec<JsString> {
    wrap_text_with_ansi_signed(text, width as i128)
}

/// Source component arithmetic can produce a negative content width from a
/// valid terminal width. Preserve it instead of clamping before wrapping.
pub(crate) fn wrap_text_with_ansi_signed(text: impl Into<JsString>, width: i128) -> Vec<JsString> {
    let text = &text.into();
    if text.is_empty() {
        return vec![JsString::default()];
    }

    let input_lines = split_lines(text);
    let mut result = Vec::new();
    let mut tracker = AnsiCodeTracker::default();

    for (index, input_line) in input_lines.iter().enumerate() {
        let prefix = if result.is_empty() {
            JsString::default()
        } else {
            tracker.get_active_codes()
        };
        let mut wrapped_lines = wrap_single_line(&(prefix + input_line), width);
        update_tracker_from_text(input_line, &mut tracker);
        if index + 1 < input_lines.len()
            && let Some(last_line) = wrapped_lines.last_mut()
        {
            last_line.push_str(tracker.get_line_end_reset());
        }
        result.extend(wrapped_lines);
    }

    if result.is_empty() {
        vec![JsString::default()]
    } else {
        result
    }
}

fn split_lines(text: &JsString) -> Vec<JsString> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < text.len() {
        if matches!(text.units()[index], 0x000a | 0x000d) {
            lines.push(text.slice(start, index));
            index += if text.units()[index] == 0x000d && text.units().get(index + 1) == Some(&0x000a) {
                2
            } else {
                1
            };
            start = index;
        } else {
            index += 1;
        }
    }
    lines.push(text.slice(start, text.len()));
    lines
}

fn wrap_single_line(line: &JsString, width: i128) -> Vec<JsString> {
    if line.is_empty() {
        return vec![JsString::default()];
    }

    if visible_width(line) as i128 <= width {
        return vec![line.clone()];
    }

    let mut wrapped = Vec::new();
    let mut tracker = AnsiCodeTracker::default();
    let tokens = split_into_tokens_with_ansi(line);
    let mut current_line = JsString::default();
    let mut current_visible_length = 0;

    for token in tokens {
        let token_visible_length = visible_width(&token);
        let is_whitespace = is_whitespace_token(&token);

        if token_visible_length as i128 > width && !is_whitespace {
            // Leading indentation stays in front of the broken word instead of becoming a blank row.
            let indentation_only = is_whitespace_token(&current_line) && (current_visible_length as i128) < width;
            if current_visible_length > 0 && !indentation_only {
                let line_to_wrap = current_line.trim_end() + tracker.get_line_end_reset();
                wrapped.push(line_to_wrap);
                current_line = tracker.get_active_codes();
            }

            let mut broken = break_long_word(&token, width, &mut tracker, &std::mem::take(&mut current_line));
            current_line = broken.pop().unwrap_or_default();
            wrapped.extend(broken);
            current_visible_length = visible_width(&current_line);
            continue;
        }

        let total_needed = current_visible_length + token_visible_length;
        if total_needed as i128 > width && current_visible_length > 0 {
            let dropped_codes = if is_whitespace {
                extract_ansi_codes(&token)
            } else {
                JsString::default()
            };
            if is_whitespace {
                update_tracker_from_text(&token, &mut tracker);
            }
            let line_to_wrap = current_line.trim_end() + dropped_codes + tracker.get_line_end_reset();
            wrapped.push(line_to_wrap);
            if is_whitespace {
                current_line = tracker.get_active_codes();
                current_visible_length = 0;
                continue;
            }
            current_line = tracker.get_active_codes() + &token;
            current_visible_length = token_visible_length;
        } else if is_whitespace && total_needed as i128 > width && token.contains("\x1b") {
            current_line.push_str(extract_ansi_codes(&token));
        } else {
            current_line.push_str(&token);
            current_visible_length += token_visible_length;
        }

        update_tracker_from_text(&token, &mut tracker);
    }

    if !current_line.is_empty() {
        wrapped.push(current_line);
    }

    if wrapped.is_empty() {
        vec![JsString::default()]
    } else {
        wrapped.iter().map(JsString::trim_end).collect()
    }
}

fn break_long_word(word: &JsString, width: i128, tracker: &mut AnsiCodeTracker, prefix: &JsString) -> Vec<JsString> {
    let mut lines: Vec<JsString> = Vec::new();
    let mut current_line = prefix.units().to_vec();
    let mut current_width = visible_width(prefix);

    let mut index = 0;
    while index < word.len() {
        if let Some(ansi) = ansi_code_at(word, index) {
            tracker.process(&ansi.code);
            current_line.extend_from_slice(ansi.code.units());
            index += ansi.length;
            continue;
        }
        let end = text_run_end(word.units(), index);
        let units = &word.units()[index..end];
        for (start, stop) in grapheme_ranges(units) {
            let columns = grapheme_width(&units[start..stop]);
            if columns as i128 > width {
                continue;
            }
            if (current_width + columns) as i128 > width {
                current_line.extend_from_slice(tracker.get_line_end_reset().units());
                lines.push(JsString::from_utf16(std::mem::take(&mut current_line)));
                current_line.extend_from_slice(tracker.get_active_codes().units());
                current_width = 0;
            }
            current_line.extend_from_slice(&units[start..stop]);
            current_width += columns;
        }
        index = end;
    }

    if !current_line.is_empty() {
        lines.push(JsString::from_utf16(current_line));
    }
    if lines.is_empty() {
        vec![JsString::default()]
    } else {
        lines
    }
}

// `width` is the wrap limit; grapheme widths are tracked separately.
