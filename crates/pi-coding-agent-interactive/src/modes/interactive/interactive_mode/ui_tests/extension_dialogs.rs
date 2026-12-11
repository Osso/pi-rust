use super::*;

#[tokio::test(flavor = "current_thread")]
async fn extension_select_dialog_resolves_and_restores_editor() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            let ui = mode.ui_context();
            let selection = Rc::new(RefCell::new(None));
            let result = Rc::clone(&selection);
            let handle = tokio::task::spawn_local(async move {
                let value = ui
                    .select(
                        &JsString::from("Pick"),
                        &[JsString::from("one"), JsString::from("two")],
                        None,
                    )
                    .await
                    .expect("select result");
                *result.borrow_mut() = value;
            });
            for _ in 0..50 {
                mode.handle_ui_requests().await;
                let mounted = mode
                    .editor_container
                    .borrow()
                    .children()
                    .first()
                    .is_some_and(|child| !Rc::ptr_eq(child, &mode.editor_handle.borrow()));
                if mounted {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let selector = mode
                .editor_container
                .borrow()
                .children()
                .first()
                .cloned()
                .expect("selector mounted");
            selector.borrow_mut().handle_input(&JsString::from("\r"));
            for _ in 0..50 {
                mode.handle_ui_requests().await;
                if selection.borrow().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let _ = handle.await;
            assert_eq!(selection.borrow().as_ref(), Some(&JsString::from("one")));
            assert_eq!(mode.editor_container.borrow().children().len(), 1);
            let _ = pump(&mode, &mut events, &terminal, |_| true).await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_confirm_toggles_tool_output_without_closing() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.chat_container
                .borrow_mut()
                .add_child(component(ExpandableText::new(
                    || "collapsed tool output".into(),
                    || "expanded tool output".into(),
                    false,
                    0,
                    0,
                )));
            assert!(chat_text(&mode).contains("collapsed tool output"));

            let ui = mode.ui_context();
            let result = ui.confirm(&"Confirm".into(), &"Continue?".into(), None);
            mode.handle_ui_requests().await;
            let dialog = mode.ui.get_focused_component().unwrap();

            dialog.borrow_mut().handle_input(&"\x0f".into()); // Ctrl+O
            assert!(chat_text(&mode).contains("expanded tool output"));
            assert!(Rc::ptr_eq(&dialog, &mode.ui.get_focused_component().unwrap()));

            dialog.borrow_mut().handle_input(&"\x0f".into());
            assert!(chat_text(&mode).contains("collapsed tool output"));
            dialog.borrow_mut().handle_input(&"\r".into());
            assert!(result.await.unwrap());
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn timed_extension_dialogs_count_down_and_expire_without_input() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let editor = mode.ui.get_focused_component().unwrap();
            mode.editor().borrow_mut().set_text(&"original draft".into()).unwrap();
            let ui = mode.ui_context();
            let timeout = |millis| ExtensionUiDialogOptions {
                timeout: Some(millis),
                ..Default::default()
            };

            let input = ui.input(&"Timed input".into(), None, Some(&timeout(1_000.0)));
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            assert!(terminal.borrow().output().contains("Timed input (1s)"));

            let confirm = ui.confirm(&"Timed confirm".into(), &"Continue?".into(), Some(&timeout(3_000.0)));
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            assert!(terminal.borrow().output().contains("Continue? (3s)"));

            let select = ui.select(&"Timed select".into(), &["one".into()], Some(&timeout(2_000.0)));
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            assert!(terminal.borrow().output().contains("Timed select (2s)"));
            let select_dialog = mode.ui.get_focused_component().unwrap();
            terminal.borrow_mut().writes.clear();

            tokio::time::sleep(Duration::from_millis(1_050)).await;
            mode.poll_timers();
            mode.ui.flush_pending().unwrap();
            assert!(terminal.borrow().output().contains("Timed select (1s)"));
            assert!(Rc::ptr_eq(&select_dialog, &mode.ui.get_focused_component().unwrap()));
            assert_eq!(
                tokio::time::timeout(Duration::ZERO, input)
                    .await
                    .expect("covered input must expire")
                    .unwrap(),
                None
            );
            terminal.borrow_mut().writes.clear();

            tokio::time::sleep(Duration::from_millis(1_050)).await;
            mode.poll_timers();
            mode.ui.flush_pending().unwrap();
            assert!(terminal.borrow().output().contains("Continue? (1s)"));
            assert_eq!(
                tokio::time::timeout(Duration::ZERO, select)
                    .await
                    .expect("selector must expire")
                    .unwrap(),
                None
            );

            tokio::time::sleep(Duration::from_millis(1_050)).await;
            mode.poll_timers();
            mode.ui.flush_pending().unwrap();
            assert!(
                !tokio::time::timeout(Duration::ZERO, confirm)
                    .await
                    .expect("confirmation must expire")
                    .unwrap()
            );
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "original draft");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn question_other_pastes_screenshot_into_tool_content() {
    use pi_ai::providers::faux::{FauxContent, FauxResponseStep, faux_tool_call};
    use pi_ai::types::{ImageContent, Message, TextOrImageContent};
    use pi_js_compat::js_json as json;

    tokio::task::LocalSet::new().run_until(async {
        let (mode, terminal, faux, _temp) = build_mode_with_loader(StaticResourceLoader::new(), Some(vec!["ask_questions".into()])).await;
        let mut events = start(&mode).await;
        let image = ImageContent::new("aW1hZ2U=", "image/png");
        *mode.ui_shared.question_clipboard_image.lock().unwrap() = Some(image.clone());
        let call = faux_tool_call("ask_questions", json!({"blocking":true,"questions":[{"question":"What do you see?","options":[{"label":"Blue"},{"label":"Red"}]}]}).into_object().unwrap(), Some("screenshot".into()));
        let mut assistant = faux_assistant_message(FauxContent::Blocks(vec![call]), Default::default());
        assistant.stop_reason = pi_ai::types::StopReason::ToolUse;
        let captured = Arc::new(Mutex::new(None));
        let output = captured.clone();
        faux.set_responses(vec![assistant.into(), FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            let output = output.clone();
            Box::pin(async move {
                *output.lock().unwrap() = context.messages.iter().find_map(|message| match message {
                    Message::ToolResult(result) if result.tool_call_id == "screenshot" => Some(result.content.clone()),
                    _ => None,
                });
                Ok(faux_assistant_message("Received screenshot", Default::default()))
            })
        }))]);
        let session = mode.session();
        let running = tokio::task::spawn_local(async move { session.prompt("Ask for a screenshot", PromptOptions::default()).await });
        pump(&mode, &mut events, &terminal, |output| output.contains("What do you see?")).await;
        for key in ["\x1b[B", "\x1b[B", "\r", "\x16"] {
            terminal.borrow_mut().send_input(key);
            mode.ui.process_events();
        }
        mode.ui.render_now().unwrap();
        assert!(terminal.borrow().output().contains("[image 1]"));
        terminal.borrow_mut().send_input("\r");
        mode.ui.process_events();
        pump(&mode, &mut events, &terminal, |output| output.contains("Received screenshot")).await;
        running.await.unwrap().unwrap();
        let content = captured.lock().unwrap().take().expect("tool result sent to model");
        assert!(content.contains(&TextOrImageContent::Image(image)));
        assert!(content.iter().any(|block| matches!(block, TextOrImageContent::Text(text) if text.text.contains("What do you see? → [image 1]"))));
        mode.stop().unwrap();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn supervisor_answer_closes_visible_and_covered_questions_before_render() {
    tokio::task::LocalSet::new()
        .run_until(exercise_supervisor_answer_closes_visible_and_covered_questions_before_render())
        .await;
}

async fn exercise_supervisor_answer_closes_visible_and_covered_questions_before_render() {
    use pi_js_compat::js_json as json;

    let settings = SettingsManager::in_memory(
        json!({"supervisor":{"sessionId":"test-supervisor"}})
            .into_object()
            .unwrap(),
        SettingsManagerCreateOptions::default(),
    );
    let (mode, terminal, _faux, _temp) = build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
    let events = start(&mode).await;
    let editor = mode.ui.get_focused_component().unwrap();
    mode.editor().borrow_mut().set_text(&"original draft".into()).unwrap();
    let context = mode.session().extension_runner().create_context();
    let mut probe = SupervisorQuestionProbe {
        db: context.control_db_path().unwrap().unwrap(),
        ui: context.ui().unwrap(),
        claim: JsString::from("test-supervisor-worker"),
        mode,
        terminal,
        events,
        context,
        editor,
    };
    for (request_id, prompt, covered) in [("visible", "Which color?", false), ("covered", "Which shade?", true)] {
        probe
            .assert_supervisor_answer_closes_question(request_id, prompt, covered)
            .await;
    }
    probe.mode.stop().unwrap();
}

struct SupervisorQuestionProbe {
    mode: Rc<InteractiveMode>,
    terminal: Rc<RefCell<CaptureTerminal>>,
    events: tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent>,
    context: crate::core::extensions::ExtensionContext,
    db: JsString,
    ui: Arc<dyn ExtensionUiContext>,
    claim: JsString,
    editor: ComponentRef,
}

impl SupervisorQuestionProbe {
    /// Asks a blocking question, optionally covers it with an unrelated input dialog, answers it
    /// through the Supervisor, and checks focus returns to the editor with its draft intact.
    async fn assert_supervisor_answer_closes_question(&mut self, request_id: &str, prompt: &str, covered: bool) {
        use pi_js_compat::js_json as json;
        self.terminal.borrow_mut().writes.clear();
        let running = tokio::spawn(self.ask_blocking_question(request_id, prompt));
        pump(&self.mode, &mut self.events, &self.terminal, |output| {
            output.contains(prompt)
        })
        .await;
        let (claimed_id, route) = self.claim_question(request_id);

        let cover = covered.then(|| self.ui.input(&"Unrelated input".into(), None, None));
        self.mode.handle_ui_requests().await;
        let top = self.mode.ui.get_focused_component().unwrap();
        self.mode.ui.render_now().unwrap();
        if covered {
            assert!(self.terminal.borrow().output().contains("Unrelated input"));
        }

        self.answer_as_supervisor(claimed_id, &route, prompt);
        let result = tokio::time::timeout(Duration::from_secs(5), running)
            .await
            .expect("Supervisor answer settled")
            .unwrap()
            .unwrap();
        assert_eq!(
            result.details.unwrap()["answers"],
            json!({(prompt):"Blue (Supervisor: evidence)"})
        );

        self.mode.handle_ui_requests().await;
        self.mode.ui.render_now().unwrap();
        if let Some(cover) = cover {
            self.answer_cover_input(&top, cover).await;
        }
        assert!(Rc::ptr_eq(&self.editor, &self.mode.ui.get_focused_component().unwrap()));
        assert_eq!(self.mode.editor().borrow().get_text().unwrap(), "original draft");
    }

    fn ask_blocking_question(
        &self,
        request_id: &str,
        prompt: &str,
    ) -> BoxFuture<'static, Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::ToolError>> {
        use crate::core::extensions::types::ContextTool;
        use crate::core::tools::ask_questions::AskQuestionsTool;
        AskQuestionsTool::new().execute(
            request_id.into(),
            pi_js_compat::js_json!({"blocking":true,"questions":[{"question":prompt,"options":[{"label":"Blue"},{"label":"Red"}]}]}),
            None,
            None,
            Some(self.context.clone()),
            None,
        )
    }

    fn claim_question(&self, request_id: &str) -> (i64, crate::core::session_control_db::SupervisorReplyRoute) {
        use crate::core::session_control_db::{SupervisorReplyRoute, claim_next_supervisor_request};
        let request = claim_next_supervisor_request(&self.db, &self.claim).unwrap().unwrap();
        let route: SupervisorReplyRoute =
            pi_js_compat::js_json::from_value(request.reply_to.as_ref().unwrap()).unwrap();
        assert_eq!(route.request_id, request_id);
        (request.id, route)
    }

    fn answer_as_supervisor(
        &self,
        claimed_id: i64,
        route: &crate::core::session_control_db::SupervisorReplyRoute,
        prompt: &str,
    ) {
        use crate::core::session_control_db::complete_supervisor_request;
        use pi_coding_agent_core::supervisor::mail::send_supervisor_reply;
        use pi_js_compat::js_json as json;
        let response = json!({"kind":"answer","answers":{(prompt):{"answer":"Blue","reason":"evidence"}}});
        complete_supervisor_request(&self.db, claimed_id, &self.claim, &response).unwrap();
        let reply = json!({"requestKind":"question","response":response})
            .into_object()
            .unwrap();
        send_supervisor_reply(&self.db, &"test-supervisor".into(), route, &reply).unwrap();
    }

    /// The cover dialog keeps focus after the question closes and still accepts its own answer.
    async fn answer_cover_input(
        &self,
        top: &ComponentRef,
        cover: BoxFuture<'_, Result<Option<JsString>, CallbackError>>,
    ) {
        assert!(Rc::ptr_eq(top, &self.mode.ui.get_focused_component().unwrap()));
        self.terminal.borrow_mut().send_input("unrelated answer");
        self.terminal.borrow_mut().send_input("\r");
        self.mode.ui.process_events();
        assert_eq!(cover.await.unwrap(), Some("unrelated answer".into()));
        self.mode.ui.render_now().unwrap();
    }
}

fn signal_dialog_options(controller: &pi_js_compat::abort::AbortController) -> ExtensionUiDialogOptions {
    ExtensionUiDialogOptions {
        signal: Some(controller.signal()),
        ..Default::default()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn extension_dialog_signal_already_aborted_resolves_without_showing() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let editor = mode.ui.get_focused_component().unwrap();
            let ui = mode.ui_context();
            let controller = pi_js_compat::abort::AbortController::new();
            controller.abort(None);
            let options = signal_dialog_options(&controller);

            let select = ui.select(&"Pick".into(), &["one".into()], Some(&options));
            let confirm = ui.confirm(&"Confirm".into(), &"Continue?".into(), Some(&options));
            let input = ui.input(&"Input".into(), None, Some(&options));
            let (select, confirm, input) = tokio::join!(
                tokio::time::timeout(Duration::ZERO, select),
                tokio::time::timeout(Duration::ZERO, confirm),
                tokio::time::timeout(Duration::ZERO, input),
            );
            assert_eq!(
                select
                    .expect("already-aborted select must resolve immediately")
                    .unwrap(),
                None
            );
            assert!(
                !confirm
                    .expect("already-aborted confirm must resolve immediately")
                    .unwrap()
            );
            assert_eq!(
                input.expect("already-aborted input must resolve immediately").unwrap(),
                None
            );
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            assert!(Rc::ptr_eq(&editor, &mode.editor_container.borrow().children()[0]));
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_dialog_signal_cancels_open_and_covered_dialogs() {
    use pi_js_compat::abort::AbortController;

    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let editor = mode.ui.get_focused_component().unwrap();
            mode.editor().borrow_mut().set_text(&"original draft".into()).unwrap();
            let ui = mode.ui_context();

            let select_abort = AbortController::new();
            let select = ui.select(
                &"Pick".into(),
                &["one".into()],
                Some(&signal_dialog_options(&select_abort)),
            );
            mode.handle_ui_requests().await;
            let select_dialog = mode.ui.get_focused_component().unwrap();
            assert!(!Rc::ptr_eq(&editor, &select_dialog));

            let input_abort = AbortController::new();
            let input = ui.input(&"Input".into(), None, Some(&signal_dialog_options(&input_abort)));
            mode.handle_ui_requests().await;
            let input_dialog = mode.ui.get_focused_component().unwrap();
            assert!(!Rc::ptr_eq(&select_dialog, &input_dialog));
            input_dialog.borrow_mut().handle_input(&"partial answer".into());

            let confirm_abort = AbortController::new();
            let confirm = ui.confirm(
                &"Confirm".into(),
                &"Continue?".into(),
                Some(&signal_dialog_options(&confirm_abort)),
            );
            mode.handle_ui_requests().await;
            let confirm_dialog = mode.ui.get_focused_component().unwrap();
            assert!(!Rc::ptr_eq(&input_dialog, &confirm_dialog));

            input_abort.abort(None);
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&confirm_dialog, &mode.ui.get_focused_component().unwrap()));
            assert_eq!(
                tokio::time::timeout(Duration::ZERO, input)
                    .await
                    .expect("covered input must cancel")
                    .unwrap(),
                None
            );

            tokio::task::spawn_blocking(move || confirm_abort.abort(None))
                .await
                .unwrap();
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&select_dialog, &mode.ui.get_focused_component().unwrap()));
            assert!(
                !tokio::time::timeout(Duration::ZERO, confirm)
                    .await
                    .expect("open confirm must cancel")
                    .unwrap()
            );

            select_abort.abort(None);
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            assert!(Rc::ptr_eq(&editor, &mode.editor_container.borrow().children()[0]));
            assert_eq!(
                tokio::time::timeout(Duration::ZERO, select)
                    .await
                    .expect("open selector must cancel")
                    .unwrap(),
                None
            );
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "original draft");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_dialog_signal_respects_queue_and_settlement_order() {
    use pi_js_compat::abort::AbortController;

    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let ui = mode.ui_context();
            let editor = mode.ui.get_focused_component().unwrap();

            let queued_abort = AbortController::new();
            let queued = ui.confirm(
                &"Queued".into(),
                &"Continue?".into(),
                Some(&signal_dialog_options(&queued_abort)),
            );
            queued_abort.abort(None);
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            assert!(
                !tokio::time::timeout(Duration::ZERO, queued)
                    .await
                    .expect("queued confirmation must cancel")
                    .unwrap()
            );

            let previous_abort = AbortController::new();
            let selected = ui.confirm(
                &"First".into(),
                &"Continue?".into(),
                Some(&signal_dialog_options(&previous_abort)),
            );
            mode.handle_ui_requests().await;
            mode.ui
                .get_focused_component()
                .unwrap()
                .borrow_mut()
                .handle_input(&"\r".into());
            assert!(selected.await.unwrap());

            let active_abort = AbortController::new();
            let active = ui.confirm(
                &"Second".into(),
                &"Continue?".into(),
                Some(&signal_dialog_options(&active_abort)),
            );
            mode.handle_ui_requests().await;
            let active_dialog = mode.ui.get_focused_component().unwrap();
            previous_abort.abort(None);
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&active_dialog, &mode.ui.get_focused_component().unwrap()));

            // A signal can fire before the TUI drains its request queue. A later Enter must not confirm.
            active_abort.abort(None);
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            mode.handle_ui_requests().await;
            assert!(
                !tokio::time::timeout(Duration::ZERO, active)
                    .await
                    .expect("aborted confirmation must cancel")
                    .unwrap()
            );
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            mode.stop().unwrap();
        })
        .await;
}
