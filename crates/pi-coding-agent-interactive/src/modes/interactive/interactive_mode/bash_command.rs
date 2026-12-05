use super::*;

impl InteractiveMode {
    pub(super) async fn handle_bash_command(&self, command: JsString, exclude_from_context: bool) {
        use crate::core::extensions::types::UserBashEvent;
        let session = self.session();
        let cwd = session.session_manager().get_cwd().clone();
        let interception = match session
            .extension_runner()
            .emit_user_bash(&UserBashEvent {
                command: command.clone(),
                exclude_from_context,
                cwd,
            })
            .await
        {
            Ok(interception) => interception,
            Err(_) => return,
        };
        let complete = interception
            .as_ref()
            .and_then(|event| event.result.as_ref())
            .map(|value| {
                pi_js_compat::js_json::from_value::<crate::core::bash_executor::BashResult>(value)
                    .unwrap_or_else(|error| throw_uncaught(ERROR, format!("Invalid user_bash result: {error}")))
            });
        let render: Rc<dyn Fn()> = Rc::new({
            let ui = Rc::clone(&self.ui);
            move || ui.request_render()
        });
        let mut bash_component = BashExecutionComponent::new(
            command.clone(),
            render,
            exclude_from_context,
            BashExecutionOptions {
                show_elapsed: complete.as_ref().map(|_| false),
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
        if let Some(result) = complete {
            self.append_bash_output(&result.output);
            Self::complete_bash_view(&bash, &result);
            session.record_bash_result(&command, &result, Some(exclude_from_context));
            self.invalidate_footer_after_bash_result(exclude_from_context);
            self.active_bash_components
                .borrow_mut()
                .retain(|active| !Rc::ptr_eq(active, &bash));
            self.ui.request_render();
            return;
        }
        self.set_prompt_activity(PromptActivitySource::Bash, true);
        self.ui.request_render();
        let sender = self.ui_sender.clone();
        let on_chunk: crate::core::bash_executor::BashChunkCallback = Arc::new(move |chunk| {
            sender
                .send(UiRequest::BashOutput(chunk.clone()))
                .map_err(|_| CallbackError::new("Interactive UI is not available"))
        });
        let result = session
            .execute_bash(
                &command,
                Some(on_chunk),
                crate::core::agent_session::ExecuteBashOptions {
                    exclude_from_context: Some(exclude_from_context),
                    operations: interception.and_then(|event| event.operations),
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
                Self::complete_bash_view(&bash, &result);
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
        self.active_bash_components
            .borrow_mut()
            .retain(|active| !Rc::ptr_eq(active, &bash));
        self.set_prompt_activity(PromptActivitySource::Bash, false);
        self.ui.request_render();
    }

    pub(super) fn invalidate_footer_after_bash_result(&self, excluded: bool) {
        if !self.session().is_streaming() && !excluded {
            self.footer.borrow_mut().invalidate();
        }
    }

    pub(super) fn complete_bash_view(component: &ComponentRef, result: &crate::core::bash_executor::BashResult) {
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
