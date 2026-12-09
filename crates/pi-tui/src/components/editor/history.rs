use super::*;

impl Editor {
    pub fn add_to_history(&mut self, text: impl Into<JsString>) {
        let trimmed = text.into().trim();
        if trimmed.is_empty() {
            return;
        }
        if self.history.first().is_some_and(|first| *first == trimmed) {
            return;
        }
        self.history.insert(0, trimmed);
        if self.history.len() > 100 {
            self.history.pop();
        }
    }

    pub fn get_history(&self) -> Vec<JsString> {
        self.history.clone()
    }

    pub fn set_history(&mut self, history: Vec<JsString>) {
        self.history = history
            .into_iter()
            .map(|entry| entry.trim())
            .filter(|entry| !entry.is_empty())
            .take(100)
            .collect();
        self.history_index = -1;
        self.history_draft = None;
    }

    pub(super) fn is_editor_empty(&self) -> bool {
        self.state.lines.len() == 1 && self.state.lines[0].is_empty()
    }

    pub(super) fn is_on_first_visual_line(&self) -> bool {
        let visual_lines = self.build_visual_line_map(self.last_width);
        self.find_current_visual_line(&visual_lines) == 0
    }

    pub(super) fn is_on_last_visual_line(&self) -> bool {
        let visual_lines = self.build_visual_line_map(self.last_width);
        self.find_current_visual_line(&visual_lines) + 1 == visual_lines.len()
    }

    pub(super) fn navigate_history(&mut self, direction: i64) {
        self.last_action = None;
        self.exit_history_search();
        if self.history.is_empty() {
            return;
        }
        let new_index = self.history_index - direction;
        if new_index < -1 || new_index >= self.history.len() as i64 {
            return;
        }
        if self.history_index == -1 && new_index >= 0 {
            self.push_undo_snapshot();
            self.history_draft = Some(self.state.clone());
        }
        self.history_index = new_index;
        if self.history_index == -1 {
            if let Some(draft) = self.history_draft.take() {
                self.state = draft;
                self.preferred_visual_col = None;
                self.snapped_from_cursor_col = None;
                self.scroll_offset = 0;
                self.emit_change();
            } else {
                self.set_text_internal(&JsString::default(), CursorPlacement::End);
            }
        } else {
            let entry = self
                .history
                .get(self.history_index as usize)
                .cloned()
                .unwrap_or_default();
            let placement = if direction == -1 {
                CursorPlacement::Start
            } else {
                CursorPlacement::End
            };
            self.set_text_internal(&normalize_text(&entry), placement);
        }
    }

    pub(super) fn exit_history_browsing(&mut self) {
        self.history_index = -1;
        self.history_draft = None;
    }

    pub(super) fn start_or_step_history_search(&mut self) {
        self.last_action = None;
        self.cancel_autocomplete();
        self.exit_history_browsing();
        if self.history_search_draft.is_none() {
            self.history_search_draft = Some(self.state.clone());
            self.history_search_query = self.get_text();
            self.history_search_index = -1;
            let query = self.history_search_query.clone();
            self.set_text_internal(&query, CursorPlacement::End);
            self.update_history_search(0);
            self.tui.request_render();
            return;
        }
        self.step_history_search();
    }

    pub(super) fn get_history_search_matches(&self) -> Vec<usize> {
        if self.history_search_draft.is_none() {
            return Vec::new();
        }
        let query = self.history_search_query.to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        self.history
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.to_lowercase().contains(&query))
            .map(|(index, _)| index)
            .collect()
    }

    pub(super) fn update_history_search(&mut self, start_match_index: usize) {
        if self.history_search_draft.is_none() {
            return;
        }
        let query = self.history_search_query.clone();
        self.set_text_internal(&query, CursorPlacement::End);
        let matches = self.get_history_search_matches();
        self.history_search_index = matches.get(start_match_index).map_or(-1, |index| *index as i64);
        self.tui.request_render();
    }

    pub(super) fn step_history_search(&mut self) {
        let matches = self.get_history_search_matches();
        if matches.is_empty() {
            self.history_search_index = -1;
            self.tui.request_render();
            return;
        }
        let current = matches
            .iter()
            .position(|index| *index as i64 == self.history_search_index);
        let next = current.map_or(0, |index| (index + 1) % matches.len());
        self.history_search_index = matches[next] as i64;
        self.tui.request_render();
    }

    pub(super) fn accept_history_search(&mut self) {
        let selected = if self.history_search_index >= 0 {
            self.history.get(self.history_search_index as usize).cloned()
        } else {
            None
        };
        let draft = self.exit_history_search();
        if let Some(selected) = selected {
            self.set_text_internal(&normalize_text(&selected), CursorPlacement::End);
        }
        if let Some(draft) = draft
            && draft != self.state
        {
            self.undo_stack.push_owned(draft);
        }
        self.tui.request_render();
    }

    pub(super) fn cancel_history_search(&mut self) {
        let draft = self.exit_history_search();
        self.tui.request_render();
        if let Some(draft) = draft {
            self.state = draft;
            self.preferred_visual_col = None;
            self.snapped_from_cursor_col = None;
            self.scroll_offset = 0;
            self.emit_change();
        }
    }

    pub(super) fn exit_history_search(&mut self) -> Option<EditorState> {
        let draft = self.history_search_draft.take()?;
        clear(&mut self.history_search_query);
        self.history_search_index = -1;
        Some(draft)
    }

    pub(super) fn handle_history_search_input(&mut self, data: &JsString, keybindings: &KeybindingsManager) -> bool {
        if keybindings.matches(data, "tui.editor.historySearch") {
            self.start_or_step_history_search();
            return true;
        }
        if self.history_search_draft.is_none() {
            return false;
        }
        if keybindings.matches(data, "tui.select.cancel") {
            self.cancel_history_search();
            return true;
        }
        if keybindings.matches(data, "tui.input.submit") {
            self.accept_history_search();
            return true;
        }
        if keybindings.matches(data, "tui.editor.deleteCharBackward") {
            let end = grapheme_ranges(self.history_search_query.units())
                .last()
                .map_or(0, |(index, _)| index);
            self.history_search_query = self.history_search_query.slice(0, end);
            self.update_history_search(0);
            return true;
        }
        if let Some(printable) = decode_typed_text(data) {
            self.history_search_query.push_str(&printable);
            self.update_history_search(0);
            return true;
        }
        self.accept_history_search();
        false
    }

    pub(super) fn render_history_search_lines(&self, width: usize) -> Vec<JsString> {
        let matches = self.get_history_search_matches();
        let match_position = matches
            .iter()
            .position(|index| *index as i64 == self.history_search_index);
        let counter = JsString::from(format!(
            "{}/{}",
            match_position.map_or(0, |index| index + 1),
            matches.len()
        ));
        if matches.is_empty() {
            let available = width.saturating_sub(counter.len() + 1);
            let line = truncate_to_width_with("> ", available, "...", true) + " " + &counter;
            return vec![truncate_to_width(&line, width)];
        }
        let last_start = matches.len().saturating_sub(HISTORY_SEARCH_MAX_RENDERED_ROWS);
        let start = match_position.unwrap_or(0).min(last_start);
        matches
            .into_iter()
            .enumerate()
            .skip(start)
            .take(HISTORY_SEARCH_MAX_RENDERED_ROWS)
            .map(|(index, history_index)| {
                let selected = Some(index) == match_position;
                let marker = if selected { "> " } else { "  " };
                let first_line = history_search_preview_line(&self.history[history_index], &self.history_search_query);
                let preview =
                    JsString::from(marker) + highlight_history_search_match(&first_line, &self.history_search_query);
                let available = if selected {
                    width.saturating_sub(counter.len() + 1)
                } else {
                    width
                };
                let cell = truncate_to_width_with(&preview, available, "...", true);
                let line = if selected { cell + " " + &counter } else { cell };
                truncate_to_width(&line, width)
            })
            .collect()
    }
}
