use super::*;

#[tokio::test(flavor = "current_thread")]
async fn gap_interactive_resume_uses_caught_cwd_issue_after_transcript_changes() {
    tokio::task::LocalSet::new()
        .run_until(exercise_gap_interactive_resume_uses_caught_cwd_issue_after_transcript_changes())
        .await;
}

async fn exercise_gap_interactive_resume_uses_caught_cwd_issue_after_transcript_changes() {
    let (mode, _terminal, _faux, temp) = build_mode().await;
    let file = temp.path().join("resume.jsonl");
    let original_cwd = temp.path().join("original-missing");
    let changed_cwd = temp.path().join("changed-missing");
    std::fs::write(&file, resume_header(&original_cwd)).unwrap();
    rewrite_file_after_transition(&mode, &file, resume_header(&changed_cwd));
    let prior_session = mode.session().session_id();
    let prior_cwd = mode.cwd();
    let resume = tokio::task::spawn_local({
        let mode = mode.clone();
        let path = js_path(&file);
        async move { mode.handle_resume_session(&path, None).await.unwrap() }
    });
    let respond = wait_for_missing_cwd_confirm(&mode, &original_cwd, &prior_cwd).await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), resume_header(&changed_cwd));
    respond.send(false).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), resume)
        .await
        .unwrap()
        .unwrap();
    assert!(result.cancelled);
    assert_eq!(mode.session().session_id(), prior_session);
    assert_eq!(mode.cwd(), prior_cwd);
    let chat = chat_text(&mode);
    assert!(chat.contains("Resume cancelled"), "{chat:?}");
    assert!(!chat.contains("Resumed session"), "{chat:?}");
    mode.stop().unwrap();
}

fn resume_header(cwd: &Path) -> String {
    format!(
        "{}\n",
        serde_json::json!({
            "type": "session", "version": 3, "id": "resume-id",
            "timestamp": "2025-01-01T00:00:00.000Z", "cwd": cwd
        })
    )
}

fn rewrite_file_after_transition(mode: &InteractiveMode, file: &Path, changed_header: String) {
    let file = file.to_path_buf();
    mode.runtime
        .set_host_transition_executor(Some(Arc::new(move |transition| {
            let file = file.clone();
            let changed_header = changed_header.clone();
            tokio::task::spawn_local(async move {
                // Publish the real switch error, then rewrite before its awaiting UI task can run.
                transition.await;
                std::fs::write(file, changed_header).unwrap();
            });
            Ok(())
        })));
}

/// Waits for the missing-cwd confirm, checks it names the session cwd, and returns its responder.
async fn wait_for_missing_cwd_confirm(
    mode: &InteractiveMode,
    session_cwd: &Path,
    current_cwd: &JsString,
) -> tokio::sync::oneshot::Sender<bool> {
    let (title, message, respond) = wait_for_resume_confirm(mode).await;
    assert_eq!(title, "Session cwd not found");
    let expected = js_format!(
        "cwd from session file does not exist\n{}\n\ncontinue in current cwd\n{}",
        js_path(session_cwd),
        current_cwd
    );
    assert_eq!(message, expected);
    respond
}

async fn wait_for_resume_confirm(mode: &InteractiveMode) -> (JsString, JsString, tokio::sync::oneshot::Sender<bool>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let request = mode.ui_requests.borrow_mut().as_mut().unwrap().try_recv();
            match request {
                Ok(UiRequest::Confirm {
                    title,
                    message,
                    respond,
                    ..
                }) => break (title, message, respond),
                Ok(_) => panic!("unexpected resume UI request"),
                Err(std::sync::mpsc::TryRecvError::Empty) => tokio::task::yield_now().await,
                Err(error) => panic!("resume UI closed: {error}"),
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn resume_open_elsewhere_error_is_returned_before_current_session_teardown() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, temp) = build_mode().await;
            let cwd = mode.session().cwd().to_owned();
            let control_db_path = mode
                .session()
                .session_manager()
                .get_metadata_control_db_path()
                .cloned()
                .expect("session control database path");
            let target_dir = temp.path().join("open-elsewhere");
            std::fs::create_dir(&target_dir).unwrap();
            let target_dir = js_path(&target_dir);
            let mut target = SessionManager::create(&cwd, Some(&target_dir), None).unwrap();
            target
                .set_metadata_control_db_path(Some(&control_db_path), Default::default())
                .unwrap();
            target.persist_for_recovery().unwrap();
            let target_id = target.get_session_id().clone();
            let target_file = target.get_session_file().unwrap().clone();

            let mut other_runtime = crate::core::runtime_process::read_process_identity(std::process::id()).unwrap();
            other_runtime.incarnation = Some("other-runtime".into());
            let recipient = crate::core::session_control_db::RuntimeMailboxAddress {
                session_id: target_id,
                agent_id: None,
            };
            crate::core::session_control_db::register_runtime_mailbox_listener(
                &control_db_path,
                &recipient,
                std::process::id(),
                None,
                crate::core::session_control_db::RuntimeMailboxRegistrationOptions {
                    runtime_instance_id: Some(serde_json::to_string(&other_runtime).unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();

            let prior_session_id = mode.session().session_id();
            let error = match mode.handle_resume_session(&target_file, None).await {
                Ok(_) => panic!("resume should reject a session open in another runtime"),
                Err(error) => error,
            };
            assert!(
                error
                    .original
                    .as_ref()
                    .and_then(|source| source.downcast_ref::<ControlDbError>())
                    .is_some_and(|source| source.kind() == ControlDbErrorKind::SessionOpenElsewhere)
            );
            assert_eq!(mode.session().session_id(), prior_session_id);
            mode.stop().unwrap();
        })
        .await;
}

pub(super) fn write_resume_test_session(cwd: &JsString, session_dir: &JsString, interrupted: bool) -> JsString {
    let mut target = SessionManager::create(cwd, Some(session_dir), None).unwrap();
    target
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text("resume target request".into()),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }))
        .unwrap();
    if !interrupted {
        target
            .append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
                "finished response",
                Default::default(),
            ))))
            .unwrap();
    }
    target.persist_for_recovery().unwrap();
    target.get_session_file().unwrap().clone()
}

#[tokio::test(flavor = "current_thread")]
async fn session_transition_resume_failure_uses_frozen_catch_boundaries() {
    const CHILD: &str = "PI_TEST_RESUME_FAILURE_CASE";
    if let Ok(case) = std::env::var(CHILD) {
        tokio::task::LocalSet::new().run_until(resume_failure_case(&case)).await;
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    for (case, exit_code) in [
        ("selector", 1),
        ("extension", 1),
        ("tool", 1),
        ("retry-selector", 0),
        ("retry-extension", 0),
        ("retry-tool", 0),
        ("retry-switch-error", 0),
        ("startup", 0),
    ] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "modes::interactive::interactive_mode::ui_tests::resume_errors::session_transition_resume_failure_uses_frozen_catch_boundaries",
                    "--nocapture",
                ])
                .env(CHILD, case)
                .env("TMPDIR", temp.path())
                .output()
                .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let fatal_message = "Error: Failed to resume session: No API key found for faux.";
        let correct_fatal_chat =
            stdout.contains("STOP_CHAT:") && stdout.contains(fatal_message) && !stdout.contains("Resumed session");
        if output.status.code() != Some(exit_code) || (exit_code == 1 && !correct_fatal_chat) {
            failures.push(format!(
                "{case}: expected exit {exit_code}, got {}\n{stdout}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

async fn resume_failure_case(case: &str) {
    let (mode, terminal, _faux, temp) = build_mode_with_persisted_session().await;
    let events = start(&mode).await;
    let initial_cwd = mode.cwd();
    let initial_id = mode.session().session_id();
    let retry = case.starts_with("retry-");
    let entry = case.strip_prefix("retry-").unwrap_or(case);
    let target = write_resume_failure_target(&mode, temp.path(), retry);
    let expected_error = remove_faux_credentials(&mode);
    print_chat_when_tui_stops(&mode, &terminal);
    let mut run = ResumeFailureRun {
        mode,
        events,
        terminal,
        target,
        retry,
        initial_cwd,
        initial_id,
    };
    match entry {
        "startup" => run.resume_at_startup().await,
        "selector" => run.resume_from_selector().await,
        "switch-error" => run.resume_with_switch_error().await,
        _ => run.resume_from_context(entry, expected_error).await,
    }
    run.assert_outcome(case == "retry-switch-error", retry || entry == "startup");
    run.mode.stop().unwrap();
}

fn write_resume_failure_target(mode: &InteractiveMode, temp: &Path, retry: bool) -> JsString {
    let target_cwd = if retry {
        js_path(&temp.join("missing"))
    } else {
        mode.cwd()
    };
    let session_dir = mode.session().session_manager().get_session_dir().clone();
    write_resume_test_session(&target_cwd, &session_dir, true)
}

/// The fixture registers both credentials and a provider-level key. Remove both before resuming.
fn remove_faux_credentials(mode: &InteractiveMode) -> JsString {
    let registry = mode.session().model_registry().clone();
    registry.auth_storage().logout("faux").unwrap();
    registry.unregister_provider("faux").unwrap();
    let expected_error = crate::core::auth_guidance::format_no_api_key_found_message("faux").unwrap();
    assert_eq!(
        mode.session().validate_model_authentication().unwrap_err().message(),
        &expected_error
    );
    expected_error
}

/// A fatal path exits the process; record the outgoing chat when the real TUI stops.
fn print_chat_when_tui_stops(mode: &Rc<InteractiveMode>, terminal: &RefCell<CaptureTerminal>) {
    let weak_mode = Rc::downgrade(mode);
    terminal.borrow_mut().lifecycle_observer = Some(Rc::new(move |event| {
        if event == "stop" {
            println!(
                "STOP_CHAT:\n{}",
                encode_node_utf8(&chat_text(&weak_mode.upgrade().unwrap()))
            );
        }
        Ok(())
    }));
}

struct ResumeFailureRun {
    mode: Rc<InteractiveMode>,
    events: tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent>,
    terminal: Rc<RefCell<CaptureTerminal>>,
    target: JsString,
    retry: bool,
    initial_cwd: JsString,
    initial_id: JsString,
}

impl ResumeFailureRun {
    async fn resume_at_startup(&mut self) {
        let result = self
            .mode
            .runtime
            .switch_session(&self.target, Default::default())
            .await
            .unwrap();
        assert!(!result.cancelled);
        self.mode.start_resumed_run_at_startup().await;
        assert!(chat_text(&self.mode).contains("Error: No API key found for faux."));
    }

    async fn resume_from_selector(&mut self) {
        select_resume_test_session(&self.mode, &mut self.events, &self.terminal, &self.target, self.retry).await;
        self.accept_cwd_prompt_on_retry().await;
        let mode = &self.mode;
        pump(mode, &mut self.events, &self.terminal, |_| {
            chat_text(mode).contains("Error: No API key found for faux.")
        })
        .await;
    }

    async fn resume_with_switch_error(&mut self) {
        let initial_file = self.mode.session().session_file();
        let transition = invoke_resume_test_context(&self.mode, &self.target, "extension");
        wait_for_resume_test_cwd_prompt(&self.mode, &mut self.events, &self.terminal).await;
        // A missing file opens as a new session; non-session JSONL rejects the retry.
        std::fs::write(
            encode_node_utf8(&self.target),
            "{\"type\":\"event\",\"data\":\"not a session\"}\n",
        )
        .unwrap();
        self.terminal.borrow_mut().send_input("\r");
        let result = self.finish_transition(transition).await;
        let expected = js_format!("Session file is not a valid pi session: {}", self.target);
        assert_eq!(result, Err(expected));
        assert_eq!(self.mode.session().session_id(), self.initial_id);
        assert_eq!(self.mode.session().session_file(), initial_file);
        assert_eq!(self.mode.cwd(), self.initial_cwd);
    }

    async fn resume_from_context(&mut self, entry: &str, expected_error: JsString) {
        let transition = invoke_resume_test_context(&self.mode, &self.target, entry);
        self.accept_cwd_prompt_on_retry().await;
        let result = self.finish_transition(transition).await;
        if self.retry {
            assert_eq!(result, Err(expected_error));
            assert_eq!(self.mode.cwd(), self.initial_cwd);
        } else {
            println!("Resume returned instead of exiting: {result:?}");
        }
    }

    async fn accept_cwd_prompt_on_retry(&mut self) {
        if self.retry {
            wait_for_resume_test_cwd_prompt(&self.mode, &mut self.events, &self.terminal).await;
            self.terminal.borrow_mut().send_input("\r");
        }
    }

    async fn finish_transition(
        &mut self,
        transition: tokio::task::JoinHandle<Result<(), JsString>>,
    ) -> Result<(), JsString> {
        pump(&self.mode, &mut self.events, &self.terminal, |_| {
            transition.is_finished()
        })
        .await;
        transition.await.unwrap()
    }

    fn assert_outcome(&self, switch_error: bool, expect_no_resume_notice: bool) {
        if !switch_error {
            assert_eq!(self.mode.session().session_file().as_ref(), Some(&self.target));
        }
        let chat = chat_text(&self.mode);
        if expect_no_resume_notice {
            assert!(!chat.contains("Resumed session"), "{chat:?}");
            assert!(!chat.contains("Failed to resume session"), "{chat:?}");
        }
    }
}

async fn select_resume_test_session(
    mode: &Rc<InteractiveMode>,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent>,
    terminal: &Rc<RefCell<CaptureTerminal>>,
    target: &JsString,
    all_sessions: bool,
) {
    mode.show_session_selector();
    pump(mode, events, terminal, |output| output.contains("Resume Session")).await;
    if all_sessions {
        terminal.borrow_mut().send_input("\t");
    }
    terminal.borrow_mut().send_input("resume target request");
    pump(mode, events, terminal, |_| {
        mode.active_session_selector.borrow().as_ref().is_some_and(|selector| {
            selector
                .try_lock()
                .is_ok_and(|selector| selector.session_list().borrow().get_selected_session_path() == Some(target))
        })
    })
    .await;
    terminal.borrow_mut().send_input("\r");
}

async fn wait_for_resume_test_cwd_prompt(
    mode: &Rc<InteractiveMode>,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent>,
    terminal: &Rc<RefCell<CaptureTerminal>>,
) {
    pump(mode, events, terminal, |output| {
        output.contains("Session cwd not found")
    })
    .await;
}

fn invoke_resume_test_context(
    mode: &Rc<InteractiveMode>,
    target: &JsString,
    entry: &str,
) -> tokio::task::JoinHandle<Result<(), JsString>> {
    use crate::core::extensions::types::ContextTool;
    use crate::core::tools::resume_session::ResumeSessionTool;
    let runner = mode.session().extension_runner();
    match entry {
        "extension" => {
            let transition = runner.create_command_context().switch_session(target.clone(), None);
            tokio::task::spawn_local(async move { transition.await.map(|_| ()).map_err(|error| error.message) })
        }
        "tool" => {
            let transition = ResumeSessionTool::new().execute(
                "resume-test".to_owned(),
                pi_js_compat::js_json!({"path":target}),
                None,
                None,
                Some(runner.create_context()),
                None,
            );
            tokio::task::spawn_local(async move { transition.await.map(|_| ()).map_err(|error| error.message) })
        }
        _ => panic!("invalid test entry: {entry}"),
    }
}
