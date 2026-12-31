use super::*;

/// Options for text that the user typed. The source lets a compaction carry the text unchanged.
pub(super) fn typed_prompt_options() -> PromptOptions {
    PromptOptions {
        source: Some(pi_ai::types::InputSource::Interactive),
        ..PromptOptions::default()
    }
}

impl InteractiveMode {
    pub(super) async fn handle_open_external_editor(&self) -> Result<(), CallbackError> {
        // A second request (for example a doubled Ctrl+G) waits for the open editor, then edits
        // the current draft; two editors on one terminal would overwrite each other's result.
        let _editor_turn = self.external_editor.turn.lock().await;
        let command =
            self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_external_editor_command);
        if command.is_empty() {
            self.show_warning("No editor configured. Set externalEditor in settings.json or $VISUAL/$EDITOR.");
            return Ok(());
        }
        let text = self.editor().borrow().get_expanded_text()?;
        let directory = pi_js_compat::node_os::tmpdir();
        let timestamp = pi_js_compat::number::js_number_to_string(js_now_millis());
        let path = node_join(directory, js_format!("pi-editor-{}.pi.md", timestamp));
        *self.external_editor.draft.borrow_mut() = Some(path.clone());
        let operation = self.edit_external_editor_file(&command, &text, &path).await;
        self.remove_external_editor_draft();
        self.ui.start()?;
        self.ui.request_render_force();
        operation
    }

    /// Removes the open external editor draft file, ignoring removal errors.
    pub(super) fn remove_external_editor_draft(&self) {
        if let Some(path) = self.external_editor.draft.borrow_mut().take() {
            let _ = std::fs::remove_file(encode_node_utf8(&path));
        }
    }

    pub(super) async fn edit_external_editor_file(
        &self,
        command: &JsString,
        text: &JsString,
        path: &JsString,
    ) -> Result<(), CallbackError> {
        use pi_js_compat::node_error::NativeNodeError;
        use pi_js_compat::node_fs::{
            NodeReadApi, node_file_write_error_record, node_fs_error_record, node_path_argument_error,
            node_read_error_record,
        };
        use std::io::Write as _;
        if let Some(error) = node_path_argument_error(path) {
            return Err(CallbackError::from(NativeNodeError::from(error)));
        }
        write_private_draft(path, text)
            .map_err(|error| CallbackError::from(NativeNodeError::from(node_fs_error_record(&error, "open", path))))?;
        self.ui.stop()?;
        let banner = js_format!(
            "Launching external editor: {}\nPi will resume when the editor exits.\n",
            command
        );
        std::io::stdout()
            .write_all(encode_node_utf8(&banner).as_bytes())
            .map_err(|error| CallbackError::from(NativeNodeError::from(node_file_write_error_record(&error))))?;
        if spawn_external_editor(command, path).await? {
            let bytes = std::fs::read(encode_node_utf8(path)).map_err(|error| {
                CallbackError::from(NativeNodeError::from(node_read_error_record(
                    &error,
                    path,
                    NodeReadApi::ReadFileSync,
                )))
            })?;
            let content = JsString::from(String::from_utf8_lossy(&bytes).as_ref());
            let content = content.strip_suffix('\n').unwrap_or(content);
            self.editor().borrow_mut().set_text(&content)?;
        }
        Ok(())
    }

    pub(super) async fn handle_follow_up(&self) -> Result<(), CallbackError> {
        let text = self.editor().borrow().get_expanded_text()?.trim().to_owned();
        if text.is_empty() {
            return Ok(());
        }
        let session = self.session();
        if session.is_compacting() {
            if self.is_extension_command(&text) {
                self.add_submitted_text_to_history(&text)?;
                self.editor().borrow_mut().set_text(&JsString::default())?;
                session
                    .prompt(&text, typed_prompt_options())
                    .await
                    .map_err(CallbackError::from)?;
            } else {
                self.queue_compaction_message(&text, "followUp")?;
            }
            return Ok(());
        }
        if session.is_streaming() {
            self.submit_streaming_prompt(&text, StreamingBehavior::FollowUp).await?;
        } else {
            // Custom editors use this same callback.
            let on_submit = self.default_editor.borrow_mut().editor_mut().on_submit.clone();
            if let Some(on_submit) = on_submit {
                self.editor().borrow_mut().set_text(&JsString::default())?;
                on_submit(&text);
            }
        }
        Ok(())
    }

    pub(super) fn queue_compaction_message(&self, text: &JsString, mode: &'static str) -> Result<(), CallbackError> {
        self.compaction_queued_messages
            .borrow_mut()
            .push(CompactionQueuedMessage {
                text: text.clone(),
                mode,
            });
        self.add_submitted_text_to_history(text)?;
        self.editor().borrow_mut().set_text(&JsString::default())?;
        self.update_pending_messages_display();
        self.show_status("Queued message for after compaction");
        Ok(())
    }

    pub(super) async fn submit_streaming_prompt(
        &self,
        text: &JsString,
        behavior: StreamingBehavior,
    ) -> Result<(), CallbackError> {
        self.add_submitted_text_to_history(text)?;
        self.editor().borrow_mut().set_text(&JsString::default())?;
        let session = self.session();
        let options = PromptOptions {
            streaming_behavior: Some(behavior),
            ..typed_prompt_options()
        };
        let result = session.prompt(text, options).await;
        self.cleanup_or_show_error(&session, text, result);
        self.update_pending_messages_display();
        self.ui.request_render();
        Ok(())
    }

    pub(super) fn handle_dequeue(&self) -> Result<(), CallbackError> {
        let restored = self.restore_queued_messages_to_editor(false)?;
        if restored == 0 {
            self.show_status("No queued messages to restore");
        } else {
            self.show_status(&js_format!(
                "Restored {} queued message{} to editor",
                restored,
                if restored > 1 { "s" } else { "" }
            ));
        }
        Ok(())
    }

    pub(super) fn clear_all_queues(&self) -> (Vec<JsString>, Vec<JsString>) {
        let (mut steering, mut follow_up) = self.session().clear_queue();
        let compaction = std::mem::take(&mut *self.compaction_queued_messages.borrow_mut());
        steering.extend(
            compaction
                .iter()
                .filter(|message| message.mode == "steer")
                .map(|message| message.text.clone()),
        );
        follow_up.extend(
            compaction
                .into_iter()
                .filter(|message| message.mode == "followUp")
                .map(|message| message.text),
        );
        (steering, follow_up)
    }

    pub(super) fn restore_queued_messages_to_editor(&self, abort: bool) -> Result<usize, CallbackError> {
        let (steering, follow_up) = self.clear_all_queues();
        let queued: Vec<_> = steering.into_iter().chain(follow_up).collect();
        if queued.is_empty() {
            self.update_pending_messages_display();
            if abort {
                self.session().agent().abort();
            }
            return Ok(0);
        }
        let queued_text = JsString::join(queued.iter(), "\n\n");
        let current_text = self.editor().borrow().get_expanded_text()?;
        let text = JsString::join(
            [queued_text, current_text]
                .into_iter()
                .filter(|text| !text.trim().is_empty()),
            "\n\n",
        );
        self.editor().borrow_mut().set_text(&text)?;
        self.update_pending_messages_display();
        if abort {
            self.session().agent().abort();
        }
        Ok(queued.len())
    }

    pub(super) async fn cancel_streaming_and_submit_queued_messages(&self) -> Result<(), CallbackError> {
        let session = self.session();
        let compaction_queue_empty = self.compaction_queued_messages.borrow().is_empty();
        if session.pending_message_count() == 0 && compaction_queue_empty {
            self.update_pending_messages_display();
            return session.stop_turn().await.map_err(CallbackError::from);
        }
        let queued_text = {
            let mut queued = self.compaction_queued_messages.borrow_mut();
            let text = JsString::join(queued.iter().map(|message| message.text.clone()), "\n\n");
            queued.clear();
            text
        };
        let current = self.editor().borrow().get_expanded_text()?;
        let combined = JsString::join(
            [queued_text, current]
                .into_iter()
                .filter(|text| !text.trim().is_empty()),
            "\n\n",
        );
        self.editor().borrow_mut().set_text(&JsString::default())?;
        self.update_pending_messages_display();
        session
            .interrupt(&combined, pi_ai::types::InputSource::Interactive)
            .await
            .map_err(CallbackError::from)
    }
}

/// Writes the external editor draft readable only by its owner (mode 0600): the draft sits in the
/// shared temporary directory while the editor is open (user decision 2026-12-11).
#[cfg(unix)]
fn write_private_draft(path: &JsString, text: &JsString) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(encode_node_utf8(path))?
        .write_all(encode_node_utf8(text).as_bytes())
}

#[cfg(windows)]
fn write_private_draft(_path: &JsString, _text: &JsString) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "Private interactive drafts require a Unix terminal",
    ))
}
