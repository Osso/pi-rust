use super::*;

pub(super) fn seed_remote_ask_target(db: &JsString, session_id: &str, host: &str) {
    let payload = pi_js_compat::js_json::parse_lossless(r#"{"questions":[{"question":"A remote question?"}]}"#)
        .unwrap()
        .as_object()
        .unwrap()
        .clone();
    post_supervisor_request(
        db.clone(),
        &PostSupervisorRequestInput {
            sender_session_id: session_id.into(),
            project_id: "pi".into(),
            kind: SupervisorRequestKind::Question,
            payload,
            reply_to: Some(JsValue::object([
                ("sessionId", JsValue::String(session_id.into())),
                ("agentId", JsValue::Null),
                ("requestId", JsValue::String(format!("ask-target-{session_id}").into())),
                ("host", JsValue::String(host.into())),
            ])),
            deadline_at: "9999-12-31T23:59:59.999Z".to_owned(),
        },
    )
    .unwrap();
}

pub(super) fn seed_local_ask_target(harness: &Harness, session_id: &str, name: &str) {
    let session_path = JsString::from(format!("/sessions/{session_id}.jsonl"));
    write_session_metadata(
        &harness.control_db_path,
        &WritableSessionMetadata {
            session_path: session_path.clone(),
            id: session_id.into(),
            cwd: "/repo/worker".into(),
            name: Some(name.into()),
            parent_session_path: None,
            archived_at: None,
            is_archived: None,
            is_subagent: None,
            subagent_name: None,
            model_provider: None,
            model_id: None,
            thinking_level: None,
            created_at: "2026-01-01T00:00:00.000Z".to_owned().into(),
            modified_at: "2026-01-01T00:00:00.000Z".to_owned().into(),
            message_count: 1,
            first_message: "hello".into(),
        },
    )
    .unwrap();
    register_runtime_mailbox_listener(
        &harness.control_db_path,
        &RuntimeMailboxAddress {
            agent_id: None,
            session_id: session_id.into(),
        },
        std::process::id(),
        Some(&session_path),
        Default::default(),
    )
    .unwrap();
}

pub(super) async fn run_ask_command(harness: &Harness, args: &str) {
    let handler = harness.runner.get_command("ask").expect("/ask command").handler;
    handler(args.into(), harness.runner.create_command_context())
        .await
        .expect("command reports failures through notifications");
}

// Settings and the provider registry are process-wide. Run these fixtures in a child
// so no test can read or change another test's configuration.
pub(super) fn isolate_agent_dir(test_name: &str) -> Option<PathBuf> {
    const CHILD_AGENT_DIR: &str = "PI_TEST_SUPERVISOR_SESSION_AGENT_DIR";
    if let Some(path) = std::env::var_os(CHILD_AGENT_DIR) {
        return Some(path.into());
    }

    let directory = tempfile::tempdir().unwrap();
    let test_name = format!("supervisor_session::{test_name}");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &test_name, "--nocapture"])
        .env(CHILD_AGENT_DIR, directory.path())
        .env("PI_CODING_AGENT_DIR", directory.path())
        .output()
        .expect("run the Supervisor fixture in a private test process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed; 0 failed"),
        "{stdout}\n{stderr}"
    );
    None
}

pub(super) fn register_deferred_reviewer(
    registry: &ModelRegistry,
    started: oneshot::Sender<AssistantMessageEventSender>,
) {
    let started = Mutex::new(Some(started));
    let model = ProviderModelInput {
        id: REVIEW_MODEL.to_owned(),
        name: "Deferred policy reviewer".into(),
        api: None,
        base_url: None,
        reasoning: false,
        thinking_level_map: None,
        input: vec![Modality::Text],
        cost: Default::default(),
        context_window: 16_384.0,
        max_tokens: 512.0,
        headers: None,
        compat: None,
    };
    registry
        .register_provider(
            REVIEW_PROVIDER,
            ProviderConfigInput {
                api: Some(REVIEW_PROVIDER.to_owned()),
                base_url: Some("https://unused.invalid".into()),
                api_key: Some("fixture-key".into()),
                models: Some(vec![model]),
                stream_simple: Some(Arc::new(move |_, _, _| {
                    let (reply, stream) = create_assistant_message_event_stream();
                    let started = started.lock().unwrap().take().expect("one review request");
                    assert!(started.send(reply).is_ok(), "fixture is waiting for the review");
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();
}

pub(super) async fn start_deferred_goal_review(agent_dir: &Path) -> (Harness, i64, AssistantMessageEventSender) {
    let global_settings = format!(r#"{{"supervisorModel":"{REVIEW_PROVIDER}/{REVIEW_MODEL}"}}"#);
    std::fs::write(agent_dir.join("settings.json"), global_settings).unwrap();
    let registry = extension_support::model_registry().await;
    let (started, review) = oneshot::channel();
    register_deferred_reviewer(&registry, started);
    let mut harness = build_harness_with_settings(DueTaskOptions::default(), registry, |_, session_id| {
        SettingsManager::in_memory(supervisor_settings(session_id, None, None), Default::default())
    })
    .await;
    harness.start().await;

    let request_id = post_supervisor_request(
        &harness.control_db_path,
        &PostSupervisorRequestInput {
            sender_session_id: "asking-session".into(),
            project_id: "pi".into(),
            kind: SupervisorRequestKind::GoalIdleReview,
            payload: JsObject::from([("objective".into(), JsValue::String("Verify the build".into()))]),
            reply_to: None,
            deadline_at: future_deadline(),
        },
    )
    .unwrap();
    notify_supervisor_request(&harness.control_db_path);
    harness.receive_message("supervisor_request").await;
    harness.append_response(JsObject::from([
        ("kind".into(), JsValue::String("continue".into())),
        ("reason".into(), JsValue::String("The goal is not done".into())),
        ("instructions".into(), JsValue::String(REVIEW_INSTRUCTIONS.into())),
    ]));
    harness.settle().await;
    let reply = tokio::time::timeout(Duration::from_secs(5), review)
        .await
        .expect("the separate instruction review starts")
        .expect("the reviewer supplies a pending response stream");
    (harness, request_id, reply)
}

pub(super) async fn finish_deferred_goal_review(
    harness: &Harness,
    request_id: i64,
    reply: AssistantMessageEventSender,
) {
    let mut answer = AssistantMessage::empty(REVIEW_PROVIDER, REVIEW_PROVIDER, REVIEW_MODEL, 1.0);
    answer.content = vec![AssistantContent::Text(TextContent::new("ACCEPT"))];
    answer.stop_reason = StopReason::Stop;
    reply.end(Some(answer));
    let completed = wait_for_completed_request(&harness.control_db_path, request_id).await;
    assert_eq!(
        completed
            .response
            .unwrap()
            .get("instructions")
            .and_then(JsValue::as_string),
        Some(&JsString::from(REVIEW_INSTRUCTIONS))
    );
}

pub(super) fn remote_ask_host() -> String {
    format!(
        "{}-ask-test",
        gethostname::gethostname().to_str().expect("hostname is UTF-8")
    )
}

pub(super) fn trusted_ask_settings(cwd: &str) -> SettingsManager {
    // Only the isolated child changes cwd so /ask and the settings reader see the same project.
    std::env::set_current_dir(cwd).unwrap();
    let settings_dir = Path::new(cwd).join(".pi");
    std::fs::create_dir(&settings_dir).unwrap();
    std::fs::write(
        settings_dir.join("settings.json"),
        r#"{"supervisor":{"sessionId":"build-supervisor"}}"#,
    )
    .unwrap();
    SettingsManager::create(
        &cwd.into(),
        None,
        SettingsManagerCreateOptions {
            project_trusted: Some(true),
        },
    )
    .unwrap()
}

pub(super) async fn ask_and_read_mailbox_sender(
    harness: &Harness,
    target_prefix: &str,
    target_session_id: &str,
) -> JsString {
    run_ask_command(harness, &format!("{target_prefix} Is the build ready?")).await;
    list_runtime_mailbox_messages(&harness.control_db_path)
        .unwrap()
        .into_iter()
        .find(|message| message.recipient.session_id == target_session_id)
        .expect("the question is queued for the worker")
        .sender
        .session_id
}

/// Answers `lt` calls and records each as one line of arguments.
pub(super) struct LtStub {
    pub(super) calls: Arc<Mutex<Vec<String>>>,
    lt: LtRunner,
}

impl LtStub {
    /// Returns `due_tasks` until the first acknowledgement, which ends with `ack_exit_code`.
    pub(super) fn start(due_tasks: &str, ack_exit_code: i32) -> Self {
        let due_tasks = due_tasks.to_owned();
        let mut acknowledged = false;
        Self::answering(move |call| match call {
            "--json due" if acknowledged => (0, "[]".to_owned()),
            "--json due" => (0, due_tasks.clone()),
            _ => {
                acknowledged = true;
                (ack_exit_code, String::new())
            }
        })
    }

    /// Returns each of `due_responses` once. Acknowledgements of `failing_id` fail.
    pub(super) fn start_with_plan(due_responses: Vec<String>, failing_id: &'static str) -> Self {
        let mut due_responses = due_responses.into_iter();
        Self::answering(move |call| match call {
            "--json due" => (0, due_responses.next().unwrap_or_else(|| "[]".to_owned())),
            _ => (
                i32::from(call.contains(&format!(" delivered {failing_id} "))),
                String::new(),
            ),
        })
    }

    fn answering(mut answer: impl FnMut(&str) -> (i32, String) + Send + 'static) -> Self {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&calls);
        let answer = Mutex::new(move |call: &str| answer(call));
        let lt: LtRunner = Arc::new(move |args| {
            let call = args.join(" ");
            let (exit_code, stdout) = (answer.lock().unwrap())(&call);
            recorded.lock().unwrap().push(call);
            let stderr = if exit_code == 0 { "" } else { "Error: temporary failure" };
            Box::pin(async move {
                Ok(LtOutput {
                    exit_code: Some(exit_code),
                    stdout,
                    stderr: stderr.to_owned(),
                })
            })
        });
        Self { calls, lt }
    }

    pub(super) fn options(&self, interval_ms: u64) -> DueTaskOptions {
        DueTaskOptions {
            interval_ms,
            lt: Arc::clone(&self.lt),
        }
    }

    pub(super) fn acknowledgements(&self) -> Vec<String> {
        let calls = self.calls.lock().unwrap();
        calls
            .iter()
            .filter(|call| call.contains(" delivered "))
            .cloned()
            .collect()
    }

    pub(super) async fn wait_for_acknowledgement(&self, id: &str) {
        let delivered = format!(" delivered {id} ");
        tokio::time::timeout(Duration::from_secs(5), async {
            while !self.acknowledgements().iter().any(|call| call.contains(&delivered)) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the due task is acknowledged");
    }
}
