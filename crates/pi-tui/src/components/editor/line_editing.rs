use super::*;

impl Editor {
    pub(super) fn handle_backspace(&mut self) {
        self.exit_history_browsing();
        self.last_action = None;
        if self.state.cursor_col > 0 {
            self.push_undo_snapshot();
            let line = self.state.lines[self.state.cursor_line].clone();
            let before_cursor = line.slice(0, self.state.cursor_col);
            let graphemes = self.segment_graphemes(&before_cursor);
            let grapheme_length = graphemes.last().map_or(1, |segment| segment.text.len());
            let before = line.slice(0, self.state.cursor_col - grapheme_length);
            let after = line.slice(self.state.cursor_col, line.len());
            self.state.lines[self.state.cursor_line] = before.clone() + &after;
            let col = self.state.cursor_col - grapheme_length;
            self.set_cursor_col(col);
        } else if self.state.cursor_line > 0 {
            self.push_undo_snapshot();
            let current_line = self.state.lines[self.state.cursor_line].clone();
            let previous_line = self.state.lines[self.state.cursor_line - 1].clone();
            self.state.lines[self.state.cursor_line - 1] = previous_line.clone() + &current_line;
            self.state.lines.remove(self.state.cursor_line);
            self.state.cursor_line -= 1;
            self.set_cursor_col(previous_line.len());
        }
        self.emit_change();
        self.update_autocomplete_after_edit();
    }

    pub(super) fn set_cursor_col(&mut self, col: usize) {
        let line = self
            .state
            .lines
            .get(self.state.cursor_line)
            .cloned()
            .unwrap_or_default();
        let segments = self.segment_graphemes(&line);
        self.state.cursor_col = grapheme_start_at(
            segments
                .iter()
                .map(|segment| (segment.index, segment.index + segment.text.len())),
            col,
        );
        self.preferred_visual_col = None;
        self.snapped_from_cursor_col = None;
    }

    pub(super) fn move_to_visual_line(
        &mut self,
        visual_lines: &[VisualLine],
        current_visual_line: usize,
        target_visual_line: usize,
    ) {
        let (Some(current_vl), Some((target_vl, target_text, target_is_last))) = (
            visual_lines.get(current_visual_line),
            self.visual_line_data(visual_lines, target_visual_line),
        ) else {
            return;
        };
        let Some(current_visual_col) = self.current_visual_column(visual_lines, current_vl) else {
            return;
        };
        let Some((_, source_text, source_is_last)) = self.visual_line_data(visual_lines, current_visual_line) else {
            return;
        };
        let source_max_visual_col = max_cursor_column(&source_text, source_is_last);
        let target_max_visual_col = max_cursor_column(&target_text, target_is_last);
        let move_to_visual_col =
            self.compute_vertical_move_column(current_visual_col, source_max_visual_col, target_max_visual_col);
        let Some(logical_line) = self.state.lines.get(target_vl.logical_line).cloned() else {
            return;
        };
        let target_col = target_vl.start_col + slice_by_column(&target_text, 0, move_to_visual_col, true).len();

        self.state.cursor_line = target_vl.logical_line;
        self.state.cursor_col = target_col.min(logical_line.len());
        if visible_width(target_text.slice(0, target_col - target_vl.start_col)) < move_to_visual_col {
            self.preferred_visual_col = Some(move_to_visual_col);
        }
        self.snap_vertical_cursor_to_grapheme(
            visual_lines,
            current_visual_line,
            target_visual_line,
            target_vl,
            &logical_line,
        );
    }

    pub(super) fn visual_line_data<'a>(
        &self,
        visual_lines: &'a [VisualLine],
        index: usize,
    ) -> Option<(&'a VisualLine, JsString, bool)> {
        let visual_line = visual_lines.get(index)?;
        let logical_line = self.state.lines.get(visual_line.logical_line)?;
        let text = logical_line.slice(visual_line.start_col, visual_line.start_col + visual_line.length);
        let is_last = visual_lines
            .get(index + 1)
            .is_none_or(|next| next.logical_line != visual_line.logical_line);
        Some((visual_line, text, is_last))
    }

    pub(super) fn current_visual_column(
        &self,
        visual_lines: &[VisualLine],
        current_visual_line: &VisualLine,
    ) -> Option<usize> {
        let current_cursor_col = self.snapped_from_cursor_col.unwrap_or(self.state.cursor_col);
        let source_index = self.find_visual_line_at(visual_lines, current_visual_line.logical_line, current_cursor_col);
        let (source_visual_line, _, _) = self.visual_line_data(visual_lines, source_index)?;
        let source_line = self.state.lines.get(current_visual_line.logical_line)?;
        let current_visual_col = visible_width(source_line.slice(source_visual_line.start_col, current_cursor_col));
        let cursor_tail = source_line.slice(current_cursor_col, source_line.len());
        let cursor_grapheme_width = self
            .segment_graphemes(&cursor_tail)
            .first()
            .map_or(0, |segment| visible_width(&segment.text));
        let aimed_col = self.preferred_visual_col.filter(|aimed_col| {
            *aimed_col > current_visual_col && *aimed_col < current_visual_col + cursor_grapheme_width
        });
        Some(aimed_col.unwrap_or(current_visual_col))
    }

    pub(super) fn snap_vertical_cursor_to_grapheme(
        &mut self,
        visual_lines: &[VisualLine],
        current_visual_line: usize,
        target_visual_line: usize,
        target_vl: &VisualLine,
        logical_line: &JsString,
    ) {
        let segments = self.segment_graphemes(logical_line);
        for segment in &segments {
            if segment.index > self.state.cursor_col || segment.text.len() <= 1 {
                continue;
            }
            if self.state.cursor_col < segment.index + segment.text.len() {
                let is_continuation = segment.index < target_vl.start_col;
                let is_moving_down = target_visual_line > current_visual_line;
                if is_continuation && is_moving_down {
                    let segment_end = segment.index + segment.text.len();
                    let next = visual_lines[target_visual_line + 1..]
                        .iter()
                        .position(|line| line.logical_line != target_vl.logical_line || line.start_col >= segment_end)
                        .map_or(visual_lines.len(), |offset| target_visual_line + 1 + offset);
                    if next < visual_lines.len() {
                        self.move_to_visual_line(visual_lines, current_visual_line, next);
                    } else {
                        self.set_cursor_col(segment_end);
                    }
                    return;
                }
                self.snapped_from_cursor_col = Some(self.state.cursor_col);
                self.state.cursor_col = segment.index;
                return;
            }
        }
        self.snapped_from_cursor_col = None;
    }

    pub(super) fn compute_vertical_move_column(
        &mut self,
        current_visual_col: usize,
        source_max_visual_col: usize,
        target_max_visual_col: usize,
    ) -> usize {
        let has_preferred = self.preferred_visual_col.is_some();
        let cursor_in_middle = current_visual_col < source_max_visual_col;
        let target_too_short = target_max_visual_col < current_visual_col;

        if !has_preferred || cursor_in_middle {
            if target_too_short {
                self.preferred_visual_col = Some(current_visual_col);
                return target_max_visual_col;
            }
            self.preferred_visual_col = None;
            return current_visual_col;
        }

        let preferred = self.preferred_visual_col.unwrap_or(0);
        let target_cannot_fit_preferred = target_max_visual_col < preferred;
        if target_too_short || target_cannot_fit_preferred {
            return target_max_visual_col;
        }
        self.preferred_visual_col = None;
        preferred
    }

    pub(super) fn move_to_line_start(&mut self) {
        self.last_action = None;
        self.set_cursor_col(0);
    }

    pub(super) fn move_to_line_end(&mut self) {
        self.last_action = None;
        let length = self.state.lines[self.state.cursor_line].len();
        self.set_cursor_col(length);
    }

    pub(super) fn delete_to_start_of_line(&mut self) {
        self.exit_history_browsing();
        let current_line = self.state.lines[self.state.cursor_line].clone();
        if self.state.cursor_col > 0 {
            self.push_undo_snapshot();
            let deleted = current_line.slice(0, self.state.cursor_col).clone();
            self.kill_ring
                .push(&deleted, true, self.last_action == Some(LastAction::Kill));
            self.last_action = Some(LastAction::Kill);
            self.state.lines[self.state.cursor_line] =
                current_line.slice(self.state.cursor_col, current_line.len()).clone();
            self.set_cursor_col(0);
        } else if self.state.cursor_line > 0 {
            self.push_undo_snapshot();
            self.kill_ring
                .push(&JsString::from("\n"), true, self.last_action == Some(LastAction::Kill));
            self.last_action = Some(LastAction::Kill);
            let previous_line = self.state.lines[self.state.cursor_line - 1].clone();
            self.state.lines[self.state.cursor_line - 1] = previous_line.clone() + &current_line;
            self.state.lines.remove(self.state.cursor_line);
            self.state.cursor_line -= 1;
            self.set_cursor_col(previous_line.len());
        }
        self.notify_text_changed();
    }

    pub(super) fn delete_to_end_of_line(&mut self) {
        self.exit_history_browsing();
        let current_line = self.state.lines[self.state.cursor_line].clone();
        if self.state.cursor_col < current_line.len() {
            self.push_undo_snapshot();
            let deleted = current_line.slice(self.state.cursor_col, current_line.len()).clone();
            self.kill_ring
                .push(&deleted, false, self.last_action == Some(LastAction::Kill));
            self.last_action = Some(LastAction::Kill);
            self.state.lines[self.state.cursor_line] = current_line.slice(0, self.state.cursor_col).clone();
        } else if self.state.cursor_line + 1 < self.state.lines.len() {
            self.push_undo_snapshot();
            self.kill_ring
                .push(&JsString::from("\n"), false, self.last_action == Some(LastAction::Kill));
            self.last_action = Some(LastAction::Kill);
            let next_line = self.state.lines[self.state.cursor_line + 1].clone();
            self.state.lines[self.state.cursor_line] = current_line.clone() + &next_line;
            self.state.lines.remove(self.state.cursor_line + 1);
        }
        self.set_cursor_col(self.state.cursor_col);
        self.notify_text_changed();
    }

    pub(super) fn delete_word_backwards(&mut self) {
        self.exit_history_browsing();
        let current_line = self.state.lines[self.state.cursor_line].clone();
        if self.state.cursor_col == 0 {
            if self.state.cursor_line > 0 {
                self.push_undo_snapshot();
                self.kill_ring
                    .push(&JsString::from("\n"), true, self.last_action == Some(LastAction::Kill));
                self.last_action = Some(LastAction::Kill);
                let previous_line = self.state.lines[self.state.cursor_line - 1].clone();
                self.state.lines[self.state.cursor_line - 1] = previous_line.clone() + &current_line;
                self.state.lines.remove(self.state.cursor_line);
                self.state.cursor_line -= 1;
                self.set_cursor_col(previous_line.len());
            }
        } else {
            self.push_undo_snapshot();
            let was_kill = self.last_action == Some(LastAction::Kill);
            let old_cursor_col = self.state.cursor_col;
            self.move_word_backwards();
            let delete_from = self.state.cursor_col;
            self.set_cursor_col(old_cursor_col);
            let deleted = current_line.slice(delete_from, self.state.cursor_col).clone();
            self.kill_ring.push(&deleted, true, was_kill);
            self.last_action = Some(LastAction::Kill);
            self.state.lines[self.state.cursor_line] =
                current_line.slice(0, delete_from) + current_line.slice(self.state.cursor_col, current_line.len());
            self.set_cursor_col(delete_from);
        }
        self.notify_text_changed();
    }

    pub(super) fn delete_word_forward(&mut self) {
        self.exit_history_browsing();
        let current_line = self.state.lines[self.state.cursor_line].clone();
        if self.state.cursor_col >= current_line.len() {
            if self.state.cursor_line + 1 < self.state.lines.len() {
                self.push_undo_snapshot();
                self.kill_ring
                    .push(&JsString::from("\n"), false, self.last_action == Some(LastAction::Kill));
                self.last_action = Some(LastAction::Kill);
                let next_line = self.state.lines[self.state.cursor_line + 1].clone();
                self.state.lines[self.state.cursor_line] = current_line.clone() + &next_line;
                self.state.lines.remove(self.state.cursor_line + 1);
            }
        } else {
            self.push_undo_snapshot();
            let was_kill = self.last_action == Some(LastAction::Kill);
            let old_cursor_col = self.state.cursor_col;
            self.move_word_forwards();
            let delete_to = self.state.cursor_col;
            self.set_cursor_col(old_cursor_col);
            let deleted = current_line.slice(self.state.cursor_col, delete_to).clone();
            self.kill_ring.push(&deleted, false, was_kill);
            self.last_action = Some(LastAction::Kill);
            self.state.lines[self.state.cursor_line] =
                current_line.slice(0, self.state.cursor_col) + current_line.slice(delete_to, current_line.len());
        }
        self.set_cursor_col(self.state.cursor_col);
        self.notify_text_changed();
    }

    pub(super) fn handle_forward_delete(&mut self) {
        self.exit_history_browsing();
        self.last_action = None;
        let current_line = self.state.lines[self.state.cursor_line].clone();
        if self.state.cursor_col < current_line.len() {
            self.push_undo_snapshot();
            let after_cursor = current_line.slice(self.state.cursor_col, current_line.len());
            let graphemes = self.segment_graphemes(&after_cursor);
            let grapheme_length = graphemes.first().map_or(1, |segment| segment.text.len());
            let before = current_line.slice(0, self.state.cursor_col);
            let after = current_line.slice(self.state.cursor_col + grapheme_length, current_line.len());
            self.state.lines[self.state.cursor_line] = before.clone() + &after;
        } else if self.state.cursor_line + 1 < self.state.lines.len() {
            self.push_undo_snapshot();
            let next_line = self.state.lines[self.state.cursor_line + 1].clone();
            self.state.lines[self.state.cursor_line] = current_line.clone() + &next_line;
            self.state.lines.remove(self.state.cursor_line + 1);
        }
        self.set_cursor_col(self.state.cursor_col);
        self.emit_change();
        self.update_autocomplete_after_edit();
    }
}
