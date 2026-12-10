use super::*;
use crate::core::bash_executor::BashResult;

impl InteractiveMode {
    pub(super) async fn handle_bash_command(&self, command: JsString, exclude_from_context: bool) {
        use crate::core::extensions::types::UserBashEvent;
        let session = self.session();
        let cwd = session.session_manager().get_cwd().clone();
        let Ok(interception) = session
            .extension_runner()
            .emit_user_bash(&UserBashEvent {
                command: command.clone(),
                exclude_from_context,
                cwd,
            })
            .await
        else {
            return;
        };
        let complete = interception
            .as_ref()
            .and_then(|event| event.result.as_ref())
            .map(|value| {
                pi_js_compat::js_json::from_value::<BashResult>(value)
                    .unwrap_or_else(|error| throw_uncaught(ERROR, format!("Invalid user_bash result: {error}")))
            });
        let bash = self.mount_bash_view(&session, &command, exclude_from_context, complete.is_some());
        match complete {
            Some(result) => self.finish_extension_bash_result(&session, &command, &bash, &result, exclude_from_context),
            None => {
                let operations = interception.and_then(|event| event.operations);
                self.run_user_bash(&session, &command, &bash, exclude_from_context, operations)
                    .await;
            }
        }
    }

    /// Adds the command's output view below the transcript, or to the pending area while a turn streams.
    fn mount_bash_view(
        &self,
        session: &AgentSession,
        command: &JsString,
        exclude_from_context: bool,
        already_complete: bool,
    ) -> ComponentRef {
        let render: Rc<dyn Fn()> = Rc::new({
            let ui = Rc::clone(&self.ui);
            move || ui.request_render()
        });
        let mut bash_component = BashExecutionComponent::new(
            command.clone(),
            render,
            exclude_from_context,
            BashExecutionOptions {
                show_elapsed: already_complete.then_some(false),
            },
        );
        bash_component.set_expanded(self.tool_output_expanded.get());
        let bash = component(bash_component);
        if session.is_streaming() {
            self.pending_messages_container.borrow_mut().add_child(Rc::clone(&bash));
            self.pending_bash_components.borrow_mut().push(Rc::clone(&bash));
        } else {
            self.chat_container.borrow_mut().add_child(Rc::clone(&bash));
        }
        self.active_bash_components.borrow_mut().push(Rc::clone(&bash));
        bash
    }

    /// An extension's `user_bash` handler already produced the result: show and record it.
    fn finish_extension_bash_result(
        &self,
        session: &AgentSession,
        command: &JsString,
        bash: &ComponentRef,
        result: &BashResult,
        exclude_from_context: bool,
    ) {
        self.append_bash_output(&result.output);
        Self::complete_bash_view(bash, result);
        session.record_bash_result(command, result, Some(exclude_from_context));
        self.invalidate_footer_after_bash_result(exclude_from_context);
        self.release_bash_view(bash);
        self.ui.request_render();
    }

    /// Runs the command, streaming chunks into the view through the UI request queue.
    async fn run_user_bash(
        &self,
        session: &AgentSession,
        command: &JsString,
        bash: &ComponentRef,
        exclude_from_context: bool,
        operations: Option<Arc<dyn crate::core::tools::bash::BashOperations>>,
    ) {
        self.set_prompt_activity(PromptActivitySource::Bash, true);
        self.ui.request_render();
        let result = session
            .execute_bash(
                command,
                Some(self.bash_chunk_forwarder()),
                crate::core::agent_session::ExecuteBashOptions {
                    exclude_from_context: Some(exclude_from_context),
                    operations,
                },
            )
            .await;
        // Flush the final queued chunk before dropping the active output target.
        if let Some(mode) = with_mode(self.ui_id.get(), |mode| mode) {
            mode.handle_ui_requests().await;
        }
        match result {
            Ok(result) => {
                self.invalidate_footer_after_bash_result(exclude_from_context);
                Self::complete_bash_view(bash, &result);
            }
            Err(error) => {
                if let Some(view) = bash
                    .borrow_mut()
                    .as_any_mut()
                    .and_then(|any| any.downcast_mut::<BashExecutionComponent>())
                {
                    view.set_complete(None, false, None, None);
                }
                self.show_error(&js_format!("Bash command failed: {}", error.message()));
            }
        }
        self.release_bash_view(bash);
        self.set_prompt_activity(PromptActivitySource::Bash, false);
        self.ui.request_render();
    }

    /// Queues each output chunk as a `UiRequest::BashOutput` for the UI loop.
    fn bash_chunk_forwarder(&self) -> crate::core::bash_executor::BashChunkCallback {
        let sender = self.ui_sender.clone();
        Arc::new(move |chunk| {
            sender
                .send(UiRequest::BashOutput(chunk.clone()))
                .map_err(|_| CallbackError::new("Interactive UI is not available"))
        })
    }

    fn release_bash_view(&self, bash: &ComponentRef) {
        self.active_bash_components
            .borrow_mut()
            .retain(|active| !Rc::ptr_eq(active, bash));
    }

    pub(super) fn invalidate_footer_after_bash_result(&self, excluded: bool) {
        if !self.session().is_streaming() && !excluded {
            self.footer.borrow_mut().invalidate();
        }
    }

    pub(super) fn complete_bash_view(component: &ComponentRef, result: &BashResult) {
        if let Some(view) = component
            .borrow_mut()
            .as_any_mut()
            .and_then(|any| any.downcast_mut::<BashExecutionComponent>())
        {
            view.set_complete(
                result.exit_code,
                result.cancelled,
                result
                    .truncated
                    .then(|| crate::core::tools::truncate::TruncationResult {
                        content: result.output.clone(),
                        truncated: true,
                        truncated_by: None,
                        total_lines: 0,
                        total_bytes: 0,
                        output_lines: 0,
                        output_bytes: 0,
                        last_line_partial: false,
                        first_line_exceeds_limit: false,
                        max_lines: 0.0,
                        max_bytes: 0.0,
                    }),
                result.full_output_path.clone(),
            );
        }
    }
}
