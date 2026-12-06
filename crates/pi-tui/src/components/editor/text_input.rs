use super::*;

impl Editor {
    pub(super) fn set_text_internal(&mut self, text: &JsString, placement: CursorPlacement) {
        self.state.lines = text.split('\n').collect();
        if self.state.lines.is_empty() {
            self.state.lines.push(JsString::default());
        }
        self.state.cursor_line = if placement == CursorPlacement::Start {
            0
        } else {
            self.state.lines.len() - 1
        };
        let col = if placement == CursorPlacement::Start {
            0
        } else {
            self.state.lines[self.state.cursor_line].len()
        };
        self.set_cursor_col(col);
        self.scroll_offset = 0;
        self.emit_change();
    }

    pub(super) fn emit_change(&self) {
        if let Some(on_change) = &self.on_change {
            on_change(&self.get_text());
        }
    }

    pub(super) fn notify_text_changed(&mut self) {
        self.emit_change();
        self.refresh_stale_autocomplete();
    }

    pub fn get_text(&self) -> JsString {
        JsString::join(self.state.lines.iter(), "\n")
    }

    pub fn get_lines(&self) -> Vec<JsString> {
        self.state.lines.clone()
    }

    pub fn get_cursor(&self) -> (usize, usize) {
        (self.state.cursor_line, self.state.cursor_col)
    }

    pub fn get_expanded_text(&self) -> JsString {
        self.expand_paste_markers(&JsString::join(self.state.lines.iter(), "\n"))
    }

    pub(super) fn expand_paste_markers(&self, text: &JsString) -> JsString {
        expand_registered_paste_markers(text, &self.pastes)
    }

    pub fn set_text(&mut self, text: impl Into<JsString>) {
        let text = &text.into();
        self.cancel_autocomplete();
        self.last_action = None;
        self.exit_history_browsing();
        self.exit_history_search();
        let normalized = normalize_text(text);
        if self.get_text() != normalized {
            self.push_undo_snapshot();
        }
        self.set_text_internal(&normalized, CursorPlacement::End);
    }

    pub fn insert_text_at_cursor(&mut self, text: impl Into<JsString>) {
        let text = &text.into();
        if text.is_empty() {
            return;
        }
        self.cancel_autocomplete();
        self.push_undo_snapshot();
        self.last_action = None;
        self.exit_history_browsing();
        self.exit_history_search();
        self.insert_text_at_cursor_internal(text);
    }

    pub(super) fn insert_text_at_cursor_internal(&mut self, text: &JsString) {
        if text.is_empty() {
            return;
        }
        let normalized = normalize_text(text);
        let inserted_lines: Vec<JsString> = normalized.split('\n').collect();
        let current_line = self.state.lines[self.state.cursor_line].clone();
        let before = current_line.slice(0, self.state.cursor_col);
        let after = current_line.slice(self.state.cursor_col, current_line.len());
        if inserted_lines.len() == 1 {
            self.state.lines[self.state.cursor_line] = before.clone() + &normalized + &after;
            let col = self.state.cursor_col + normalized.len();
            self.set_cursor_col(col);
        } else {
            let mut lines: Vec<JsString> = self.state.lines[..self.state.cursor_line].to_vec();
            lines.push(before.clone() + &inserted_lines[0]);
            lines.extend(
                inserted_lines[1..inserted_lines.len() - 1]
                    .iter()
                    .map(|line| (*line).clone()),
            );
            let last = &inserted_lines[inserted_lines.len() - 1];
            lines.push(last.clone() + &after);
            lines.extend_from_slice(&self.state.lines[self.state.cursor_line + 1..]);
            self.state.lines = lines;
            self.state.cursor_line += inserted_lines.len() - 1;
            self.set_cursor_col(last.len());
        }
        self.emit_change();
    }

    pub(super) fn insert_character(&mut self, character: &JsString, skip_undo_coalescing: bool) {
        self.exit_history_browsing();
        if !skip_undo_coalescing {
            if is_whitespace_char(character) || self.last_action != Some(LastAction::TypeWord) {
                self.push_undo_snapshot();
            }
            self.last_action = Some(LastAction::TypeWord);
        }
        let line = self.state.lines[self.state.cursor_line].clone();
        let before = line.slice(0, self.state.cursor_col);
        let after = line.slice(self.state.cursor_col, line.len());
        self.state.lines[self.state.cursor_line] = before.clone() + character + &after;
        let col = self.state.cursor_col + character.len();
        self.set_cursor_col(col);
        self.emit_change();
        self.update_autocomplete_after_insert(character);
    }

    pub(super) fn update_autocomplete_after_insert(&mut self, character: &JsString) {
        if self.autocomplete_state.is_none() {
            if character == "/" && self.is_at_start_of_message() {
                self.try_trigger_autocomplete(false);
            } else if self
                .autocomplete_trigger_characters
                .iter()
                .any(|trigger| trigger == character)
            {
                let current_line = &self.state.lines[self.state.cursor_line];
                let before = current_line.slice(0, self.state.cursor_col);
                let before_symbol = before.units().get(before.len().saturating_sub(2)).copied();
                if before.len() == 1 || matches!(before_symbol, Some(32 | 9)) {
                    self.try_trigger_autocomplete(false);
                }
            } else if is_word_character(character) {
                let current_line = &self.state.lines[self.state.cursor_line];
                let before = current_line.slice(0, self.state.cursor_col);
                if self.is_in_slash_command_context(&before) || self.autocomplete_trigger_pattern.is_match(&before) {
                    self.try_trigger_autocomplete(false);
                }
            }
        } else {
            self.update_autocomplete();
        }
    }

    pub(super) fn handle_paste(&mut self, pasted_text: &JsString) {
        let decoded = decode_pasted_control_keys(pasted_text);
        let clean_text = normalize_text(&decoded);
        let mut filtered = JsString::from_utf16(
            clean_text
                .units()
                .iter()
                .copied()
                .filter(|unit| *unit == 10 || !is_terminal_control_unit(*unit))
                .collect(),
        );
        if self.history_search_draft.is_some() {
            self.history_search_query.push_str(&filtered);
            self.update_history_search(0);
            return;
        }
        self.cancel_autocomplete();
        self.exit_history_browsing();
        self.last_action = None;
        self.push_undo_snapshot();

        if filtered
            .units()
            .first()
            .is_some_and(|unit| matches!(unit, 47 | 126 | 46))
        {
            let current_line = &self.state.lines[self.state.cursor_line];
            let before = self
                .state
                .cursor_col
                .checked_sub(1)
                .and_then(|index| current_line.units().get(index));
            if before.is_some_and(|unit| matches!(unit,48..=57|65..=90|97..=122|95)) {
                filtered = JsString::from(" ") + filtered;
            }
        }
        let pasted_lines: Vec<JsString> = filtered.split('\n').collect();
        let total_chars = filtered.encode_utf16().count();
        if pasted_lines.len() > 10 || total_chars > 1000 {
            self.paste_counter += 1;
            let paste_id = self.paste_counter;
            self.pastes.insert(paste_id, filtered.clone());
            self.insert_text_at_cursor_internal(&paste_marker(paste_id, &filtered));
            return;
        }
        self.insert_text_at_cursor_internal(&filtered);
    }

    pub(super) fn add_new_line(&mut self) {
        self.cancel_autocomplete();
        self.exit_history_browsing();
        self.last_action = None;
        self.push_undo_snapshot();
        let current_line = self.state.lines[self.state.cursor_line].clone();
        let before = current_line.slice(0, self.state.cursor_col).clone();
        let after = current_line.slice(self.state.cursor_col, current_line.len()).clone();
        self.state.lines[self.state.cursor_line] = before;
        self.state.lines.insert(self.state.cursor_line + 1, after);
        self.state.cursor_line += 1;
        self.set_cursor_col(0);
        self.emit_change();
    }

    pub(super) fn should_submit_on_backslash_enter(&self, data: &JsString, keybindings: &KeybindingsManager) -> bool {
        if self.disable_submit {
            return false;
        }
        if !matches_key(data, "enter") {
            return false;
        }
        let submit_keys = keybindings.get_keys("tui.input.submit");
        let has_shift_enter = submit_keys
            .iter()
            .any(|key| key == "shift+enter" || key == "shift+return");
        if !has_shift_enter {
            return false;
        }
        let current_line = &self.state.lines[self.state.cursor_line];
        self.state.cursor_col > 0 && current_line.slice(0, self.state.cursor_col).ends_with('\\')
    }

    pub(super) fn submit_value(&mut self) {
        self.cancel_autocomplete();
        let result = self
            .expand_paste_markers(&JsString::join(self.state.lines.iter(), "\n"))
            .trim()
            .clone();
        let pastes = &self.pastes;
        self.kill_ring
            .map(|entry| expand_registered_paste_markers(entry, pastes));
        self.state = EditorState::empty();
        self.pastes.clear();
        self.paste_counter = 0;
        self.exit_history_browsing();
        self.scroll_offset = 0;
        self.undo_stack.clear();
        self.last_action = None;
        if let Some(on_change) = &self.on_change {
            on_change(&JsString::default());
        }
        if let Some(on_submit) = &self.on_submit {
            on_submit(&result);
        }
    }
}
