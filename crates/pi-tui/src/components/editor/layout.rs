use super::*;

impl Editor {
    pub(super) fn scroll_layout_to_cursor(&mut self, layout_lines: &[LayoutLine]) -> usize {
        let terminal_rows = self.tui.terminal_rows();
        let max_visible_lines = 5.max(terminal_rows * 3 / 10);
        let cursor_line_index = layout_lines
            .iter()
            .position(|line| line.cursor_pos.is_some())
            .unwrap_or(0);
        self.scroll_offset = scroll_to_show_line(
            self.scroll_offset,
            cursor_line_index,
            max_visible_lines,
            layout_lines.len(),
        );

        (self.scroll_offset + max_visible_lines).min(layout_lines.len())
    }

    pub(super) fn append_layout_rows(
        &self,
        result: &mut Vec<JsString>,
        visible_lines: &[LayoutLine],
        editor_content_width: usize,
        prompt_prefix_width: usize,
        padding_x: usize,
    ) -> Option<(i64, i64)> {
        let mut prompt_position = None;
        let left_padding = " ".repeat(padding_x);
        let right_padding = left_padding.clone();
        let emit_cursor_marker = self.focused;
        for (index, layout_line) in visible_lines.iter().enumerate() {
            let (display_text, line_visible_width, cursor_in_padding) =
                self.render_layout_line(layout_line, editor_content_width, padding_x, emit_cursor_marker);
            let padding = " ".repeat(editor_content_width.saturating_sub(line_visible_width));
            let line_right_padding = if cursor_in_padding {
                &right_padding[1..]
            } else {
                &right_padding
            };
            let (prompt_text, position) =
                self.render_prompt_for_line(prompt_prefix_width, padding_x, index, result.len());
            if position.is_some() {
                prompt_position = position;
            }
            result.push(JsString::from(&left_padding) + prompt_text + display_text + &padding + line_right_padding);
        }

        prompt_position
    }

    pub(super) fn layout_text(&self, content_width: usize) -> Vec<LayoutLine> {
        let mut layout_lines = Vec::new();
        if self.state.lines.is_empty() || (self.state.lines.len() == 1 && self.state.lines[0].is_empty()) {
            layout_lines.push(LayoutLine {
                text: JsString::default(),
                cursor_pos: Some(0),
            });
            return layout_lines;
        }
        for (index, line) in self.state.lines.iter().enumerate() {
            let is_current_line = index == self.state.cursor_line;
            if visible_width(line) <= content_width {
                layout_lines.push(LayoutLine {
                    text: line.clone(),
                    cursor_pos: is_current_line.then_some(self.state.cursor_col),
                });
                continue;
            }
            let segments = self.segment_graphemes(line);
            let chunks = wrap_overflowing_line(line, content_width, Some(&segments));
            let chunk_count = chunks.len();
            for (index, chunk) in chunks.into_iter().enumerate() {
                let cursor_pos = if is_current_line {
                    chunk.cursor_offset(self.state.cursor_col, index + 1 == chunk_count)
                } else {
                    None
                };
                layout_lines.push(LayoutLine {
                    text: chunk.text,
                    cursor_pos,
                });
            }
        }
        layout_lines
    }

    pub(super) fn render_layout_line(
        &self,
        layout_line: &LayoutLine,
        editor_content_width: usize,
        padding_x: usize,
        emit_cursor_marker: bool,
    ) -> (JsString, usize, bool) {
        let mut display_text = layout_line.text.clone();
        let mut line_visible_width = visible_width(&layout_line.text);
        let mut cursor_in_padding = false;
        if let Some(cursor_pos) = layout_line.cursor_pos {
            let before = display_text.slice(0, cursor_pos);
            let after = display_text.slice(cursor_pos, display_text.len());
            let marker = if emit_cursor_marker { CURSOR_MARKER } else { "" };
            if !after.is_empty() {
                let graphemes = self.segment_graphemes(&after);
                let first = graphemes
                    .first()
                    .map(|segment| segment.text.clone())
                    .unwrap_or_default();
                let rest = after.slice(first.len(), after.len());
                let cursor = JsString::from("\x1b[7m") + &first + "\x1b[0m";
                display_text = before + marker + cursor + &rest;
            } else {
                let cursor = "\x1b[7m \x1b[0m";
                display_text = before + marker + cursor;
                line_visible_width += 1;
                if line_visible_width > editor_content_width && padding_x > 0 {
                    cursor_in_padding = true;
                }
            }
        }
        (display_text, line_visible_width, cursor_in_padding)
    }
    /// Top or bottom border; it names the number of hidden lines when some are scrolled off.
    pub(super) fn scroll_border(
        &self,
        horizontal: &JsString,
        arrow: &str,
        hidden_lines: usize,
        width: usize,
    ) -> JsString {
        if hidden_lines > 0 {
            (self.border_color)(&create_scroll_border(arrow, hidden_lines, width))
        } else {
            repeat(horizontal, width)
        }
    }

    /// The open autocomplete list, aligned under the text column.
    pub(super) fn render_autocomplete_rows(
        &mut self,
        editor_content_width: usize,
        prompt_prefix_width: usize,
        padding_x: usize,
    ) -> Vec<JsString> {
        let (Some(_), Some(list)) = (self.autocomplete_state, self.autocomplete_list.as_mut()) else {
            return Vec::new();
        };
        let padding = " ".repeat(padding_x);
        let prompt_prefix_padding = " ".repeat(prompt_prefix_width);
        list.render(editor_content_width)
            .into_iter()
            .map(|line| {
                let line_padding = " ".repeat(editor_content_width.saturating_sub(visible_width(&line)));
                JsString::from(&padding) + &prompt_prefix_padding + line + &line_padding + &padding
            })
            .collect()
    }
}

/// Scrolls just enough to keep `cursor_line` visible, never past the last full page.
fn scroll_to_show_line(offset: usize, cursor_line: usize, visible_lines: usize, total_lines: usize) -> usize {
    let offset = if cursor_line < offset {
        cursor_line
    } else if cursor_line >= offset + visible_lines {
        cursor_line + 1 - visible_lines
    } else {
        offset
    };
    offset.min(total_lines.saturating_sub(visible_lines))
}
fn create_scroll_border(direction: &str, hidden_line_count: usize, width: usize) -> JsString {
    let indicator = JsString::from("─── ") + direction + " " + hidden_line_count.to_string() + " more ";
    let indicator_width = visible_width(&indicator);
    if indicator_width > width {
        return truncate_to_width(&indicator, width);
    }
    indicator + &"─".repeat(width.saturating_sub(indicator_width))
}
