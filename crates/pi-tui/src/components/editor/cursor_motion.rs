use super::*;

impl Editor {
    pub(super) fn build_visual_line_map(&self, width: usize) -> Vec<VisualLine> {
        let mut visual_lines = Vec::new();
        for (index, line) in self.state.lines.iter().enumerate() {
            let line_visible_width = visible_width(line);
            if line.is_empty() {
                visual_lines.push(VisualLine {
                    logical_line: index,
                    start_col: 0,
                    length: 0,
                });
            } else if line_visible_width <= width {
                visual_lines.push(VisualLine {
                    logical_line: index,
                    start_col: 0,
                    length: line.len(),
                });
            } else {
                let segments = self.segment_graphemes(line);
                for chunk in wrap_overflowing_line(line, width, Some(&segments)) {
                    visual_lines.push(VisualLine {
                        logical_line: index,
                        start_col: chunk.start_index,
                        length: chunk.end_index - chunk.start_index,
                    });
                }
            }
        }
        visual_lines
    }

    pub(super) fn find_visual_line_at(&self, visual_lines: &[VisualLine], line: usize, col: usize) -> usize {
        for (index, visual_line) in visual_lines.iter().enumerate() {
            if visual_line.logical_line != line {
                continue;
            }
            let offset = col.saturating_sub(visual_line.start_col);
            let is_last_segment =
                index + 1 == visual_lines.len() || visual_lines[index + 1].logical_line != visual_line.logical_line;
            if col >= visual_line.start_col
                && (offset < visual_line.length || (is_last_segment && offset == visual_line.length))
            {
                return index;
            }
        }
        visual_lines.len().saturating_sub(1)
    }

    pub(super) fn find_current_visual_line(&self, visual_lines: &[VisualLine]) -> usize {
        self.find_visual_line_at(visual_lines, self.state.cursor_line, self.state.cursor_col)
    }

    pub(super) fn move_cursor(&mut self, delta_line: isize, delta_col: isize) {
        self.last_action = None;
        let visual_lines = self.build_visual_line_map(self.last_width);
        let current_visual_line = self.find_current_visual_line(&visual_lines);

        if delta_line != 0 {
            let target = current_visual_line as isize + delta_line;
            if target >= 0 && (target as usize) < visual_lines.len() {
                self.move_to_visual_line(&visual_lines, current_visual_line, target as usize);
            }
        }

        if delta_col != 0 {
            let current_line = self.state.lines[self.state.cursor_line].clone();
            if delta_col > 0 {
                if self.state.cursor_col < current_line.len() {
                    let after = current_line.slice(self.state.cursor_col, current_line.len());
                    let graphemes = self.segment_graphemes(&after);
                    let length = graphemes.first().map_or(1, |segment| segment.text.len());
                    let col = self.state.cursor_col + length;
                    self.set_cursor_col(col);
                } else if self.state.cursor_line + 1 < self.state.lines.len() {
                    self.state.cursor_line += 1;
                    self.set_cursor_col(0);
                } else if let Some(current_vl) = visual_lines.get(current_visual_line) {
                    self.preferred_visual_col = Some(visible_width(
                        current_line.slice(current_vl.start_col, self.state.cursor_col),
                    ));
                }
            } else if self.state.cursor_col > 0 {
                let before = current_line.slice(0, self.state.cursor_col);
                let graphemes = self.segment_graphemes(&before);
                let length = graphemes.last().map_or(1, |segment| segment.text.len());
                let col = self.state.cursor_col - length;
                self.set_cursor_col(col);
            } else if self.state.cursor_line > 0 {
                self.state.cursor_line -= 1;
                let length = self.state.lines[self.state.cursor_line].len();
                self.set_cursor_col(length);
            }
        }

        self.refresh_stale_autocomplete();
    }

    pub(super) fn page_scroll(&mut self, direction: isize) {
        self.last_action = None;
        let page_size = 5.max(self.tui.terminal_rows() * 3 / 10);
        let visual_lines = self.build_visual_line_map(self.last_width);
        let current_visual_line = self.find_current_visual_line(&visual_lines);
        let target = (current_visual_line as isize + direction * page_size as isize)
            .clamp(0, visual_lines.len().saturating_sub(1) as isize) as usize;
        self.move_to_visual_line(&visual_lines, current_visual_line, target);
        self.refresh_stale_autocomplete();
    }

    pub(super) fn move_word_backwards(&mut self) {
        self.last_action = None;
        let current_line = self.state.lines[self.state.cursor_line].clone();
        if self.state.cursor_col == 0 {
            if self.state.cursor_line > 0 {
                self.state.cursor_line -= 1;
                let length = self.state.lines[self.state.cursor_line].len();
                self.set_cursor_col(length);
            }
            return;
        }
        let cursor = self.state.cursor_col;
        let col = {
            let segment = |text: &JsString| self.word_segments(text);
            let options = WordNavigationOptions {
                segment: Some(&segment),
                is_atomic_segment: Some(&is_paste_marker),
            };
            find_word_backward(&current_line, cursor, Some(&options))
        };
        self.set_cursor_col(col);
    }

    pub(super) fn move_word_forwards(&mut self) {
        self.last_action = None;
        let current_line = self.state.lines[self.state.cursor_line].clone();
        if self.state.cursor_col >= current_line.len() {
            if self.state.cursor_line + 1 < self.state.lines.len() {
                self.state.cursor_line += 1;
                self.set_cursor_col(0);
            }
            return;
        }
        let cursor = self.state.cursor_col;
        let col = {
            let segment = |text: &JsString| self.word_segments(text);
            let options = WordNavigationOptions {
                segment: Some(&segment),
                is_atomic_segment: Some(&is_paste_marker),
            };
            find_word_forward(&current_line, cursor, Some(&options))
        };
        self.set_cursor_col(col);
    }
}
