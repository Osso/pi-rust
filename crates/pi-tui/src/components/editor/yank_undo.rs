use super::*;

impl Editor {
    pub(super) fn yank(&mut self) {
        if self.kill_ring.is_empty() {
            return;
        }
        self.push_undo_snapshot();
        let text = self.kill_ring.peek().cloned().unwrap_or_default();
        self.insert_yanked_text(&text);
        self.last_action = Some(LastAction::Yank);
    }

    pub(super) fn yank_pop(&mut self) {
        if self.last_action != Some(LastAction::Yank) || self.kill_ring.len() <= 1 {
            return;
        }
        self.push_undo_snapshot();
        self.delete_yanked_text();
        self.kill_ring.rotate();
        let text = self.kill_ring.peek().cloned().unwrap_or_default();
        self.insert_yanked_text(&text);
        self.last_action = Some(LastAction::Yank);
    }

    pub(super) fn insert_yanked_text(&mut self, text: &JsString) {
        self.exit_history_browsing();
        let lines: Vec<JsString> = text.split('\n').collect();
        if lines.len() == 1 {
            let current_line = self.state.lines[self.state.cursor_line].clone();
            let before = current_line.slice(0, self.state.cursor_col);
            let after = current_line.slice(self.state.cursor_col, current_line.len());
            self.state.lines[self.state.cursor_line] = before + text + &after;
            self.yank_end_col = self.state.cursor_col + text.len();
            self.set_cursor_col(self.yank_end_col);
        } else {
            let current_line = self.state.lines[self.state.cursor_line].clone();
            let before = current_line.slice(0, self.state.cursor_col);
            let after = current_line.slice(self.state.cursor_col, current_line.len());
            self.state.lines[self.state.cursor_line] = before + &lines[0];
            for (offset, line) in lines[1..lines.len() - 1].iter().enumerate() {
                self.state
                    .lines
                    .insert(self.state.cursor_line + 1 + offset, (*line).clone());
            }
            let last_line_index = self.state.cursor_line + lines.len() - 1;
            let last = &lines[lines.len() - 1];
            self.state.lines.insert(last_line_index, last.clone() + &after);
            self.state.cursor_line = last_line_index;
            self.yank_end_col = last.len();
            self.set_cursor_col(self.yank_end_col);
        }
        self.notify_text_changed();
    }

    pub(super) fn delete_yanked_text(&mut self) {
        let Some(yanked_text) = self.kill_ring.peek().cloned() else {
            return;
        };
        let yank_lines: Vec<JsString> = yanked_text.split('\n').collect();
        if yank_lines.len() == 1 {
            let current_line = self.state.lines[self.state.cursor_line].clone();
            let start_col = self.yank_end_col - yanked_text.len();
            let before = current_line.slice(0, start_col);
            let after = current_line.slice(self.yank_end_col, current_line.len());
            self.state.lines[self.state.cursor_line] = before + &after;
            self.set_cursor_col(start_col);
        } else {
            let start_line = self.state.cursor_line - (yank_lines.len() - 1);
            let start_col = self.state.lines[start_line].len() - yank_lines[0].len();
            let after_cursor = self.state.lines[self.state.cursor_line]
                .slice(self.yank_end_col, self.state.lines[self.state.cursor_line].len());
            let before_yank = self.state.lines[start_line].slice(0, start_col);
            self.state
                .lines
                .splice(start_line..start_line + yank_lines.len(), [before_yank + &after_cursor]);
            self.state.cursor_line = start_line;
            self.set_cursor_col(start_col);
        }
        self.notify_text_changed();
    }

    pub(super) fn push_undo_snapshot(&mut self) {
        self.undo_stack.push(&self.state);
    }

    pub(super) fn undo(&mut self) {
        self.exit_history_browsing();
        let Some(snapshot) = self.undo_stack.pop() else {
            return;
        };
        self.state = snapshot;
        self.last_action = None;
        self.preferred_visual_col = None;
        self.snapped_from_cursor_col = None;
        self.notify_text_changed();
    }

    pub(super) fn jump_to_char(&mut self, character: &JsString, mode: JumpMode) {
        self.last_action = None;
        let forward = mode == JumpMode::Forward;
        let lines = self.state.lines.clone();
        let mut line_index = self.state.cursor_line as isize;
        let end = if forward { lines.len() as isize } else { -1 };
        let step = if forward { 1 } else { -1 };
        while line_index != end {
            let current_index = line_index as usize;
            let line = &lines[current_index];
            let is_current = current_index == self.state.cursor_line;
            let starts: Vec<usize> = self
                .segment_graphemes(line)
                .into_iter()
                .filter(|segment| segment.text.starts_with(character))
                .map(|segment| segment.index)
                .collect();
            let match_index = self.find_jump_index(starts, forward, is_current, line.len());
            if let Some(index) = match_index {
                self.state.cursor_line = current_index;
                self.set_cursor_col(index);
                return;
            }
            line_index += step;
        }
    }

    fn find_jump_index(&self, starts: Vec<usize>, forward: bool, is_current: bool, line_len: usize) -> Option<usize> {
        if forward {
            let minimum = if is_current { self.state.cursor_col + 1 } else { 0 };
            starts.into_iter().find(|start| *start >= minimum)
        } else {
            let maximum = if is_current {
                self.state.cursor_col.checked_sub(1)
            } else {
                Some(line_len)
            };
            maximum.and_then(|maximum| starts.into_iter().rfind(|start| *start <= maximum))
        }
    }
}
