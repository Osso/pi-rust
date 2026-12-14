use super::*;

impl InteractiveMode {
    /// Installs synchronous TUI callbacks that enqueue async work.
    pub(super) fn bind_callbacks(self: &Rc<Self>) {
        let mode = Rc::clone(self);
        self.default_editor.borrow_mut().editor_mut().on_submit = Some(Rc::new(move |text: &JsString| {
            mode.actions.borrow_mut().push_back(ModeAction::Submit(text.to_owned()));
        }));

        let mode = Rc::clone(self);
        self.default_editor.borrow_mut().editor_mut().on_change = Some(Rc::new(move |text: &JsString| {
            let bash = text.trim_start().starts_with('!');
            if mode.is_bash_mode.replace(bash) != bash {
                mode.actions.borrow_mut().push_back(ModeAction::RefreshEditorBorder);
            }
        }));

        let mode = Rc::clone(self);
        self.default_editor.borrow_mut().on_escape = Some(Rc::new(move || {
            mode.handle_editor_escape()
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        }));
        let mode = Rc::clone(self);
        self.default_editor.borrow_mut().on_ctrl_d = Some(Rc::new(move || {
            mode.handle_ctrl_d()
                .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        }));

        self.bind_editor_actions();
        self.bind_session_actions();
        self.register_agent_slot_key_handlers();
        self.register_global_agent_slot_input_handler();
        self.register_global_interrupt_input_handler();

        let mode = Rc::clone(self);
        let debug_handler: Rc<dyn Fn()> = Rc::new(move || {
            let mode = Rc::clone(&mode);
            tokio::task::spawn_local(async move {
                if let Err(error) = mode.session().prompt("/debug", PromptOptions::default()).await {
                    mode.show_error(error.message());
                }
            });
        });
        *self.debug_handler.borrow_mut() = Some(Rc::clone(&debug_handler));
        self.ui.set_on_debug(debug_handler);
        self.update_editor_border_color();
    }

    pub(super) fn editor_action<Outcome: EditorActionOutcome>(
        mode: &Rc<Self>,
        handler: impl Fn(&Self) -> Outcome + 'static,
    ) -> AppActionHandler {
        let mode = Rc::clone(mode);
        Rc::new(move || handler(&mode).handled())
    }

    pub(super) fn bind_editor_actions(self: &Rc<Self>) {
        self.default_editor.borrow_mut().on_action(
            "app.clear",
            Self::editor_action(self, |mode| {
                mode.handle_ctrl_c()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error))
            }),
        );
        self.default_editor.borrow_mut().on_action("app.suspend", {
            let mode = Rc::clone(self);
            Rc::new(move || {
                mode.handle_ctrl_z();
                true
            })
        });
        let paste_mode = Rc::clone(self);
        self.default_editor.borrow_mut().on_paste_image = Some(Rc::new(move || {
            let mode = Rc::clone(&paste_mode);
            tokio::task::spawn_local(async move {
                mode.handle_clipboard_paste();
            });
        }));
        self.default_editor.borrow_mut().on_action(
            "app.thinking.cycle",
            Self::editor_action(self, InteractiveMode::cycle_thinking_level),
        );
        self.default_editor.borrow_mut().on_action(
            "app.model.cycleForward",
            Self::editor_action(self, |mode| {
                mode.actions
                    .borrow_mut()
                    .push_back(ModeAction::CycleModel(CycleDirection::Forward));
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.model.cycleBackward",
            Self::editor_action(self, |mode| {
                mode.actions
                    .borrow_mut()
                    .push_back(ModeAction::CycleModel(CycleDirection::Backward));
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.model.select",
            Self::editor_action(self, |mode| {
                mode.show_model_selector(None)
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.tools.expand",
            Self::editor_action(self, |mode| {
                mode.toggle_tool_output_expansion()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.tool.background",
            Self::editor_action(self, |mode| {
                mode.detach_running_tool()
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error))
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.thinking.toggle",
            Self::editor_action(self, InteractiveMode::toggle_thinking_block_visibility),
        );
        self.default_editor.borrow_mut().on_action(
            "app.editor.external",
            Self::editor_action(self, |mode| {
                mode.actions.borrow_mut().push_back(ModeAction::ExternalEditor);
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.message.followUp",
            Self::editor_action(self, |mode| {
                mode.actions.borrow_mut().push_back(ModeAction::FollowUp);
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.message.dequeue",
            Self::editor_action(self, |mode| {
                mode.actions.borrow_mut().push_back(ModeAction::Dequeue);
            }),
        );
    }

    pub(super) fn bind_session_actions(self: &Rc<Self>) {
        self.default_editor.borrow_mut().on_action(
            "app.session.new",
            Self::editor_action(self, |mode| {
                mode.actions.borrow_mut().push_back(ModeAction::NewSession);
            }),
        );
        self.default_editor.borrow_mut().on_action(
            "app.session.tree",
            Self::editor_action(self, |mode| mode.show_tree_selector(None, None)),
        );
        self.default_editor.borrow_mut().on_action(
            "app.session.fork",
            Self::editor_action(self, super::InteractiveMode::show_user_message_selector),
        );
        self.default_editor.borrow_mut().on_action(
            "app.session.resume",
            Self::editor_action(self, super::InteractiveMode::show_session_selector),
        );
        self.default_editor.borrow_mut().on_action(
            "app.agent.select",
            Self::editor_action(self, InteractiveMode::show_agent_switcher),
        );
    }

    /// Initializes the TUI, resources, extensions, and initial messages.
    pub async fn init(self: &Rc<Self>) -> Result<(), CallbackError> {
        if self.is_initialized.get() {
            return Ok(());
        }
        ACTIVE_INTERACTIVE_MODE.with(|slot| *slot.borrow_mut() = Some(Rc::downgrade(self)));

        self.register_signal_handlers();

        self.bind_callbacks();

        self.initialize_runtime_resources()?;
        self.print_model_scope()?;
        self.render_widgets();
        self.mount_interactive_tui();
        let editor_ref = Rc::clone(&self.editor_handle.borrow());
        self.ui.set_focus(Some(editor_ref));
        self.ui
            .start()
            .map_err(|error| CallbackError::from_error(error.to_string().into(), error))?;
        self.is_initialized.set(true);
        self.subscribe_to_multi_agent_store();
        self.update_terminal_current_directory();
        self.theme_controller.borrow_mut().apply_from_settings();
        self.render_widgets();
        self.build_header();
        self.rebind_current_session(false).await?;
        self.render_initial_messages();
        self.subscribe_to_ui_changes();
        self.update_available_provider_count()?;
        self.update_ui_shared();
        self.ui.request_render();
        // A reopened session has no wake signal for mail queued while it was closed.
        self.session().wake_runtime_mailbox();
        Ok(())
    }

    fn initialize_runtime_resources(&self) -> Result<(), CallbackError> {
        let http_idle_timeout_ms = self
            .settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_http_idle_timeout_ms)
            .map_err(CallbackError::from)?;
        let fetch = crate::core::http_dispatcher::configure_http_dispatcher(http_idle_timeout_ms as f64)?;
        *self.http_fetch.borrow_mut() = Some(fetch);

        // Load changelog (only show new entries, skip for resumed sessions).
        *self.changelog_markdown.borrow_mut() = self.get_changelog_for_display().map_err(CallbackError::from)?;
        let fd_path = crate::utils::tools_manager::ensure_tool(crate::utils::tools_manager::Tool::Fd, false);
        crate::utils::tools_manager::ensure_tool(crate::utils::tools_manager::Tool::Rg, false);
        *self.fd_path.borrow_mut() = fd_path;
        Ok(())
    }

    pub(super) fn subscribe_to_ui_changes(self: &Rc<Self>) {
        let mode = Rc::downgrade(self);
        crate::modes::interactive::theme::on_theme_change(Rc::new(move || {
            if let Some(mode) = mode.upgrade() {
                mode.ui.invalidate();
                mode.update_editor_border_color();
                mode.ui.request_render();
            }
        }));
        let sender = self.ui_sender.clone();
        *self.branch_change_subscription.borrow_mut() = Some(self.footer_data_provider.on_branch_change(move || {
            sender
                .send(UiRequest::RequestRender)
                .map_err(|_| CallbackError::new("Interactive UI is not available"))
        }));
    }

    pub(super) fn print_model_scope(&self) -> Result<(), CallbackError> {
        use std::io::Write;

        let models = self.session().scoped_models();
        let quiet = self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_quiet_startup);
        if models.is_empty() || (quiet && !self.options.verbose) {
            return Ok(());
        }
        let names = models.iter().map(|entry| match entry.thinking_level {
            Some(level) => js_format!("{}:{}", entry.model.id, level.as_str()),
            None => entry.model.id.as_str().into(),
        });
        let hint = self.model_cycle_hint();
        let line = with_theme(|theme| {
            theme.fg(
                ThemeColor::Dim,
                &js_format!("Model scope: {}{}", JsString::join(names, ", "), hint),
            )
        });
        std::io::stdout()
            .write_all(encode_node_utf8(&js_format!("{}\n", line)).as_bytes())
            .map_err(|error| {
                CallbackError::from(pi_js_compat::node_error::NativeNodeError::from(
                    pi_js_compat::node_fs::node_file_write_error_record(&error),
                ))
            })
    }

    pub(super) fn model_cycle_hint(&self) -> JsString {
        use crate::modes::interactive::components::keybinding_hints::{KeyTextFormatOptions, format_key_text};
        let keys = self.keybindings.get_keys("app.model.cycleForward");
        if keys.is_empty() {
            return JsString::default();
        }
        let keys = format_key_text(JsString::join(keys, "/"), KeyTextFormatOptions { capitalize: true });
        with_theme(|theme| theme.fg(ThemeColor::Muted, &js_format!(" ({} to cycle)", keys)))
    }

    pub(super) fn update_ui_shared(&self) {
        let terminal = self.ui.terminal();
        let terminal = terminal.borrow();
        self.ui_shared
            .rows
            .store(terminal.rows(), std::sync::atomic::Ordering::Relaxed);
        self.ui_shared
            .columns
            .store(terminal.columns(), std::sync::atomic::Ordering::Relaxed);
    }

    pub(super) fn build_header(&self) {
        let mut header = self.header_container.borrow_mut();
        header.clear();
        let quiet = self.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_quiet_startup);
        if !self.options.verbose && quiet {
            let view = component(Text::new("", 0, 0));
            *self.built_in_header.borrow_mut() = Some(MountedHeader {
                component: view.clone(),
                set_expanded: None,
            });
            header.add_child(view);
            return;
        }
        let logo = with_theme(|theme| {
            theme.bold(theme.fg(ThemeColor::Accent, &crate::config::package_config().app_name))
                + theme.fg(ThemeColor::Dim, &js_format!(" v{}", self.version))
        });
        let onboarding = with_theme(|theme| {
            theme.fg(
                ThemeColor::Dim,
                "Pi can explain its own features and look up its docs. Ask it how to use or extend Pi.",
            )
        });
        let collapsed = js_format!("{}\n{}\n\n{}", logo, Self::compact_startup_instructions(), onboarding);
        let expanded = js_format!("{}\n{}\n\n{}", logo, Self::expanded_startup_instructions(), onboarding);
        let view = component(ExpandableText::new(
            move || collapsed.clone(),
            move || expanded.clone(),
            self.startup_expansion_state(),
            1,
            0,
        ));
        *self.built_in_header.borrow_mut() = Some(MountedHeader {
            component: view.clone(),
            set_expanded: Some(Self::expandable_text_setter(&view)),
        });
        header.add_child(component(Spacer::new(1)));
        header.add_child(view);
        header.add_child(component(Spacer::new(1)));
    }

    fn expandable_text_setter(view: &ComponentRef) -> HeaderExpansionHandler {
        let view = view.clone();
        Rc::new(move |expanded| {
            let mut view = view.borrow_mut();
            let text = view
                .as_any_mut()
                .and_then(|view| view.downcast_mut::<ExpandableText>())
                .expect("built-in expandable header retains its type");
            text.set_expanded(expanded);
            Ok(())
        })
    }

    /// Compact hint row plus the help line; hints for actions without a key are omitted.
    fn compact_startup_instructions() -> JsString {
        let separator = with_theme(|theme| theme.fg(ThemeColor::Muted, " · "));
        let hints = [
            bound_key_hint(&["app.interrupt"], "interrupt"),
            bound_key_hint(&["app.clear", "app.exit"], "clear/exit"),
            Some(raw_key_hint("/", "commands")),
            Some(raw_key_hint("!", "bash")),
            bound_key_hint(&["app.tools.expand"], "more"),
        ];
        let row = hints.into_iter().flatten().reduce(|row, hint| row + &separator + hint);
        let mut lines = vec![row.unwrap_or_default()];
        let expand_keys = bound_key_texts(&["app.tools.expand"], KeyTextFormatOptions::default());
        if let Some(expand_key) = expand_keys.first() {
            let help = js_format!("Press {} to show full startup help and loaded resources.", expand_key);
            lines.push(with_theme(|theme| theme.fg(ThemeColor::Dim, &help)));
        }
        JsString::join(lines, "\n")
    }

    pub(super) fn expanded_startup_instructions() -> JsString {
        let clear_keys = bound_key_texts(&["app.clear"], KeyTextFormatOptions::default());
        let hints = [
            bound_key_hint(&["app.interrupt"], "to interrupt"),
            bound_key_hint(&["app.clear"], "to clear"),
            clear_keys
                .first()
                .map(|key| raw_key_hint(js_format!("{} twice", key), "to exit")),
            bound_key_hint(&["app.exit"], "to exit (empty)"),
            bound_key_hint(&["app.suspend"], "to suspend"),
            bound_key_hint(&["tui.editor.deleteToLineEnd"], "to delete to end"),
            bound_key_hint(&["app.thinking.cycle"], "to cycle thinking level"),
            bound_key_hint(
                &["app.model.cycleForward", "app.model.cycleBackward"],
                "to cycle models",
            ),
            bound_key_hint(&["app.model.select"], "to select model"),
            bound_key_hint(&["app.tools.expand"], "to expand tools"),
            bound_key_hint(&["app.tool.background"], "to background tools"),
            bound_key_hint(&["app.thinking.toggle"], "to expand thinking"),
            bound_key_hint(&["app.editor.external"], "for external editor"),
            Some(raw_key_hint("/", "for commands")),
            Some(raw_key_hint("!", "to run bash")),
            Some(raw_key_hint("!!", "to run bash (no context)")),
            bound_key_hint(&["app.message.followUp"], "to queue follow-up"),
            bound_key_hint(&["app.message.dequeue"], "to edit all queued messages"),
            bound_key_hint(&["app.clipboard.pasteImage"], "to paste image"),
            Some(raw_key_hint("drop files", "to attach")),
        ];
        JsString::join(hints.into_iter().flatten(), "\n")
    }

    pub(super) async fn bind_extensions(self: &Rc<Self>) -> Result<(), CallbackError> {
        let session = self.session();
        let ui_context = self.ui_context();
        let footer_data = Arc::clone(&self.footer_data_provider);
        let sender = self.ui_sender.clone();
        let abort_sender = sender.clone();
        let shutdown_sender = sender.clone();
        let actions = Self::extension_command_actions(&session, &sender);

        session
            .bind_extensions(crate::core::agent_session::ExtensionBindings {
                ui_context: Some(ui_context),
                footer_data: Some(footer_data),
                mode: Some(crate::core::extensions::types::ExtensionMode::Tui),
                control_db_path: self.options.control_db_path.clone(),
                worker_rpc: None,
                command_context_actions: Some(actions),
                abort_handler: Some(Arc::new(move || {
                    let _ = abort_sender.send(UiRequest::AbortAndRestoreQueued);
                })),
                shutdown_handler: Some(Arc::new(move || {
                    let _ = shutdown_sender.send(UiRequest::ShutdownRequested);
                })),
                on_error: Some(Arc::new({
                    let sender = sender.clone();
                    move |error| {
                        let _ = sender.send(UiRequest::ShowExtensionError {
                            extension_path: error.extension_path.clone(),
                            error: error.error.clone(),
                            stack: error.stack.clone(),
                        });
                    }
                })),
            })
            .await
            .map_err(CallbackError::from)?;
        let registered = session
            .resource_loader()
            .get_themes()
            .themes
            .into_iter()
            .map(Arc::new)
            .collect();
        crate::modes::interactive::theme::set_registered_themes(registered)
            .map_err(|error| CallbackError::from_error(error.message(), error))?;
        self.setup_autocomplete_provider();
        self.setup_extension_shortcuts();
        self.show_loaded_resources(false, true)?;
        self.show_startup_notices_if_needed();
        self.footer.borrow_mut().invalidate();
        self.ui.request_render();
        Ok(())
    }

    pub(super) fn extension_command_actions(
        session: &AgentSession,
        sender: &std::sync::mpsc::Sender<UiRequest>,
    ) -> crate::core::extensions::types::ExtensionCommandContextActions {
        crate::core::extensions::types::ExtensionCommandContextActions {
            show_approval_selector: {
                let sender = sender.clone();
                Arc::new(move || {
                    let _ = sender.send(UiRequest::ShowApprovalSelector);
                    Ok(())
                })
            },
            show_sandbox_selector: {
                let sender = sender.clone();
                Arc::new(move || {
                    let _ = sender.send(UiRequest::ShowSandboxSelector);
                    Ok(())
                })
            },
            wait_for_idle: {
                let session = session.clone();
                Arc::new(move || {
                    let session = session.clone();
                    Box::pin(async move {
                        session.wait_for_idle().await;
                    })
                })
            },
            new_session: {
                let sender = sender.clone();
                Arc::new(move |options| {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeNewSession { options, respond });
                    Box::pin(await_ui_response(receiver))
                })
            },
            fork: {
                let sender = sender.clone();
                Arc::new(move |entry_id, options| {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeFork {
                        entry_id,
                        options,
                        respond,
                    });
                    Box::pin(await_ui_response(receiver))
                })
            },
            navigate_tree: {
                let sender = sender.clone();
                Arc::new(move |entry_id, options| {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeNavigateTree {
                        entry_id,
                        options,
                        respond,
                    });
                    Box::pin(await_ui_response(receiver))
                })
            },
            switch_session: {
                let sender = sender.clone();
                Arc::new(move |path, options| {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeSwitchSession { path, options, respond });
                    Box::pin(await_ui_response(receiver))
                })
            },
            reload: {
                let sender = sender.clone();
                Arc::new(move || {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeReload { respond });
                    Box::pin(async move {
                        let _ = receiver.await;
                        Ok(())
                    })
                })
            },
            restart: {
                let sender = sender.clone();
                Arc::new(move |options| {
                    let (respond, receiver) = tokio::sync::oneshot::channel();
                    let _ = sender.send(UiRequest::RuntimeRestart { options, respond });
                    Box::pin(async move {
                        receiver.await.unwrap_or_else(|_| {
                            Err(crate::core::extensions::types::HandlerError::new(
                                "Agent session runtime is not available",
                            ))
                        })
                    })
                })
            },
        }
    }

    pub(super) fn setup_extension_shortcuts(&self) {
        let runner = self.session().extension_runner();
        let shortcuts = runner.get_shortcuts(&self.keybindings.get_effective_config());
        if shortcuts.is_empty() {
            return;
        }
        let mode_id = self.ui_id.get();
        self.default_editor.borrow_mut().on_extension_shortcut = Some(Rc::new(move |data| {
            let Some((_, shortcut)) = shortcuts.iter().find(|(key, _)| pi_tui::keys::matches_key(data, *key)) else {
                return false;
            };
            let handler = shortcut.handler.clone();
            let context = runner.create_context();
            tokio::task::spawn_local(async move {
                if let Err(error) = handler(context).await {
                    with_mode(mode_id, |mode| {
                        mode.show_error(&js_format!("Shortcut handler error: {}", error.message))
                    });
                }
            });
            true
        }));
    }
}
