use super::*;

impl Editor {
    pub(super) fn handle_autocomplete_key(&mut self, data: &JsString, keybindings: &KeybindingsManager) -> bool {
        if self.autocomplete_state.is_some()
            && self.autocomplete_list.is_some()
            && self.handle_open_completion_key(data, keybindings)
        {
            return true;
        }

        if keybindings.matches(data, "tui.input.tab") && self.autocomplete_state.is_none() {
            self.handle_tab_completion();
            return true;
        }
        false
    }

    fn handle_open_completion_key(&mut self, data: &JsString, keybindings: &KeybindingsManager) -> bool {
        if keybindings.matches(data, "tui.select.cancel") {
            self.cancel_autocomplete();
            return true;
        }
        if keybindings.matches(data, "tui.select.up") || keybindings.matches(data, "tui.select.down") {
            if let Some(list) = self.autocomplete_list.as_mut() {
                list.handle_input(data);
            }
            return true;
        }
        if keybindings.matches(data, "tui.input.tab") {
            if self.apply_selected_completion() {
                self.emit_change();
            }
            return true;
        }
        keybindings.matches(data, "tui.select.confirm") && self.confirm_autocomplete() == AutocompleteConfirm::Applied
    }

    pub(super) fn handle_editing_key(&mut self, data: &JsString, keybindings: &KeybindingsManager) -> bool {
        if keybindings.matches(data, "tui.editor.deleteToLineEnd") {
            self.delete_to_end_of_line();
            return true;
        }
        if keybindings.matches(data, "tui.editor.deleteToLineStart") {
            self.delete_to_start_of_line();
            return true;
        }
        if keybindings.matches(data, "tui.editor.deleteWordBackward") {
            self.delete_word_backwards();
            return true;
        }
        if keybindings.matches(data, "tui.editor.deleteWordForward") {
            self.delete_word_forward();
            return true;
        }
        if keybindings.matches(data, "tui.editor.deleteCharBackward") {
            self.handle_backspace();
            return true;
        }
        if keybindings.matches(data, "tui.editor.deleteCharForward") {
            self.handle_forward_delete();
            return true;
        }
        if keybindings.matches(data, "tui.editor.yank") {
            self.yank();
            return true;
        }
        if keybindings.matches(data, "tui.editor.yankPop") {
            self.yank_pop();
            return true;
        }
        false
    }

    pub(super) fn handle_line_and_submit_key(&mut self, data: &JsString, keybindings: &KeybindingsManager) -> bool {
        if keybindings.matches(data, "tui.editor.cursorLineStart") {
            self.move_to_line_start();
            self.refresh_stale_autocomplete();
            return true;
        }
        if keybindings.matches(data, "tui.editor.cursorLineEnd") {
            self.move_to_line_end();
            self.refresh_stale_autocomplete();
            return true;
        }
        if keybindings.matches(data, "tui.editor.cursorWordLeft") {
            self.move_word_backwards();
            self.refresh_stale_autocomplete();
            return true;
        }
        if keybindings.matches(data, "tui.editor.cursorWordRight") {
            self.move_word_forwards();
            self.refresh_stale_autocomplete();
            return true;
        }

        if keybindings.matches(data, "tui.input.newLine")
            || is_legacy_newline_encoding(data, &keybindings.get_keys("tui.input.newLine"))
        {
            if self.should_submit_on_backslash_enter(data, keybindings) {
                self.handle_backspace();
                self.submit_value();
                return true;
            }
            self.add_new_line();
            return true;
        }

        if keybindings.matches(data, "tui.input.submit") {
            if self.disable_submit {
                return true;
            }
            let current_line = &self.state.lines[self.state.cursor_line];
            if self.state.cursor_col > 0 && current_line.slice(0, self.state.cursor_col).ends_with('\\') {
                self.handle_backspace();
                self.add_new_line();
                return true;
            }
            self.submit_value();
            return true;
        }
        false
    }

    pub(super) fn handle_navigation_key(&mut self, data: &JsString, keybindings: &KeybindingsManager) -> bool {
        if keybindings.matches(data, "tui.editor.cursorUp") {
            self.navigate_up();
            return true;
        }
        if keybindings.matches(data, "tui.editor.cursorDown") {
            self.navigate_down();
            return true;
        }
        if keybindings.matches(data, "tui.editor.cursorRight") {
            self.move_cursor(0, 1);
            return true;
        }
        if keybindings.matches(data, "tui.editor.cursorLeft") {
            self.move_cursor(0, -1);
            return true;
        }
        if keybindings.matches(data, "tui.editor.pageUp") {
            self.page_scroll(-1);
            return true;
        }
        if keybindings.matches(data, "tui.editor.pageDown") {
            self.page_scroll(1);
            return true;
        }
        if keybindings.matches(data, "tui.editor.jumpForward") {
            self.jump_mode = Some(JumpMode::Forward);
            return true;
        }
        if keybindings.matches(data, "tui.editor.jumpBackward") {
            self.jump_mode = Some(JumpMode::Backward);
            return true;
        }
        false
    }

    fn navigate_up(&mut self) {
        if self.is_on_first_visual_line()
            && (self.is_editor_empty() || self.history_index > -1 || self.state.cursor_col == 0)
        {
            self.navigate_history(-1);
        } else if self.is_on_first_visual_line() {
            self.move_to_line_start();
        } else {
            self.move_cursor(-1, 0);
        }
    }

    fn navigate_down(&mut self) {
        if self.history_index > -1 && self.is_on_last_visual_line() {
            self.navigate_history(1);
        } else if self.is_on_last_visual_line() {
            self.move_to_line_end();
        } else {
            self.move_cursor(1, 0);
        }
    }
}

/// Terminal encodings of the default newline keys that the key parser does not name: Shift+Enter
/// as ESC CR, xterm `CSI 13;2~` or another ESC…CR chunk, and Ctrl+J as a bare or leading LF.
/// Each counts only while the effective `tui.input.newLine` binding still holds that key, so an
/// override (or `[]`) replaces them like any other default.
fn is_legacy_newline_encoding(data: &JsString, newline_keys: &[crate::keybindings::KeyId]) -> bool {
    let bound = |names: &[&str]| {
        newline_keys
            .iter()
            .any(|key| names.iter().any(|name| key.to_lowercase() == *name))
    };
    let shift_enter =
        data == "\x1b\r" || data == "\x1b[13;2~" || (data.len() > 1 && data.contains('\x1b') && data.contains('\r'));
    let ctrl_j = data == "\n" || (data.starts_with('\n') && data.len() > 1);
    (shift_enter && bound(&["shift+enter", "shift+return"])) || (ctrl_j && bound(&["ctrl+j"]))
}
