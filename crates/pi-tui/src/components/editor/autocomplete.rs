use super::*;

impl Editor {
    pub(super) fn is_slash_menu_allowed(&self) -> bool {
        self.state.cursor_line == 0
    }

    pub(super) fn is_at_start_of_message(&self) -> bool {
        if !self.is_slash_menu_allowed() {
            return false;
        }
        let current_line = &self.state.lines[self.state.cursor_line];
        let before = current_line.slice(0, self.state.cursor_col);
        let trimmed = before.trim();
        trimmed.is_empty() || trimmed == "/"
    }

    pub(super) fn is_in_slash_command_context(&self, text_before_cursor: &JsString) -> bool {
        self.is_slash_menu_allowed() && text_before_cursor.trim_start().starts_with('/')
    }

    pub(super) fn is_in_slash_command_name_context(&self, text_before_cursor: &JsString) -> bool {
        self.is_in_slash_command_context(text_before_cursor) && !text_before_cursor.trim_start().contains(" ")
    }

    pub(super) fn get_best_autocomplete_match_index(items: &[AutocompleteItem], prefix: &JsString) -> isize {
        if prefix.is_empty() {
            return -1;
        }
        let mut first_prefix_index = -1;
        for (index, item) in items.iter().enumerate() {
            if item.value == *prefix {
                return index as isize;
            }
            if first_prefix_index == -1 && item.value.starts_with(prefix) {
                first_prefix_index = index as isize;
            }
        }
        first_prefix_index
    }

    pub(super) fn create_autocomplete_list(&self, prefix: &JsString, items: &[AutocompleteItem]) -> SelectList {
        let layout = if prefix.starts_with('/') {
            SelectListLayoutOptions {
                min_primary_column_width: Some(12),
                max_primary_column_width: Some(32),
                truncate_primary: None,
            }
        } else {
            SelectListLayoutOptions::default()
        };
        let items = items
            .iter()
            .map(|item| {
                let mut select = SelectItem::new(item.value.clone(), item.label.clone());
                if let Some(description) = &item.description {
                    select = select.with_description(description.clone());
                }
                select
            })
            .collect();
        SelectList::new(
            items,
            self.autocomplete_max_visible,
            self.theme.select_list.clone(),
            layout,
        )
    }

    pub(super) fn try_trigger_autocomplete(&mut self, explicit_tab: bool) {
        self.request_autocomplete(AutocompleteRequestOptions {
            force: false,
            explicit_tab,
        });
    }

    pub(super) fn handle_tab_completion(&mut self) {
        if self.autocomplete_provider.is_none() {
            return;
        }
        let current_line = &self.state.lines[self.state.cursor_line];
        let before = current_line.slice(0, self.state.cursor_col);
        if self.is_in_slash_command_context(&before) && !before.trim_start().contains(' ') {
            self.handle_slash_command_completion();
        } else {
            self.force_file_autocomplete(true);
        }
    }

    pub(super) fn handle_slash_command_completion(&mut self) {
        self.request_autocomplete(AutocompleteRequestOptions {
            force: false,
            explicit_tab: true,
        });
    }

    pub(super) fn force_file_autocomplete(&mut self, explicit_tab: bool) {
        self.request_autocomplete(AutocompleteRequestOptions {
            force: true,
            explicit_tab,
        });
    }

    pub(super) fn request_autocomplete(&mut self, options: AutocompleteRequestOptions) {
        let Some(provider) = self.autocomplete_provider.clone() else {
            return;
        };
        if options.force
            && let Some(should_trigger) = provider.should_trigger_file_completion(
                &self.state.lines,
                self.state.cursor_line,
                self.state.cursor_col,
            )
            && !should_trigger
        {
            return;
        }

        self.cancel_autocomplete_request();
        self.autocomplete_start_token += 1;
        let start_token = self.autocomplete_start_token;
        let debounce_ms = self.get_autocomplete_debounce_ms(options);
        self.autocomplete_deferred = Some(DeferredAutocomplete {
            start_token,
            deadline: Instant::now() + Duration::from_millis(debounce_ms),
            options,
        });
    }

    pub(super) fn start_autocomplete_request(&mut self, start_token: u64, options: AutocompleteRequestOptions) {
        if start_token != self.autocomplete_start_token {
            return;
        }
        let Some(provider) = self.autocomplete_provider.clone() else {
            return;
        };
        let controller = pi_js_compat::abort::AbortController::new();
        self.autocomplete_abort = Some(controller.clone());
        self.autocomplete_request_id += 1;
        let request_id = self.autocomplete_request_id;
        let snapshot_text = self.get_text();
        let snapshot_line = self.state.cursor_line;
        let snapshot_col = self.state.cursor_col;
        let future = provider.get_suggestions(
            self.state.lines.clone(),
            snapshot_line,
            snapshot_col,
            AutocompleteOptions {
                signal: controller.signal(),
                force: options.force,
            },
        );
        self.autocomplete_pending = Some(PendingAutocomplete {
            request_id,
            controller,
            snapshot_text,
            snapshot_line,
            snapshot_col,
            options: AutocompleteOptions {
                signal: pi_js_compat::abort::AbortSignal::default(),
                force: options.force,
            },
            explicit_tab: options.explicit_tab,
            future,
        });
    }

    /// Earliest time the driver can start or resume autocomplete work.
    pub fn next_autocomplete_poll_at(&self, now: Instant) -> Option<Instant> {
        if self.autocomplete_pending.is_some() || !self.autocomplete_cancelled.is_empty() {
            return Some(now);
        }
        self.autocomplete_deferred.as_ref().map(|deferred| deferred.deadline)
    }

    /// Start deferred autocomplete work whose debounce deadline has elapsed,
    /// leaving the request future pending for the driver.
    pub fn begin_autocomplete_request(&mut self) {
        // Wait for the previous provider task even after its signal aborts;
        // poll_autocomplete drains that task first.
        if !self.autocomplete_cancelled.is_empty() {
            return;
        }
        if let Some(deferred) = self.autocomplete_deferred.take() {
            if Instant::now() < deferred.deadline {
                self.autocomplete_deferred = Some(deferred);
                return;
            }
            self.start_autocomplete_request(deferred.start_token, deferred.options);
        }
    }

    /// Resolve autocomplete work that is due, retaining unfinished provider futures.
    pub fn poll_autocomplete_request(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        while let Some(cancelled) = self.autocomplete_cancelled.first_mut() {
            let _ = ready!(cancelled.future.as_mut().poll(cx));
            self.autocomplete_cancelled.remove(0);
        }
        self.begin_autocomplete_request();
        let Some(mut pending) = self.autocomplete_pending.take() else {
            return Poll::Ready(());
        };
        match pending.future.as_mut().poll(cx) {
            Poll::Ready(suggestions) => {
                self.apply_autocomplete_result(pending, suggestions);
                Poll::Ready(())
            }
            Poll::Pending => {
                self.autocomplete_pending = Some(pending);
                Poll::Pending
            }
        }
    }

    /// Wait for autocomplete work that is due, for callers that own the editor.
    pub async fn poll_autocomplete(&mut self) {
        std::future::poll_fn(|cx| self.poll_autocomplete_request(cx)).await;
    }

    pub(super) fn apply_autocomplete_result(
        &mut self,
        pending: PendingAutocomplete,
        suggestions: Option<AutocompleteSuggestions>,
    ) {
        if pending.controller.signal().aborted()
            || pending.request_id != self.autocomplete_request_id
            || self.get_text() != pending.snapshot_text
            || self.state.cursor_line != pending.snapshot_line
            || self.state.cursor_col != pending.snapshot_col
        {
            return;
        }
        self.autocomplete_abort = None;
        let Some(suggestions) = suggestions.filter(|suggestions| !suggestions.items.is_empty()) else {
            self.cancel_autocomplete();
            self.tui.request_render();
            return;
        };
        if pending.options.force && pending.explicit_tab && suggestions.items.len() == 1 {
            if let Some(provider) = self.autocomplete_provider.clone() {
                self.apply_completion_item(provider.as_ref(), &suggestions.items[0], &suggestions.prefix);
                self.emit_change();
                self.tui.request_render();
            }
            return;
        }
        self.apply_autocomplete_suggestions(&suggestions, pending.options.force);
        self.tui.request_render();
    }

    pub(super) fn set_autocomplete_trigger_characters(&mut self, trigger_characters: Vec<JsString>) {
        let mut next: Vec<JsString> = DEFAULT_AUTOCOMPLETE_TRIGGER_CHARACTERS
            .iter()
            .map(|value| JsString::from(*value))
            .collect();
        for character in trigger_characters {
            if character.encode_utf16().count() != 1
                || character == "/"
                || is_whitespace_char(&character)
                || next.contains(&character)
            {
                continue;
            }
            next.push(character);
        }
        self.autocomplete_trigger_characters = next;
        self.autocomplete_trigger_pattern = build_trigger_pattern(&self.autocomplete_trigger_characters);
        self.autocomplete_debounce_pattern = build_debounce_pattern(&self.autocomplete_trigger_characters);
    }

    pub(super) fn get_autocomplete_debounce_ms(&self, options: AutocompleteRequestOptions) -> u64 {
        if options.explicit_tab || options.force {
            return 0;
        }
        let current_line = &self.state.lines[self.state.cursor_line];
        let before = current_line.slice(0, self.state.cursor_col);
        if self.autocomplete_debounce_pattern.is_match(before) {
            ATTACHMENT_AUTOCOMPLETE_DEBOUNCE_MS
        } else {
            0
        }
    }

    pub(super) fn apply_autocomplete_suggestions(&mut self, suggestions: &AutocompleteSuggestions, force: bool) {
        self.autocomplete_prefix = suggestions.prefix.clone();
        self.autocomplete_list_source = Some(AutocompleteListSource {
            text: self.get_text(),
            cursor_line: self.state.cursor_line,
            cursor_col: self.state.cursor_col,
        });
        self.autocomplete_list = Some(self.create_autocomplete_list(&suggestions.prefix, &suggestions.items));
        let best = Self::get_best_autocomplete_match_index(&suggestions.items, &suggestions.prefix);
        if best >= 0
            && let Some(list) = self.autocomplete_list.as_mut()
        {
            list.set_selected_index(best);
        }
        self.autocomplete_state = Some(if force {
            AutocompleteState::Force
        } else {
            AutocompleteState::Regular
        });
    }

    pub(super) fn cancel_autocomplete_request(&mut self) {
        self.autocomplete_start_token += 1;
        self.autocomplete_deferred = None;
        if let Some(abort) = self.autocomplete_abort.take() {
            abort.abort(None);
        }
        if let Some(pending) = self.autocomplete_pending.take() {
            self.autocomplete_cancelled.push(pending);
        }
    }

    pub(super) fn clear_autocomplete_ui(&mut self) {
        self.autocomplete_state = None;
        self.autocomplete_list = None;
        self.autocomplete_list_source = None;
        clear(&mut self.autocomplete_prefix);
    }

    pub(super) fn cancel_autocomplete(&mut self) {
        self.cancel_autocomplete_request();
        self.clear_autocomplete_ui();
    }

    /// Apply the selected suggestion and report whether the caller should submit it.
    pub fn confirm_autocomplete(&mut self) -> AutocompleteConfirm {
        let current_line = self
            .state
            .lines
            .get(self.state.cursor_line)
            .cloned()
            .unwrap_or_default();
        let before_cursor = current_line.slice(0, self.state.cursor_col);
        let submits_command =
            self.autocomplete_prefix.starts_with("/") && self.is_in_slash_command_name_context(&before_cursor);
        if !self.apply_selected_completion() {
            return AutocompleteConfirm::None;
        }
        if submits_command {
            AutocompleteConfirm::Submit
        } else {
            self.emit_change();
            AutocompleteConfirm::Applied
        }
    }

    pub(super) fn apply_selected_completion(&mut self) -> bool {
        let selected = self
            .autocomplete_list
            .as_ref()
            .and_then(|list| list.get_selected_item().cloned());
        let Some(selected) = selected else {
            return false;
        };
        let Some(provider) = self.autocomplete_provider.clone() else {
            return false;
        };
        if !self.move_cursor_to_list_source() {
            return false;
        }
        let item = AutocompleteItem {
            value: selected.value.clone(),
            label: selected.label.clone(),
            description: selected.description,
        };
        let prefix = self.autocomplete_prefix.clone();
        self.apply_completion_item(provider.as_ref(), &item, &prefix);
        self.cancel_autocomplete();
        true
    }

    /// The list may still describe an earlier editor state while its refresh is pending. Move the
    /// cursor back to where the list was computed; after a text edit, refuse until it refreshes.
    fn move_cursor_to_list_source(&mut self) -> bool {
        let Some(source) = self.autocomplete_list_source.clone() else {
            return false;
        };
        if source.text != self.get_text() {
            return false;
        }
        self.state.cursor_line = source.cursor_line;
        self.set_cursor_col(source.cursor_col);
        true
    }

    /// Replaces `prefix` before the cursor with `item` as one undoable edit.
    fn apply_completion_item(
        &mut self,
        provider: &dyn AutocompleteProvider,
        item: &AutocompleteItem,
        prefix: &JsString,
    ) {
        self.push_undo_snapshot();
        self.last_action = None;
        let result = provider.apply_completion(
            &self.state.lines,
            self.state.cursor_line,
            self.state.cursor_col,
            item,
            prefix,
        );
        self.state.lines = result.lines;
        self.state.cursor_line = result.cursor_line;
        self.set_cursor_col(result.cursor_col);
    }

    pub(super) fn update_autocomplete(&mut self) {
        let Some(state) = self.autocomplete_state else {
            return;
        };
        self.request_autocomplete(AutocompleteRequestOptions {
            force: state == AutocompleteState::Force,
            explicit_tab: false,
        });
    }

    pub(super) fn refresh_stale_autocomplete(&mut self) {
        if self.autocomplete_state.is_some() {
            self.update_autocomplete();
        }
    }

    pub(super) fn update_autocomplete_after_edit(&mut self) {
        if self.autocomplete_state.is_some() {
            self.update_autocomplete();
        } else if self.autocomplete_provider.is_some() {
            let current_line = &self.state.lines[self.state.cursor_line];
            let before = current_line.slice(0, self.state.cursor_col);
            if self.is_in_slash_command_context(&before) || self.autocomplete_trigger_pattern.is_match(&before) {
                self.try_trigger_autocomplete(false);
            }
        }
    }
}
