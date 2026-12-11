//! ANSI-aware word wrapping: tokenizing, line splitting and breaking words longer than the width.

use super::*;
use pi_js_compat::unicode::{CARRIAGE_RETURN, LINE_FEED};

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
        if matches!(text.units()[index], LINE_FEED | CARRIAGE_RETURN) {
            lines.push(text.slice(start, index));
            index += if text.units()[index] == CARRIAGE_RETURN && text.units().get(index + 1) == Some(&LINE_FEED) {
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

    let mut wrapper = LineWrapper {
        width,
        ..LineWrapper::default()
    };
    for token in split_into_tokens_with_ansi(line) {
        wrapper.push_token(&token);
    }
    wrapper.into_lines()
}

#[derive(Default)]
struct LineWrapper {
    width: i128,
    wrapped: Vec<JsString>,
    tracker: AnsiCodeTracker,
    current_line: JsString,
    current_width: usize,
}

impl LineWrapper {
    fn push_token(&mut self, token: &JsString) {
        let token_width = visible_width(token);
        let is_whitespace = is_whitespace_token(token);
        if token_width as i128 > self.width && !is_whitespace {
            self.push_long_word(token);
            return;
        }
        let total_needed = self.current_width + token_width;
        let overflows = total_needed as i128 > self.width;
        if overflows && self.current_width > 0 {
            self.wrap_before_token(token, token_width, is_whitespace);
            return;
        }
        if is_whitespace && overflows && token.contains("\x1b") {
            self.current_line.push_str(extract_ansi_codes(token));
        } else {
            self.current_line.push_str(token);
            self.current_width += token_width;
        }
        update_tracker_from_text(token, &mut self.tracker);
    }

    fn push_long_word(&mut self, word: &JsString) {
        // Keep leading indentation in front of the broken word instead of emitting a blank row.
        let indentation_only = is_whitespace_token(&self.current_line) && (self.current_width as i128) < self.width;
        if self.current_width > 0 && !indentation_only {
            self.wrapped
                .push(self.current_line.trim_end() + self.tracker.get_line_end_reset());
            self.current_line = self.tracker.get_active_codes();
        }
        let mut broken = break_long_word(
            word,
            self.width,
            &mut self.tracker,
            &std::mem::take(&mut self.current_line),
        );
        self.current_line = broken.pop().unwrap_or_default();
        self.wrapped.extend(broken);
        self.current_width = visible_width(&self.current_line);
    }

    fn wrap_before_token(&mut self, token: &JsString, token_width: usize, is_whitespace: bool) {
        let dropped_codes = if is_whitespace {
            let codes = extract_ansi_codes(token);
            update_tracker_from_text(token, &mut self.tracker);
            codes
        } else {
            JsString::default()
        };
        self.wrapped
            .push(self.current_line.trim_end() + dropped_codes + self.tracker.get_line_end_reset());
        self.current_line = self.tracker.get_active_codes();
        self.current_width = 0;
        if !is_whitespace {
            self.current_line.push_str(token);
            self.current_width = token_width;
            update_tracker_from_text(token, &mut self.tracker);
        }
    }

    fn into_lines(mut self) -> Vec<JsString> {
        if !self.current_line.is_empty() {
            self.wrapped.push(self.current_line);
        }
        if self.wrapped.is_empty() {
            vec![JsString::default()]
        } else {
            self.wrapped.iter().map(JsString::trim_end).collect()
        }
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
