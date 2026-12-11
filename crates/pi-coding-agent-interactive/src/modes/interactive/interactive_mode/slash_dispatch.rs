use super::*;

impl InteractiveMode {
    pub(super) fn is_extension_command(&self, text: &JsString) -> bool {
        let Some(command) = text.strip_prefix('/') else {
            return false;
        };
        // `/^\/(\S*)/`: the name ends at the first whitespace, so `/ name` has an empty name.
        let name = command
            .units()
            .split(|unit| pi_js_compat::string::is_js_whitespace_unit(*unit))
            .next()
            .map(|part| JsString::from_utf16(part.to_vec()))
            .unwrap_or_default();
        self.session().extension_runner().get_command(name).is_some()
    }

    pub(super) async fn handle_slash_command(&self, name: &JsString, args: &JsString) -> Result<bool, CallbackError> {
        // Built-in command names are ASCII; any other name is an extension command or template.
        let Ok(command) = name.to_utf8() else {
            return Ok(false);
        };
        let accepts_arguments = matches!(
            command.as_str(),
            "model" | "export" | "import" | "cd" | "name" | "compact" | "login"
        );
        if !args.is_empty() && !accepts_arguments {
            return Ok(false);
        }
        // Clear the editor before awaiting these long-running commands, so a draft typed meanwhile
        // survives; the remaining built-ins clear after they finish.
        let clears_before = matches!(
            command.as_str(),
            "scoped-models" | "model" | "clone" | "new" | "compact" | "reload"
        ) || (command == "login" && !args.is_empty());
        if clears_before {
            self.clear_editor()?;
        }
        if command == "continue" {
            if self.session().is_streaming() {
                self.cancel_streaming_and_submit_queued_messages().await?;
                return Ok(true);
            }
            self.clear_editor()?;
            if let Err(error) = self.session().continue_run().await {
                self.show_error(error.message());
            }
        } else if !self.dispatch_slash_command(&command, args).await? {
            return Ok(false);
        }
        if !clears_before {
            self.clear_editor()?;
        }
        Ok(true)
    }

    async fn dispatch_slash_command(&self, command: &str, args: &JsString) -> Result<bool, CallbackError> {
        match command {
            "model" => {
                let search = (!args.is_empty()).then(|| args.to_owned());
                self.handle_model_command(search).await?;
            }
            "export" => {
                self.handle_export_command(js_format!("/export {}", args)).await;
            }
            "import" => {
                self.handle_import_command(js_format!("/import {}", args)).await?;
            }
            "cd" => {
                self.handle_cd_command(js_format!("/cd {}", args)).await;
            }
            "name" => self.handle_name_command(args)?,
            "login" => {
                if args.is_empty() {
                    self.show_oauth_selector(false);
                } else {
                    self.handle_login_command(args).await;
                }
            }
            "compact" => {
                let instructions = (!args.is_empty()).then(|| JsString::from(args));
                self.handle_compact_command(instructions).await;
            }
            _ => return self.dispatch_no_argument_command(command).await,
        }
        Ok(true)
    }

    async fn dispatch_no_argument_command(&self, command: &str) -> Result<bool, CallbackError> {
        match command {
            "share" => {
                self.handle_share_command().await;
            }
            "copy" => {
                self.handle_copy_command().await;
            }
            "unname" => self.handle_unname_command()?,
            "clone" => self.handle_clone_command().await?,
            "new" => self.handle_clear_command().await,
            "reload" => self.handle_reload_command().await,
            "scoped-models" => {
                self.show_models_selector()?;
            }
            "changelog" => self.handle_changelog_command()?,
            _ => return Ok(self.dispatch_simple_slash_command(command)),
        }
        Ok(true)
    }

    fn dispatch_simple_slash_command(&self, command: &str) -> bool {
        match command {
            "hotkeys" => self.handle_hotkeys_command(),
            "settings" => {
                self.show_settings_selector();
            }
            "session" => self.handle_session_command(),
            "tools" => self.handle_tools_command(),
            "extensions" => self.handle_extensions_command(),
            "fork" => self.show_user_message_selector(),
            "tree" => self.show_tree_selector(None, None),
            "trust" => self.show_trust_selector(),
            "logout" => self.show_oauth_selector(true),
            "resume" => self.show_session_selector(),
            "agents" => self.show_agent_switcher(),
            "quit" => self.shutdown_requested.set(true),
            "arminsayshi" => self.handle_armin_says_hi(),
            "dementedelves" => self.handle_demented_delves(),
            // Extension commands and templates reach `session.prompt` like ordinary text.
            _ => return false,
        }
        true
    }

    pub(super) fn to_settings_queue_mode(mode: QueueMode) -> SteeringMode {
        match mode {
            QueueMode::All => SteeringMode::All,
            QueueMode::OneAtATime => SteeringMode::OneAtATime,
        }
    }

    pub(super) fn to_harness_queue_mode(mode: SteeringMode) -> QueueMode {
        match mode {
            SteeringMode::All => QueueMode::All,
            SteeringMode::OneAtATime => QueueMode::OneAtATime,
        }
    }

    pub(super) fn rebuild_chat_from_messages(&self) {
        self.chat_container.borrow_mut().clear();
        let entries = self.session().session_manager().build_context_entries();
        self.render_session_entries(&entries);
    }

    pub(super) async fn handle_clear_command(&self) {
        if let Err(error) = self.end_running_turn_for_user_transition().await {
            self.show_error(&error.message);
            return;
        }
        self.stop_working_loader();
        self.status_container.borrow_mut().clear();
        let runtime = self.runtime.clone();
        match runtime
            .new_session(crate::core::agent_session_runtime::NewSessionOptions {
                parent_session: None,
                setup: None,
                with_session: None,
            })
            .await
        {
            Ok(result) if !result.cancelled => {
                // The runtime rebind already rendered the new session, its resources and diagnostics.
                let mut chat = self.chat_container.borrow_mut();
                chat.add_child(component(Spacer::new(1)));
                chat.add_child(component(Text::new(
                    with_theme(|theme| theme.fg(ThemeColor::Accent, "\u{2713} New session started")),
                    1,
                    1,
                )));
                drop(chat);
                self.ui.request_render();
            }
            Ok(_) => {}
            Err(error) => self.handle_fatal_runtime_error(&JsString::from("Failed to create session"), error),
        }
    }

    pub(super) async fn show_extension_confirm(&self, title: &JsString, message: &JsString) -> bool {
        let (respond, receiver) = tokio::sync::oneshot::channel();
        let _ = self.ui_sender.send(UiRequest::Confirm {
            title: title.to_owned(),
            message: message.to_owned(),
            timeout: None,
            signal: None,
            respond,
        });
        receiver.await.unwrap_or(false)
    }

    pub(super) fn set_extension_status(&self, key: &JsString, text: Option<ExtensionStatus>) {
        self.footer_data_provider.set_extension_status(key, text);
        self.footer.borrow_mut().invalidate();
        self.ui.request_render();
    }
}
