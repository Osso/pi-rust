//! Ported from `packages/tui/src/components/text.ts`.
//!
//! Multi-line text with word wrapping, padding, and optional background styling.
//! Cache the last width and rendered lines. Setters handle cache invalidation.

use pi_js_compat::js_json::JsString;
use pi_js_compat::string::is_js_whitespace_unit;
use std::rc::Rc;

use super::padded_lines::render_padded_lines;
use crate::tui::Component;
use crate::utils::{apply_background_to_line, visible_width, wrap_text_with_ansi};

/// Terminal styling callback (`(text) => text`).
pub type StyleFn = Rc<dyn Fn(&JsString) -> JsString>;

pub struct Text {
    text: JsString,
    padding_x: usize,
    padding_y: usize,
    custom_bg_fn: Option<StyleFn>,
    cache: Option<(usize, Vec<JsString>)>,
}

impl Default for Text {
    fn default() -> Self {
        Self::new("", 1, 1)
    }
}

impl Text {
    pub fn new(text: impl Into<JsString>, padding_x: usize, padding_y: usize) -> Self {
        Self {
            text: text.into(),
            padding_x,
            padding_y,
            custom_bg_fn: None,
            cache: None,
        }
    }

    pub fn with_background(
        text: impl Into<JsString>,
        padding_x: usize,
        padding_y: usize,
        custom_bg_fn: StyleFn,
    ) -> Self {
        Self {
            custom_bg_fn: Some(custom_bg_fn),
            ..Self::new(text, padding_x, padding_y)
        }
    }

    pub fn text(&self) -> &JsString {
        &self.text
    }

    pub fn set_text(&mut self, text: impl Into<JsString>) {
        self.text = text.into();
        self.invalidate();
    }

    pub fn set_padding(&mut self, padding_x: usize, padding_y: usize) {
        if self.padding_x == padding_x && self.padding_y == padding_y {
            return;
        }
        self.padding_x = padding_x;
        self.padding_y = padding_y;
        self.invalidate();
    }

    pub fn set_custom_bg_fn(&mut self, custom_bg_fn: Option<StyleFn>) {
        self.custom_bg_fn = custom_bg_fn;
        self.invalidate();
    }

    fn pad_to_width(&self, line: &JsString, width: usize) -> JsString {
        match &self.custom_bg_fn {
            Some(bg_fn) => apply_background_to_line(line, width, |text| bg_fn(text)),
            None => {
                let padding_needed = width.saturating_sub(visible_width(line));
                line.clone() + " ".repeat(padding_needed)
            }
        }
    }

    fn build_lines(&self, width: usize) -> Vec<JsString> {
        let normalized_text = self.text.replace("\t", "   ");
        let padded = render_padded_lines(width, self.padding_x, |columns| {
            wrap_text_with_ansi(&normalized_text, columns)
        });
        let content_lines: Vec<JsString> = padded
            .lines
            .into_iter()
            .map(|line| self.pad_to_width(&(padded.left_margin.clone() + line + &padded.right_margin), width))
            .collect();

        let empty_line = " ".repeat(width);
        let empty_lines: Vec<JsString> = (0..self.padding_y)
            .map(|_| self.pad_to_width(&JsString::from(&empty_line), width))
            .collect();

        let mut result = Vec::with_capacity(empty_lines.len() * 2 + content_lines.len());
        result.extend(empty_lines.iter().cloned());
        result.extend(content_lines);
        result.extend(empty_lines);
        result
    }
}

impl Component for Text {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        if let Some((cached_width, lines)) = &self.cache
            && *cached_width == width
        {
            return lines.clone();
        }

        if self.text.encode_utf16().all(is_js_whitespace_unit) {
            self.cache = Some((width, Vec::new()));
            return Vec::new();
        }

        let result = self.build_lines(width);
        self.cache = Some((width, result.clone()));
        if result.is_empty() {
            vec![JsString::default()]
        } else {
            result
        }
    }

    fn invalidate(&mut self) {
        self.cache = None;
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}
