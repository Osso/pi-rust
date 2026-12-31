use super::*;

#[tokio::test(flavor = "current_thread")]
async fn fixture_streams_keep_their_responses_across_other_registry_refreshes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (first, _first_terminal, first_faux, _first_temp) = build_mode().await;
            let (second, _second_terminal, second_faux, _second_temp) = build_mode().await;
            first_faux.set_responses(vec![completed_fixture_response("first session")]);
            second_faux.set_responses(vec![completed_fixture_response("second session")]);
            second.session().model_registry().refresh().unwrap();
            first
                .session()
                .prompt("first request", PromptOptions::default())
                .await
                .unwrap();
            assert_eq!(
                first.session().get_last_assistant_text(),
                Some("first session".into()),
                "messages: {:?}",
                first.session().messages()
            );
            first.session().model_registry().refresh().unwrap();
            second
                .session()
                .prompt("second request", PromptOptions::default())
                .await
                .unwrap();
            assert_eq!(
                second.session().get_last_assistant_text(),
                Some("second session".into())
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn clipboard_temp_file_waits_for_agent_settlement_after_steered_submission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut run = HeldClipboardRun::start().await;
            let submit_mode = Rc::clone(&run.mode);
            let submit_text = run.describe_prompt();
            let submission = tokio::task::spawn_local(async move {
                submit_mode.submit_main_loop_input(&submit_text).await;
            });
            run.pump_until(|| submission.is_finished()).await;
            submission.await.expect("interactive submission task");
            run.finish().await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_submit_cleans_clipboard_file_after_agent_settlement() {
    assert_streaming_submission_cleans_clipboard_file(false).await;
}

/// Alt+Enter follow-ups perform the same cleanup of referenced files.
#[tokio::test(flavor = "current_thread")]
async fn streaming_follow_up_cleans_clipboard_file_after_agent_settlement() {
    assert_streaming_submission_cleans_clipboard_file(true).await;
}

async fn assert_streaming_submission_cleans_clipboard_file(follow_up: bool) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut run = HeldClipboardRun::start().await;
            let submit_mode = Rc::clone(&run.mode);
            let submit_text = run.describe_prompt();
            let submission = tokio::task::spawn_local(async move {
                if follow_up {
                    submit_mode.editor().borrow_mut().set_text(&submit_text).unwrap();
                    submit_mode.handle_follow_up().await
                } else {
                    submit_mode.submit(submit_text).await
                }
            });
            run.pump_until(|| submission.is_finished()).await;
            submission.await.expect("streaming submission task").unwrap();
            run.finish().await;
        })
        .await;
}

/// A tracked clipboard file plus an agent run held inside its first response.
struct HeldClipboardRun {
    mode: Rc<InteractiveMode>,
    terminal: Rc<RefCell<CaptureTerminal>>,
    events: tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent>,
    file: std::path::PathBuf,
    gate: NotifyGate,
    observed_file: Arc<Mutex<Option<bool>>>,
    initial: tokio::task::JoinHandle<Result<(), AgentSessionError>>,
    _faux: Arc<pi_ai::providers::faux::FauxProviderHandle>,
    _temp: tempfile::TempDir,
}

impl HeldClipboardRun {
    async fn start() -> Self {
        let (mode, terminal, faux, temp) = build_mode().await;
        let events = start(&mode).await;
        let file = temp.path().join("pi-clipboard-image.png");
        std::fs::write(&file, "data").expect("clipboard file");
        mode.clipboard_temp_files.borrow_mut().track(js_path(&file));
        let gate = NotifyGate::new();
        let observed_file = Arc::new(Mutex::new(None));
        faux.set_responses(vec![
            held_working_response(gate.clone()),
            file_observing_response(file.clone(), Arc::clone(&observed_file)),
        ]);
        let session = mode.session();
        let initial = tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
        tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
            .await
            .expect("initial response should start");
        Self {
            mode,
            terminal,
            events,
            file,
            gate,
            observed_file,
            initial,
            _faux: faux,
            _temp: temp,
        }
    }

    fn describe_prompt(&self) -> JsString {
        js_format!("describe {}", js_path(&self.file))
    }

    async fn pump_until(&mut self, done: impl Fn() -> bool) {
        pump(&self.mode, &mut self.events, &self.terminal, |_| done()).await;
    }

    /// The queued prompt keeps the file until the held run settles, then settlement removes it.
    async fn finish(mut self) {
        assert!(self.file.exists(), "the queued prompt still needs the clipboard file");
        self.gate.release.notify_one();
        let file = self.file.clone();
        self.pump_until(|| !file.exists()).await;
        tokio::time::timeout(Duration::from_secs(5), self.initial)
            .await
            .expect("agent run should settle")
            .expect("prompt task")
            .expect("prompt result");
        assert_eq!(*self.observed_file.lock().expect("file-state lock"), Some(true));
        assert!(!self.file.exists(), "settlement should remove the referenced file");
        self.mode.stop().unwrap();
    }
}

fn held_working_response(gate: NotifyGate) -> pi_ai::providers::faux::FauxResponseStep {
    pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
        let gate = gate.clone();
        Box::pin(async move {
            gate.hold().await;
            Ok(faux_assistant_message("Working", Default::default()))
        })
    }))
}

fn file_observing_response(
    file: std::path::PathBuf,
    observed_file: Arc<Mutex<Option<bool>>>,
) -> pi_ai::providers::faux::FauxResponseStep {
    pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
        let file = file.clone();
        let observed_file = Arc::clone(&observed_file);
        Box::pin(async move {
            *observed_file.lock().expect("file-state lock") = Some(file.exists());
            Ok(faux_assistant_message("Described", Default::default()))
        })
    }))
}

#[tokio::test(flavor = "current_thread")]
async fn clipboard_temp_file_is_removed_after_successful_idle_submission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, temp) = build_mode().await;
            let mut events = start(&mode).await;
            let file = temp.path().join("pi-clipboard-image.png");
            std::fs::write(&file, "data").expect("clipboard file");
            mode.clipboard_temp_files.borrow_mut().track(js_path(&file));
            faux.set_responses(vec![faux_assistant_message("Described", Default::default()).into()]);

            let prompt = js_format!("describe {}", js_path(&file));
            let submit_mode = Rc::clone(&mode);
            let submit_text = prompt.clone();
            let submission = tokio::task::spawn_local(async move {
                submit_mode.submit_main_loop_input(&submit_text).await;
            });
            pump(&mode, &mut events, &terminal, |_| submission.is_finished()).await;
            submission.await.expect("interactive submission task");

            assert!(!file.exists(), "a successful idle submission should clean the file");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn restoring_queued_messages_keeps_collapsed_paste_content() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let pasted = (1..=20)
                .map(|line| format!("line {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            mode.editor()
                .borrow_mut()
                .handle_input(&js_format!("\x1b[200~{}\x1b[201~", pasted));
            assert_ne!(
                mode.editor().borrow().get_text().unwrap(),
                pasted.as_str(),
                "paste is collapsed"
            );
            mode.compaction_queued_messages
                .borrow_mut()
                .push(CompactionQueuedMessage {
                    text: "queued".into(),
                    mode: "followUp",
                });

            assert_eq!(mode.restore_queued_messages_to_editor(false).unwrap(), 1);

            assert_eq!(
                mode.editor().borrow().get_expanded_text().unwrap(),
                js_format!("queued\n\n{}", pasted)
            );
        })
        .await;
}

/// The save must not wait for the compaction or start a turn, and a session switch ends the
/// session in the same way as an exit.
#[tokio::test(flavor = "current_thread")]
async fn text_typed_during_a_compaction_is_saved_when_the_session_ends() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, faux, _temp) = build_mode().await;
            let session = mode.session();
            mode.queue_compaction_message(&"steer text".into(), "steer").unwrap();
            mode.queue_compaction_message(&"follow-up text".into(), "followUp")
                .unwrap();

            mode.runtime.new_session(Default::default()).await.unwrap();

            let entries = pi_js_compat::js_json::to_value(&session.session_manager().get_entries()).unwrap();
            let saved = pi_js_compat::js_json::stringify_lossless(&entries);
            assert_eq!(saved.matches("queued_user_message").count(), 2, "{saved}");
            assert!(
                saved.contains("steer text") && saved.contains("follow-up text"),
                "{saved}"
            );
            assert!(mode.compaction_queued_messages.borrow().is_empty());
            assert_eq!(faux.state().lock().unwrap().call_count, 0, "the save starts no turn");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn queued_message_refresh_keeps_pending_bash_output_visible() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let bash = component(pi_tui::Text::new("pending bash output", 0, 0));
            mode.pending_messages_container.borrow_mut().add_child(Rc::clone(&bash));
            mode.pending_bash_components.borrow_mut().push(bash);
            mode.compaction_queued_messages
                .borrow_mut()
                .push(CompactionQueuedMessage {
                    text: "queued".into(),
                    mode: "followUp",
                });

            mode.update_pending_messages_display();

            let rendered = JsString::join(mode.pending_messages_container.borrow_mut().render(80), "\n");
            let rendered = encode_node_utf8(&pi_tui::utils::strip_terminal_sequences(&rendered));
            assert!(rendered.contains("pending bash output"), "{rendered}");
            assert!(rendered.contains("queued"), "{rendered}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn text_typed_during_a_compaction_is_delivered_after_a_directory_change() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, faux, temp) = build_mode().await;
            std::fs::create_dir(temp.path().join("cd-target")).unwrap();
            mode.queue_compaction_message(&"typed text".into(), "steer").unwrap();
            let task = tokio::task::spawn_local({
                let mode = mode.clone();
                async move { mode.handle_cd_command("/cd cd-target/".into()).await }
            });
            tokio::time::timeout(Duration::from_secs(5), async {
                while !task.is_finished()
                    || faux.state().lock().unwrap().call_count == 0
                    || mode.session().is_streaming()
                {
                    mode.handle_ui_requests().await;
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("the text starts a turn after the directory change");
            let messages = pi_js_compat::js_json::to_value(&mode.session().messages()).unwrap();
            let messages = pi_js_compat::js_json::stringify_lossless(&messages);
            assert_eq!(messages.matches("typed text").count(), 1, "{messages}");
            assert_eq!(mode.session().pending_message_count(), 0);
        })
        .await;
}

/// The `/cd` status is `Changed working directory to <session working directory>`.
#[tokio::test(flavor = "current_thread")]
async fn cd_reports_the_changed_working_directory_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, temp) = build_mode().await;
            let target = temp.path().join("cd-target");
            std::fs::create_dir(&target).unwrap();
            let target = js_path(&target);
            let task = tokio::task::spawn_local({
                let mode = mode.clone();
                async move { mode.handle_cd_command("/cd cd-target/".into()).await }
            });
            tokio::time::timeout(Duration::from_secs(5), async {
                while !task.is_finished() {
                    mode.handle_ui_requests().await;
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("cd drains");
            task.await.unwrap();
            assert_eq!(mode.cwd(), target);
            let chat = encode_node_utf8(&chat_text(&mode));
            assert!(
                chat.contains(&format!("Changed working directory to {}", encode_node_utf8(&target))),
                "{chat}"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cd_rejects_empty_and_extra_arguments_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let cwd = mode.cwd();
            for text in [r#"/cd """#, "/cd one two"] {
                mode.handle_cd_command(text.into()).await;
                assert_eq!(mode.cwd(), cwd, "{text} must not relocate");
            }
            let chat = encode_node_utf8(&chat_text(&mode));
            assert_eq!(chat.matches("Usage: /cd <path>").count(), 2, "{chat}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn mode_disposal_cleans_clipboard_files_and_unsubscribes_pending_settlement() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, temp) = build_mode().await;
            let mut events = start(&mode).await;
            let referenced = temp.path().join("pi-clipboard-image.png");
            let unreferenced = temp.path().join("unreferenced.png");
            std::fs::write(&referenced, "data").expect("referenced clipboard file");
            std::fs::write(&unreferenced, "data").expect("unreferenced clipboard file");
            mode.clipboard_temp_files.borrow_mut().track(js_path(&referenced));
            mode.clipboard_temp_files.borrow_mut().track(js_path(&unreferenced));

            // Steering aborts the blocked first stream before any block starts, so every scripted
            // response waits until after disposal; otherwise the run can settle before `stop()`.
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Semaphore::new(0));
            let gated = |text: &'static str| {
                let entered = Arc::clone(&entered);
                let release = Arc::clone(&release);
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let entered = Arc::clone(&entered);
                    let release = Arc::clone(&release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.acquire().await.expect("release gate").forget();
                        Ok(faux_assistant_message(text, Default::default()))
                    })
                }))
            };
            faux.set_responses(vec![gated("Working"), gated("Described")]);

            let session = mode.session();
            let initial =
                tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("initial response should start");
            let steer = js_format!("describe {}", js_path(&referenced));
            let submit_mode = Rc::clone(&mode);
            let submit_text = steer.clone();
            let submission = tokio::task::spawn_local(async move {
                submit_mode.submit_main_loop_input(&submit_text).await;
            });
            pump(&mode, &mut events, &terminal, |_| submission.is_finished()).await;
            submission.await.expect("interactive submission task");
            assert!(
                referenced.exists(),
                "the queued prompt should keep its file before disposal"
            );

            mode.stop().unwrap();
            assert!(!referenced.exists());
            assert!(!unreferenced.exists(), "disposal should clean every tracked file");

            release.add_permits(2);
            tokio::time::timeout(Duration::from_secs(5), initial)
                .await
                .expect("agent run should settle")
                .expect("prompt task")
                .expect("prompt result");
            let queued_cleanup = mode.ui_requests.borrow_mut().as_mut().is_some_and(|receiver| {
                let mut queued = false;
                while let Ok(request) = receiver.try_recv() {
                    queued |= matches!(request, UiRequest::ClipboardTempFilesSettled(_));
                }
                queued
            });
            assert!(!queued_cleanup, "settlement must not call back into a disposed mode");
        })
        .await;
}
