//! Behavioral tests for the pinned `supervisor-session` extension.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::shared_extensions as extension_support;
use pi_agent_core::agent::AgentMessage;
use pi_ai::http::{FetchClientOptions, fetch_with_options};
use pi_ai::request::BoxFuture;
use pi_ai::types::{AssistantContent, AssistantMessage, Modality, StopReason, TextContent, ToolCall};
use pi_ai::utils::event_stream::{AssistantMessageEventSender, create_assistant_message_event_stream};
use pi_coding_agent::bundled_extensions::supervisor_session::due_tasks::DueTaskOptions;
use pi_coding_agent::bundled_extensions::supervisor_session::server::{
    SUPERVISOR_SESSION_TOOL_NAMES, before_supervisor_agent_start,
};
use pi_coding_agent::bundled_extensions::supervisor_session::supervisor_session_extension;
use pi_coding_agent::core::extensions::runner::emit_session_shutdown_event;
use pi_coding_agent::core::extensions::types::{
    AgentSettledEvent, BeforeAgentStartEvent, CustomMessageContent, CustomMessagePayload, ExtensionEvent,
    ExtensionMode, ExtensionUiContext, ExtensionUiCustomFactory, ExtensionUiCustomOptions, ExtensionUiDialogOptions,
    NotifyType, RuntimeMailboxEvent, SessionShutdownEvent, SessionShutdownReason, SessionStartEvent,
    SessionStartReason, ToolCallEvent, ToolName,
};
use pi_coding_agent::core::extensions::{ExtensionRunner, create_extension_runtime};
use pi_coding_agent::core::host_relay_store::next_relay_mailbox;
use pi_coding_agent::core::model_registry::{ModelRegistry, ProviderConfigInput, ProviderModelInput};
use pi_coding_agent::core::session_control_db::{
    PostSupervisorRequestInput, PostUserQuestionInput, RuntimeMailboxAddress, RuntimeMailboxMessage,
    RuntimeMailboxMessageKind, RuntimeMailboxMessageStatus, RuntimeMailboxStoreRef, SupervisorRequest,
    SupervisorRequestKind, SupervisorRequestStatus, WritableSessionMetadata, claim_next_supervisor_request,
    complete_supervisor_request, get_control_db_path, list_runtime_mailbox_messages, list_user_questions,
    post_supervisor_request, post_user_question, read_supervisor_request, register_runtime_mailbox_listener,
    write_session_metadata,
};
use pi_coding_agent::core::session_manager::SharedSessionManager;
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::supervisor::request_wake::{get_supervisor_request_socket_path, notify_supervisor_request};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};

const REVIEW_PROVIDER: &str = "supervisor-review-test";
const REVIEW_MODEL: &str = "policy";
const REVIEW_INSTRUCTIONS: &str = "The saved evidence still lacks a passing build.";
const DUE_TASK_JSON: &str = r#"[{"id":"lt-7ccc","title":"Review pool order","description":"Move open-grove after paid members.","due_at":"2026-11-15T02:00:00Z"}]"#;

type SelectCallLog = Arc<Mutex<Vec<(JsString, Vec<JsString>)>>>;

struct TestUi {
    notifications: Arc<Mutex<Vec<JsString>>>,
    question_panels: Arc<AtomicUsize>,
    question_panel_response: Arc<Mutex<Option<JsValue>>>,
    select_result: Arc<Mutex<Option<JsString>>>,
    input_result: Arc<Mutex<Option<JsString>>>,
    select_calls: SelectCallLog,
    input_calls: Arc<Mutex<Vec<JsString>>>,
}

impl ExtensionUiContext for TestUi {
    fn select<'a>(
        &'a self,
        title: &JsString,
        options: &[JsString],
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, pi_js_compat::callback_error::CallbackError>> {
        self.select_calls
            .lock()
            .unwrap()
            .push((title.clone(), options.to_vec()));
        let selected = self.select_result.lock().unwrap().take();
        Box::pin(async move { Ok(selected) })
    }

    fn input<'a>(
        &'a self,
        title: &JsString,
        _placeholder: Option<&JsString>,
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, pi_js_compat::callback_error::CallbackError>> {
        self.input_calls.lock().unwrap().push(title.clone());
        let input = self.input_result.lock().unwrap().take();
        Box::pin(async move { Ok(input) })
    }

    fn custom<'a>(
        &'a self,
        _factory: ExtensionUiCustomFactory,
        _options: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<JsValue>, pi_js_compat::callback_error::CallbackError>> {
        self.question_panels.fetch_add(1, Ordering::SeqCst);
        let response = self.question_panel_response.lock().unwrap().clone().unwrap_or_else(|| {
            JsValue::object([
                ("answers", JsValue::Object(JsObject::new())),
                ("cancelled", JsValue::Bool(true)),
            ])
        });
        Box::pin(async move { Ok(Some(response)) })
    }

    fn notify(
        &self,
        message: &JsString,
        _notify_type: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.notifications.lock().unwrap().push(message.clone());
        Ok(())
    }
}

struct Harness {
    _directory: TempDir,
    runner: Arc<ExtensionRunner>,
    session: SharedSessionManager,
    control_db_path: JsString,
    messages: Arc<Mutex<Vec<CustomMessagePayload>>>,
    message_receiver: mpsc::UnboundedReceiver<CustomMessagePayload>,
    notifications: Arc<Mutex<Vec<JsString>>>,
    question_panels: Arc<AtomicUsize>,
    question_panel_response: Arc<Mutex<Option<JsValue>>>,
    select_result: Arc<Mutex<Option<JsString>>>,
    input_result: Arc<Mutex<Option<JsString>>>,
    select_calls: SelectCallLog,
    input_calls: Arc<Mutex<Vec<JsString>>>,
    abort_count: Arc<AtomicUsize>,
    idle: Arc<AtomicBool>,
    persist_reminders: Arc<AtomicBool>,
}

impl Harness {
    async fn start(&self) {
        let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
            reason: SessionStartReason::Startup,
            previous_session_file: None,
        });
        self.runner.emit(&mut event).await;
    }

    async fn settle(&self) {
        let mut event = ExtensionEvent::AgentSettled(AgentSettledEvent {});
        self.runner.emit(&mut event).await;
    }

    async fn shutdown(&self) {
        self.shutdown_with_reason(SessionShutdownReason::Quit).await;
    }

    async fn shutdown_with_reason(&self, reason: SessionShutdownReason) {
        emit_session_shutdown_event(
            self.runner.as_ref(),
            SessionShutdownEvent {
                reason,
                target_session_file: None,
                close_transcript: None,
            },
        )
        .await;
    }

    async fn receive_message(&mut self, custom_type: &str) -> CustomMessagePayload {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let message = self.message_receiver.recv().await.expect("message sender remains open");
                if message.custom_type == custom_type {
                    return message;
                }
            }
        })
        .await
        .expect("extension message arrives")
    }

    fn append_response(&self, arguments: JsObject) {
        let mut assistant = AssistantMessage::empty("anthropic-messages", "fixture", "fixture", 1.0);
        assistant.content = vec![AssistantContent::ToolCall(ToolCall::new(
            "supervisor-response-call",
            "supervisor_response",
            arguments,
        ))];
        assistant.stop_reason = StopReason::ToolUse;
        self.session
            .lock()
            .unwrap()
            .append_message(AgentMessage::Assistant(Box::new(assistant)))
            .unwrap();
    }

    fn append_text_response(&self, text: &str) {
        let mut assistant = AssistantMessage::empty("anthropic-messages", "fixture", "fixture", 1.0);
        assistant.content = vec![AssistantContent::Text(pi_ai::types::TextContent::new(text))];
        assistant.stop_reason = StopReason::Stop;
        self.session
            .lock()
            .unwrap()
            .append_message(AgentMessage::Assistant(Box::new(assistant)))
            .unwrap();
    }

    fn post_approval_request(&self) -> i64 {
        let request_id = post_supervisor_request(
            self.control_db_path.clone(),
            &PostSupervisorRequestInput {
                sender_session_id: "asking-session".into(),
                project_id: "pi".into(),
                kind: SupervisorRequestKind::ApprovalReview,
                payload: JsObject::from([("toolName".into(), JsValue::String("read".into()))]),
                reply_to: None,
                deadline_at: future_deadline(),
            },
        )
        .unwrap();
        notify_supervisor_request(&self.control_db_path);
        request_id
    }
}

async fn build_harness(supervisor: bool, tasks_url: Option<JsString>, due_task_options: DueTaskOptions) -> Harness {
    build_harness_with_supervisor_host(supervisor, tasks_url, due_task_options, None).await
}

async fn build_harness_with_supervisor_host(
    supervisor: bool,
    tasks_url: Option<JsString>,
    due_task_options: DueTaskOptions,
    supervisor_host: Option<JsString>,
) -> Harness {
    let model_registry = extension_support::model_registry().await;
    build_harness_with_settings(due_task_options, model_registry, |_, session_id| {
        let supervisor_id = if supervisor {
            session_id
        } else {
            "another-session".into()
        };
        let settings = supervisor_settings(supervisor_id, tasks_url, supervisor_host);
        SettingsManager::in_memory(settings, SettingsManagerCreateOptions::default())
    })
    .await
}

async fn build_harness_with_settings(
    due_task_options: DueTaskOptions,
    model_registry: Arc<ModelRegistry>,
    create_settings: impl FnOnce(&str, JsString) -> SettingsManager,
) -> Harness {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap().to_owned();
    let session = extension_support::session_manager(&cwd);
    let session_id = session.lock().unwrap().get_session_id().clone();
    let control_db_path = get_control_db_path(&cwd);
    let settings_manager = Arc::new(Mutex::new(create_settings(&cwd, session_id)));
    let runtime = create_extension_runtime();
    let extension = extension_support::extension(&runtime, &cwd, "<first-party:supervisor-session>", move |api| {
        supervisor_session_extension(api, due_task_options).unwrap();
    })
    .await;
    let notifications = Arc::new(Mutex::new(Vec::new()));
    let question_panels = Arc::new(AtomicUsize::new(0));
    let question_panel_response = Arc::new(Mutex::new(None));
    let select_result = Arc::new(Mutex::new(None));
    let input_result = Arc::new(Mutex::new(None));
    let select_calls = Arc::new(Mutex::new(Vec::new()));
    let input_calls = Arc::new(Mutex::new(Vec::new()));
    let messages = Arc::new(Mutex::new(Vec::new()));
    let (message_sender, message_receiver) = mpsc::unbounded_channel();
    let abort_count = Arc::new(AtomicUsize::new(0));
    let idle = Arc::new(AtomicBool::new(true));
    let persist_reminders = Arc::new(AtomicBool::new(true));
    let mut runner = ExtensionRunner::new(
        vec![extension],
        runtime,
        cwd,
        Arc::clone(&session),
        model_registry,
        Some(settings_manager),
    );
    runner.set_ui_context(
        Some(Arc::new(TestUi {
            notifications: Arc::clone(&notifications),
            question_panels: Arc::clone(&question_panels),
            question_panel_response: Arc::clone(&question_panel_response),
            select_result: Arc::clone(&select_result),
            input_result: Arc::clone(&input_result),
            select_calls: Arc::clone(&select_calls),
            input_calls: Arc::clone(&input_calls),
        })),
        ExtensionMode::Tui,
    );

    let actions = recording_supervisor_actions(&session, &messages, &persist_reminders, message_sender);
    let mut context_actions = extension_support::context_actions();
    let database_path = control_db_path.clone();
    context_actions.get_control_db_path = Some(Arc::new(move || Some(database_path.clone())));
    let idle_state = Arc::clone(&idle);
    context_actions.is_idle = Arc::new(move || idle_state.load(Ordering::SeqCst));
    let aborted = Arc::clone(&abort_count);
    context_actions.abort = Arc::new(move || {
        aborted.fetch_add(1, Ordering::SeqCst);
    });
    runner.bind_core(actions, context_actions, None).unwrap();

    Harness {
        _directory: directory,
        runner: Arc::new(runner),
        session,
        control_db_path,
        messages,
        message_receiver,
        notifications,
        question_panels,
        question_panel_response,
        select_result,
        input_result,
        select_calls,
        input_calls,
        abort_count,
        idle,
        persist_reminders,
    }
}

fn recording_supervisor_actions(
    session: &SharedSessionManager,
    messages: &Arc<Mutex<Vec<CustomMessagePayload>>>,
    persist_reminders: &Arc<AtomicBool>,
    message_sender: mpsc::UnboundedSender<CustomMessagePayload>,
) -> pi_coding_agent::core::extensions::ExtensionActions {
    let mut actions = extension_support::actions();
    let session_for_messages = Arc::clone(session);
    let recorded_messages = Arc::clone(messages);
    let persist_reminders_for_messages = Arc::clone(persist_reminders);
    actions.send_message = Arc::new(move |message, _options| {
        let persist_entry = message.custom_type != "reminder" || persist_reminders_for_messages.load(Ordering::SeqCst);
        if persist_entry {
            session_for_messages
                .lock()
                .unwrap()
                .append_custom_message_entry(
                    &message.custom_type,
                    message.content.clone(),
                    message.display,
                    message.details.clone(),
                )
                .map_err(|error| pi_coding_agent::core::extensions::types::HandlerError::new(error.to_string()))?;
        }
        recorded_messages.lock().unwrap().push(message.clone());
        let _ = message_sender.send(message);
        Ok(())
    });
    actions
}

fn supervisor_settings(
    session_id: JsString,
    tasks_url: Option<JsString>,
    supervisor_host: Option<JsString>,
) -> JsObject {
    let mut supervisor = JsObject::new();
    supervisor.insert("sessionId".into(), JsValue::String(session_id));
    if let Some(tasks_url) = tasks_url {
        supervisor.insert("tasksUrl".into(), JsValue::String(tasks_url));
    }
    if let Some(supervisor_host) = supervisor_host {
        supervisor.insert("host".into(), JsValue::String(supervisor_host));
    }
    JsObject::from([("supervisor".into(), JsValue::Object(supervisor))])
}

fn tool_call_event(name: &str) -> ToolCallEvent {
    ToolCallEvent {
        tool_name: ToolName::parse(name),
        tool_call_id: "fixture-call".to_owned(),
        bypass_permissions: false,
        input: JsObject::new(),
    }
}

fn incoming_supervisor_request_mail(recipient_session_id: JsString) -> RuntimeMailboxMessage {
    let now = pi_js_compat::date::js_now_millis() as i64;
    let created_at = pi_coding_agent::utils::iso_time::format_iso_millis(now);
    let deadline_at = pi_coding_agent::utils::iso_time::format_iso_millis(now + 3_600_000);
    let reply_to = JsValue::object([
        ("sessionId", JsValue::String("asking-session".into())),
        ("agentId", JsValue::Null),
        ("requestId", JsValue::String("mail-request-1".into())),
    ]);
    let body = JsValue::object([
        ("kind", JsValue::String("supervisor_advisory".into())),
        (
            "payload",
            JsValue::object([("question", JsValue::String("Is this pinned?".into()))]),
        ),
        ("projectId", JsValue::String("pi".into())),
        ("deadlineAt", JsValue::String(deadline_at.into())),
        ("replyTo", reply_to),
    ]);
    RuntimeMailboxMessage {
        id: 1,
        recipient: RuntimeMailboxAddress {
            session_id: recipient_session_id,
            agent_id: None,
        },
        sender: RuntimeMailboxAddress {
            session_id: "asking-session".into(),
            agent_id: None,
        },
        sender_host: None,
        kind: RuntimeMailboxMessageKind::Message,
        body: pi_js_compat::js_json::stringify_lossless(&body).into(),
        images: Vec::new(),
        thread_id: None,
        file_refs: None,
        target_checkpoint: None,
        from_user: None,
        store_ref: RuntimeMailboxStoreRef {
            message_id: "supervisor_request:mail-request-1".into(),
            session_path: "/asking-session.jsonl".into(),
        },
        status: RuntimeMailboxMessageStatus::Claimed,
        created_at: created_at.clone().into(),
        updated_at: created_at.into(),
        claimed_at: None,
        error: None,
    }
}

async fn wait_for_request_status(
    db: &JsString,
    request_id: i64,
    expected_status: SupervisorRequestStatus,
) -> SupervisorRequest {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(request) = read_supervisor_request(db.clone(), request_id).unwrap()
                && request.status == expected_status
            {
                return request;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Supervisor request reaches its expected status")
}

async fn wait_for_completed_request(db: &JsString, request_id: i64) -> SupervisorRequest {
    wait_for_request_status(db, request_id, SupervisorRequestStatus::Completed).await
}

fn supervisor_replies_with_kind(messages: &[RuntimeMailboxMessage], response_kind: &str) -> Vec<JsValue> {
    messages
        .iter()
        .filter(|message| {
            message.kind == RuntimeMailboxMessageKind::Reply && message.recipient.session_id == "asking-session"
        })
        .filter_map(|message| pi_js_compat::js_json::parse_lossless(&message.body).ok())
        .filter(|body| {
            body.get("response")
                .and_then(|response| response.get("kind"))
                .and_then(JsValue::as_string)
                .is_some_and(|kind| kind == response_kind)
        })
        .collect()
}

fn future_deadline() -> String {
    pi_coding_agent::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + 3_600_000)
}

fn post_path_question_request(db: &JsString, request_id: &str) -> i64 {
    let payload = pi_js_compat::js_json::parse_lossless(
        r#"{"questions":[{"question":"Which path should I use?","header":"Path","options":[{"label":"Local"},{"label":"Remote"}]}]}"#,
    )
    .unwrap()
    .as_object()
    .unwrap()
    .clone();
    post_supervisor_request(
        db.clone(),
        &PostSupervisorRequestInput {
            sender_session_id: "asking-session".into(),
            project_id: "pi".into(),
            kind: SupervisorRequestKind::Question,
            payload,
            reply_to: Some(JsValue::object([
                ("sessionId", JsValue::String("asking-session".into())),
                ("agentId", JsValue::Null),
                ("requestId", JsValue::String(request_id.into())),
            ])),
            deadline_at: future_deadline(),
        },
    )
    .unwrap()
}

fn seed_remote_ask_target(db: &JsString, session_id: &str, host: &str) {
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

fn seed_local_ask_target(harness: &Harness, session_id: &str, name: &str) {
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

async fn run_ask_command(harness: &Harness, args: &str) {
    let handler = harness.runner.get_command("ask").expect("/ask command").handler;
    handler(args.into(), harness.runner.create_command_context())
        .await
        .expect("command reports failures through notifications");
}

// Settings and the provider registry are process-wide. Run these fixtures in a child
// so no test can read or change another test's configuration.
fn isolate_agent_dir(test_name: &str) -> Option<PathBuf> {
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

fn register_deferred_reviewer(registry: &ModelRegistry, started: oneshot::Sender<AssistantMessageEventSender>) {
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

async fn start_deferred_goal_review(agent_dir: &Path) -> (Harness, i64, AssistantMessageEventSender) {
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

async fn finish_deferred_goal_review(harness: &Harness, request_id: i64, reply: AssistantMessageEventSender) {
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

#[tokio::test]
async fn reload_shutdown_closes_socket_without_waiting_for_instruction_review() {
    let Some(agent_dir) = isolate_agent_dir("reload_shutdown_closes_socket_without_waiting_for_instruction_review")
    else {
        return;
    };
    let (harness, request_id, reply) = start_deferred_goal_review(&agent_dir).await;
    let socket = get_supervisor_request_socket_path(&harness.control_db_path)
        .to_utf8()
        .unwrap();
    std::os::unix::net::UnixStream::connect(&socket).expect("the Supervisor wake socket is open");

    tokio::time::timeout(
        Duration::from_secs(2),
        harness.shutdown_with_reason(SessionShutdownReason::Reload),
    )
    .await
    .expect("reload shutdown must not wait for the instruction reviewer");
    assert_eq!(
        std::os::unix::net::UnixStream::connect(&socket).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    let pending = read_supervisor_request(&harness.control_db_path, request_id)
        .unwrap()
        .unwrap();
    assert_eq!(pending.status, SupervisorRequestStatus::Claimed);
    finish_deferred_goal_review(&harness, request_id, reply).await;
}

#[tokio::test]
async fn chat_cannot_use_supervisor_response_while_instruction_review_is_pending() {
    let Some(agent_dir) = isolate_agent_dir("chat_cannot_use_supervisor_response_while_instruction_review_is_pending")
    else {
        return;
    };
    let (harness, request_id, reply) = start_deferred_goal_review(&agent_dir).await;

    let blocked = harness
        .runner
        .emit_tool_gates(&mut tool_call_event("supervisor_response"))
        .await
        .unwrap()
        .expect("a chat tool call must be blocked after the request turn settles");
    assert_eq!(blocked.block, Some(true));
    assert_eq!(
        blocked.reason,
        Some(
            "supervisor_response answers [Supervisor request] messages only. Answer the user's message in plain text."
                .into()
        )
    );
    finish_deferred_goal_review(&harness, request_id, reply).await;
    harness.shutdown().await;
}

#[tokio::test]
async fn configured_session_serves_a_request_and_gates_supervisor_response() {
    let mut harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    assert!(harness.runner.get_tool_definition("inspect_session").is_some());
    assert!(harness.runner.get_tool_definition("supervisor_response").is_some());

    let blocked = harness
        .runner
        .emit_tool_gates(&mut tool_call_event("supervisor_response"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(blocked.block, Some(true));
    assert!(
        blocked
            .reason
            .unwrap()
            .contains("Answer the user's message in plain text")
    );
    assert!(
        harness
            .runner
            .emit_tool_gates(&mut tool_call_event("read"))
            .await
            .unwrap()
            .is_none()
    );
    let blocked_bash = harness
        .runner
        .emit_tool_gates(&mut tool_call_event("bash"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(blocked_bash.block, Some(true));
    assert!(blocked_bash.reason.unwrap().contains("cannot use bash"));

    let request_id = harness.post_approval_request();
    let request_message = harness.receive_message("supervisor_request").await;
    assert!(matches!(request_message.content, CustomMessageContent::Text(_)));
    assert!(
        harness
            .runner
            .emit_tool_gates(&mut tool_call_event("supervisor_response"))
            .await
            .unwrap()
            .is_none()
    );

    harness.append_response(JsObject::from([
        ("kind".into(), JsValue::String("approve".into())),
        ("reason".into(), JsValue::String("bounded read".into())),
    ]));
    harness.settle().await;
    let completed = wait_for_completed_request(&harness.control_db_path, request_id).await;
    assert_eq!(
        completed.response.unwrap().get("kind").and_then(JsValue::as_string),
        Some(&JsString::from("approve"))
    );
    let blocked_after_turn = harness
        .runner
        .emit_tool_gates(&mut tool_call_event("supervisor_response"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(blocked_after_turn.block, Some(true));
    harness.shutdown().await;
}

#[tokio::test]
async fn other_session_keeps_its_tools_and_does_not_start_the_supervisor_server() {
    let harness = build_harness(false, None, DueTaskOptions::default()).await;
    harness.start().await;
    assert!(harness.runner.get_tool_definition("inspect_session").is_none());
    assert!(
        harness
            .runner
            .emit_tool_gates(&mut tool_call_event("bash"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(harness.messages.lock().unwrap().is_empty());
    harness.shutdown().await;
}

#[tokio::test]
async fn request_policy_is_added_only_to_the_configured_session_prompt() {
    let supervisor = build_harness(true, None, DueTaskOptions::default()).await;
    let event = BeforeAgentStartEvent {
        prompt: "Hello".into(),
        images: None,
        system_prompt: "base prompt".into(),
        system_prompt_options: Default::default(),
    };
    let result = before_supervisor_agent_start(event, &supervisor.runner.create_context())
        .unwrap()
        .unwrap();
    assert!(result.system_prompt.unwrap().contains("# Supervisor requests"));

    let other = build_harness(false, None, DueTaskOptions::default()).await;
    let event = BeforeAgentStartEvent {
        prompt: "Hello".into(),
        images: None,
        system_prompt: "base prompt".into(),
        system_prompt_options: Default::default(),
    };
    assert!(
        before_supervisor_agent_start(event, &other.runner.create_context())
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn approval_request_interrupts_chat_and_resumes_after_the_queue_drains() {
    let mut harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.idle.store(false, Ordering::SeqCst);
    harness.start().await;
    let request_id = harness.post_approval_request();
    tokio::time::timeout(Duration::from_secs(5), async {
        while harness.abort_count.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("running chat turn is aborted");

    harness.idle.store(true, Ordering::SeqCst);
    harness.settle().await;
    let _request_message = harness.receive_message("supervisor_request").await;
    harness.append_response(JsObject::from([
        ("kind".into(), JsValue::String("reject".into())),
        ("reason".into(), JsValue::String("outside scope".into())),
    ]));
    harness.settle().await;
    let completed = wait_for_completed_request(&harness.control_db_path, request_id).await;
    assert_eq!(
        completed.response.unwrap().get("kind").and_then(JsValue::as_string),
        Some(&JsString::from("reject"))
    );
    let _resume_message = harness.receive_message("supervisor_resume").await;
    assert_eq!(
        harness
            .messages
            .lock()
            .unwrap()
            .iter()
            .filter(|message| message.custom_type == "supervisor_resume")
            .count(),
        1
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn due_tasks_are_delivered_and_acknowledged_through_a_local_server() {
    let stub = TasksStub::start(DUE_TASK_JSON, 204).await;
    let options = due_options(20);
    let mut harness = build_harness(true, Some(stub.url.clone()), options).await;
    harness.start().await;
    let reminder = harness.receive_message("reminder").await;
    let CustomMessageContent::Text(content) = reminder.content else {
        panic!("reminder content is text");
    };
    assert!(content.contains("Reminder due: lt-7ccc Review pool order"));
    assert!(content.contains("Move open-grove after paid members."));
    assert!(content.contains("context, not authorization"));

    harness.settle().await;
    stub.wait_for_acknowledgement().await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    {
        let requests = stub.requests.lock().unwrap();
        let acknowledgements = requests.iter().filter(|request| request.starts_with("POST ")).count();
        let reminders = harness
            .messages
            .lock()
            .unwrap()
            .iter()
            .filter(|message| message.custom_type == "reminder")
            .count();
        assert_eq!(acknowledgements, 1);
        assert_eq!(reminders, 1);
        assert!(requests.iter().any(|request| {
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer local-test-token")
        }));
        assert!(SUPERVISOR_SESSION_TOOL_NAMES.contains(&"inspect_session"));
        assert!(SUPERVISOR_SESSION_TOOL_NAMES.contains(&"interrupt_session"));
        assert!(
            requests
                .iter()
                .any(|request| request.ends_with("{\"due_at\":\"2026-11-15T02:00:00Z\"}"))
        );
    }
    harness.shutdown().await;
    stub.stop();
}

#[tokio::test]
async fn dropped_reminder_is_released_at_settle_and_delivered_again() {
    let stub = TasksStub::start(DUE_TASK_JSON, 204).await;
    let mut harness = build_harness(true, Some(stub.url.clone()), due_options(20)).await;
    harness.persist_reminders.store(false, Ordering::SeqCst);
    harness.start().await;
    let _dropped = harness.receive_message("reminder").await;

    harness.persist_reminders.store(true, Ordering::SeqCst);
    harness.settle().await;
    let _redelivered = harness.receive_message("reminder").await;
    harness.settle().await;
    stub.wait_for_acknowledgement().await;

    let reminder_count = harness
        .messages
        .lock()
        .unwrap()
        .iter()
        .filter(|message| message.custom_type == "reminder")
        .count();
    assert_eq!(reminder_count, 2);
    harness.shutdown().await;
    stub.stop();
}

#[tokio::test]
async fn stale_due_task_acknowledgement_is_accepted_without_retry_or_error() {
    let stub = TasksStub::start(DUE_TASK_JSON, 409).await;
    let mut harness = build_harness(true, Some(stub.url.clone()), due_options(20)).await;
    harness.start().await;
    let _reminder = harness.receive_message("reminder").await;
    harness.settle().await;
    stub.wait_for_acknowledgement().await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let acknowledgements = stub
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.starts_with("POST "))
        .count();
    assert_eq!(acknowledgements, 1);
    assert!(harness.notifications.lock().unwrap().is_empty());
    harness.shutdown().await;
    stub.stop();
}

#[tokio::test]
async fn failed_reminder_ack_does_not_block_other_acks_or_due_polls() {
    let failing = serde_json::json!({"id":"lt-a","title":"Failing acknowledgement","due_at":"2026-11-15T02:00:00Z"});
    let healthy = serde_json::json!({"id":"lt-b","title":"Healthy acknowledgement","due_at":"2026-11-15T02:00:00Z"});
    let later = serde_json::json!({"id":"lt-c","title":"Due later","due_at":"2026-11-15T02:00:00Z"});
    let stub = TasksStub::start_with_plan(
        vec![
            serde_json::json!([failing, healthy]).to_string(),
            serde_json::json!([later]).to_string(),
        ],
        std::collections::HashMap::from([("/tasks/lt-a/delivered".to_owned(), 503)]),
    )
    .await;
    let mut harness = build_harness(true, Some(stub.url.clone()), due_options(100)).await;
    harness.start().await;
    let _failing = harness.receive_message("reminder").await;
    let _healthy = harness.receive_message("reminder").await;

    harness.settle().await;
    stub.wait_for_acknowledgement_path("/tasks/lt-b/delivered").await;
    let later_reminder = harness.receive_message("reminder").await;
    let CustomMessageContent::Text(later_content) = later_reminder.content else {
        panic!("reminder content is text");
    };
    assert!(later_content.contains("Reminder due: lt-c"));

    harness.settle().await;
    stub.wait_for_acknowledgement_path("/tasks/lt-c/delivered").await;
    {
        let requests = stub.requests.lock().unwrap();
        assert!(
            requests
                .iter()
                .filter(|request| request.contains("GET /tasks/due "))
                .count()
                >= 2
        );
        assert!(
            requests
                .iter()
                .any(|request| request.contains("POST /tasks/lt-a/delivered "))
        );
        assert!(
            requests
                .iter()
                .any(|request| request.contains("POST /tasks/lt-b/delivered "))
        );
        assert!(
            requests
                .iter()
                .any(|request| request.contains("POST /tasks/lt-c/delivered "))
        );
    }
    assert!(
        harness
            .notifications
            .lock()
            .unwrap()
            .iter()
            .any(|notice| notice.contains("Acknowledging reminder lt-a returned 503"))
    );
    harness.shutdown().await;
    stub.stop();
}

#[tokio::test]
async fn supervisor_mailbox_request_is_ingested_and_served() {
    let mut harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    let session_id = harness.session.lock().unwrap().get_session_id().clone();
    let result = harness
        .runner
        .emit_runtime_mailbox(RuntimeMailboxEvent {
            message: incoming_supervisor_request_mail(session_id),
        })
        .await
        .unwrap();
    assert!(result.handled);

    let _request_message = harness.receive_message("supervisor_request").await;
    let request_id = 1;
    harness.append_response(JsObject::from([
        ("kind".into(), JsValue::String("advisory".into())),
        ("answer".into(), JsValue::String("The pinned contract matches.".into())),
    ]));
    harness.settle().await;
    let completed = wait_for_completed_request(&harness.control_db_path, request_id).await;
    assert_eq!(
        completed.response.unwrap().get("kind").and_then(JsValue::as_string),
        Some(&JsString::from("advisory"))
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn interrupt_session_tool_queues_a_remote_interrupt_with_the_reason() {
    let harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    let tool = harness
        .runner
        .get_tool_definition("interrupt_session")
        .expect("configured Supervisor registers interrupt_session");
    let host = JsString::from(remote_ask_host());
    let result = (tool.execute)(
        "interrupt-call".to_owned(),
        JsValue::object([
            ("sessionId", JsValue::String("worker-session".into())),
            ("host", JsValue::String(host.clone())),
            ("reason", JsValue::String("  stuck build  ".into())),
        ]),
        None,
        None,
        Some(harness.runner.create_context()),
    )
    .await
    .unwrap();
    let text = result
        .content
        .iter()
        .find_map(|content| match content {
            pi_ai::types::TextOrImageContent::Text(content) => Some(content.text.clone()),
            pi_ai::types::TextOrImageContent::Image(_) => None,
        })
        .expect("interrupt tool returns text");
    assert_eq!(
        text,
        JsString::from(format!(
            "Interrupt queued for session worker-session on host {}; the relay delivers it.",
            host.to_utf8().unwrap()
        ))
    );
    let relay = next_relay_mailbox(&harness.control_db_path, &host, None)
        .unwrap()
        .expect("remote interrupt is queued for relay");
    assert!(relay.message_id.starts_with("supervisor_interrupt:worker-session:"));
    assert_eq!(relay.session_path, "supervisor-mail");
    let messages = list_runtime_mailbox_messages(&harness.control_db_path).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].recipient.session_id, "worker-session");
    assert_eq!(
        messages[0].sender.session_id,
        harness.session.lock().unwrap().get_session_id().clone()
    );
    assert_eq!(
        messages[0].body,
        "Supervisor interrupt: stuck build\nIf a tool call or turn was running, the Supervisor stopped it. Continue your work with this in mind."
    );

    let empty_reason = (tool.execute)(
        "empty-reason".to_owned(),
        JsValue::object([
            ("sessionId", JsValue::String("remote-session".into())),
            ("host", JsValue::String(host.clone())),
            ("reason", JsValue::String("  ".into())),
        ]),
        None,
        None,
        Some(harness.runner.create_context()),
    )
    .await
    .unwrap_err();
    assert_eq!(empty_reason.message, "interrupt_session requires a reason");

    let supervisor_session_id = harness.session.lock().unwrap().get_session_id().clone();
    let self_interrupt = (tool.execute)(
        "self-interrupt".to_owned(),
        JsValue::object([
            ("sessionId", JsValue::String(supervisor_session_id)),
            ("reason", JsValue::String("stop".into())),
        ]),
        None,
        None,
        Some(harness.runner.create_context()),
    )
    .await
    .unwrap_err();
    assert_eq!(self_interrupt.message, "The Supervisor cannot interrupt itself");

    let stopped_session = (tool.execute)(
        "stopped-session".to_owned(),
        JsValue::object([
            ("sessionId", JsValue::String("missing-session".into())),
            ("reason", JsValue::String("stop".into())),
        ]),
        None,
        None,
        Some(harness.runner.create_context()),
    )
    .await
    .unwrap_err();
    assert_eq!(stopped_session.message, "Session missing-session is not running here");
    assert!(SUPERVISOR_SESSION_TOOL_NAMES.contains(&"interrupt_session"));
    harness.shutdown().await;
}

#[tokio::test]
async fn inspect_session_tool_returns_a_local_session_description() {
    let harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    let tool = harness
        .runner
        .get_tool_definition("inspect_session")
        .expect("configured Supervisor registers inspect_session");
    let result = (tool.execute)(
        "inspect-call".to_owned(),
        JsValue::object([("sessionId", JsValue::String("missing-session".into()))]),
        None,
        None,
        Some(harness.runner.create_context()),
    )
    .await
    .unwrap();
    let description = result
        .content
        .iter()
        .find_map(|content| match content {
            pi_ai::types::TextOrImageContent::Text(content) => Some(content.text.clone()),
            pi_ai::types::TextOrImageContent::Image(_) => None,
        })
        .expect("inspection returns text");
    assert!(description.contains("No session missing-session"));
    harness.shutdown().await;
}

fn remote_ask_host() -> String {
    format!(
        "{}-ask-test",
        gethostname::gethostname().to_str().expect("hostname is UTF-8")
    )
}

#[tokio::test]
async fn ask_command_stores_prefixed_question_and_queues_remote_delivery() {
    let Some(agent_dir) = isolate_agent_dir("ask_command_stores_prefixed_question_and_queues_remote_delivery") else {
        return;
    };
    std::fs::write(
        agent_dir.join("settings.json"),
        r#"{"supervisor":{"sessionId":"another-session"}}"#,
    )
    .unwrap();
    let harness = build_harness(false, None, DueTaskOptions::default()).await;
    let host_text = remote_ask_host();
    let host = JsString::from(host_text.clone());
    seed_remote_ask_target(&harness.control_db_path, "worker-7f3a", &host_text);

    run_ask_command(&harness, "worker  Why did the   build fail?").await;

    assert_eq!(
        *harness.notifications.lock().unwrap(),
        vec![JsString::from("Asked u1. The answer shows in pi questions.")]
    );
    let questions = list_user_questions(&harness.control_db_path).unwrap();
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].target_session_id, "worker-7f3a");
    assert_eq!(questions[0].target_host, Some(host.clone()));
    assert_eq!(questions[0].question, "Why did the   build fail?");

    let relay = next_relay_mailbox(&harness.control_db_path, &host, None)
        .unwrap()
        .expect("remote question is queued for relay");
    assert_eq!(relay.message_id, "user_question:1");
    assert_eq!(relay.session_path, "user-questions");
    let messages = list_runtime_mailbox_messages(&harness.control_db_path).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].recipient.session_id, "worker-7f3a");
    assert_eq!(messages[0].sender.session_id, "another-session");
    assert_eq!(
        messages[0].body,
        "User question 1: Why did the   build fail?\nAnswer it with answer_user_question { id: 1, answer }."
    );
}

fn trusted_ask_settings(cwd: &str) -> SettingsManager {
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

async fn ask_and_read_mailbox_sender(harness: &Harness, target_prefix: &str, target_session_id: &str) -> JsString {
    run_ask_command(harness, &format!("{target_prefix} Is the build ready?")).await;
    list_runtime_mailbox_messages(&harness.control_db_path)
        .unwrap()
        .into_iter()
        .find(|message| message.recipient.session_id == target_session_id)
        .expect("the question is queued for the worker")
        .sender
        .session_id
}

#[tokio::test]
async fn ask_command_uses_global_mailbox_sender_even_in_a_trusted_project() {
    let Some(agent_dir) = isolate_agent_dir("ask_command_uses_global_mailbox_sender_even_in_a_trusted_project") else {
        return;
    };
    let global_settings = agent_dir.join("settings.json");
    std::fs::write(&global_settings, r#"{"supervisor":{"sessionId":"global-supervisor"}}"#).unwrap();
    let registry = extension_support::model_registry().await;
    let harness =
        build_harness_with_settings(DueTaskOptions::default(), registry, |cwd, _| trusted_ask_settings(cwd)).await;
    seed_local_ask_target(&harness, "build-worker", "Build worker");
    assert_eq!(
        ask_and_read_mailbox_sender(&harness, "build", "build-worker").await,
        "global-supervisor"
    );

    std::fs::remove_file(global_settings).unwrap();
    seed_local_ask_target(&harness, "test-worker", "Test worker");
    assert_eq!(
        ask_and_read_mailbox_sender(&harness, "test", "test-worker").await,
        "pi-questions"
    );
}

#[tokio::test]
async fn ask_command_finds_remote_targets_in_stored_user_questions() {
    let harness = build_harness(false, None, DueTaskOptions::default()).await;
    let host_text = remote_ask_host();
    let host = JsString::from(host_text.clone());
    let previous_id = post_user_question(
        harness.control_db_path.clone(),
        &PostUserQuestionInput {
            target_host: Some(host.clone()),
            target_session_id: "worker-from-user-question".into(),
            question: "Previous user question".into(),
            parent_id: None,
        },
    )
    .unwrap();
    assert_eq!(previous_id, 1);

    run_ask_command(&harness, "worker-from Why is this failing?").await;

    let questions = list_user_questions(&harness.control_db_path).unwrap();
    assert_eq!(questions.len(), 2);
    let added_question = questions
        .iter()
        .find(|question| question.question == "Why is this failing?")
        .expect("question from /ask is stored");
    assert_eq!(added_question.target_session_id, "worker-from-user-question");
    assert_eq!(added_question.target_host, Some(host.clone()));
    assert_eq!(
        *harness.notifications.lock().unwrap(),
        vec![JsString::from("Asked u2. The answer shows in pi questions.")]
    );
    let relay = next_relay_mailbox(&harness.control_db_path, &host, None)
        .unwrap()
        .expect("new question is queued for the stored remote target");
    assert_eq!(relay.message_id, "user_question:2");
}

#[tokio::test]
async fn ask_command_picks_a_local_session_and_reads_the_question() {
    let harness = build_harness(false, None, DueTaskOptions::default()).await;
    seed_local_ask_target(&harness, "worker-local", "Local worker");
    *harness.select_result.lock().unwrap() = Some("worker-local Local worker".into());
    *harness.input_result.lock().unwrap() = Some(" Which package failed? ".into());

    run_ask_command(&harness, "").await;

    assert_eq!(
        *harness.select_calls.lock().unwrap(),
        vec![(
            JsString::from("Ask which session?"),
            vec![JsString::from("worker-local Local worker")],
        )]
    );
    assert_eq!(
        *harness.input_calls.lock().unwrap(),
        vec![JsString::from("Ask worker-local Local worker")]
    );
    let questions = list_user_questions(&harness.control_db_path).unwrap();
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].target_session_id, "worker-local");
    assert_eq!(questions[0].target_host, None);
    assert_eq!(questions[0].question, "Which package failed?");
    let messages = list_runtime_mailbox_messages(&harness.control_db_path).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].recipient.session_id, "worker-local");
}

#[tokio::test]
async fn ask_command_rejects_empty_ambiguous_unknown_and_invalid_targets() {
    let harness = build_harness(false, None, DueTaskOptions::default()).await;
    seed_local_ask_target(&harness, "another-session", "Supervisor");
    run_ask_command(&harness, "").await;
    let own_session_id = harness.session.lock().unwrap().get_session_id().to_utf8().unwrap();
    let host = remote_ask_host();
    seed_remote_ask_target(&harness.control_db_path, &own_session_id, &host);
    run_ask_command(&harness, "").await;
    seed_remote_ask_target(&harness.control_db_path, "worker-1", &host);
    seed_remote_ask_target(&harness.control_db_path, "worker-2", &host);
    run_ask_command(&harness, "worker hello?").await;
    run_ask_command(&harness, "missing hello?").await;
    run_ask_command(&harness, "worker-1").await;

    assert_eq!(
        *harness.notifications.lock().unwrap(),
        vec![
            JsString::from("No session can receive a question."),
            JsString::from("No session can receive a question."),
            JsString::from("worker matches 2 sessions; type more of the session ID."),
            JsString::from("No session ID starts with missing."),
            JsString::from("Usage: /ask [<session-id-prefix> <question>]"),
        ]
    );
    assert!(list_user_questions(&harness.control_db_path).unwrap().is_empty());
}

#[tokio::test]
async fn ask_command_does_nothing_when_target_selection_or_input_is_cancelled() {
    let harness = build_harness(false, None, DueTaskOptions::default()).await;
    let host = remote_ask_host();
    seed_remote_ask_target(&harness.control_db_path, "worker-7f3a", &host);

    run_ask_command(&harness, "").await;
    *harness.select_result.lock().unwrap() = Some(format!("{host}:worker-7f3a").into());
    *harness.input_result.lock().unwrap() = Some(" \t ".into());
    run_ask_command(&harness, "").await;

    assert!(harness.notifications.lock().unwrap().is_empty());
    assert!(list_user_questions(&harness.control_db_path).unwrap().is_empty());
    assert_eq!(harness.select_calls.lock().unwrap().len(), 2);
    assert_eq!(harness.input_calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn ask_command_reports_when_question_store_is_on_a_remote_supervisor() {
    let host = format!("{}-elsewhere", remote_ask_host());
    let harness =
        build_harness_with_supervisor_host(false, None, DueTaskOptions::default(), Some(host.clone().into())).await;

    run_ask_command(&harness, "worker hello?").await;

    assert_eq!(
        *harness.notifications.lock().unwrap(),
        vec![JsString::from(format!(
            "The question store is on {host}; run pi questions there."
        ))]
    );
    assert!(list_user_questions(&harness.control_db_path).unwrap().is_empty());
}

#[tokio::test]
async fn escalated_question_opens_tui_panel_and_cancel_sends_no_reply() {
    let mut harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    let payload = pi_js_compat::js_json::parse_lossless(
        r#"{"questions":[{"question":"Which path should I use?","header":"Path","options":[{"label":"Local"},{"label":"Remote"}]}]}"#,
    )
    .unwrap()
    .as_object()
    .unwrap()
    .clone();
    let reply_to = JsValue::object([
        ("sessionId", JsValue::String("asking-session".into())),
        ("agentId", JsValue::Null),
        ("requestId", JsValue::String("question-reply-1".into())),
    ]);
    let id = post_supervisor_request(
        harness.control_db_path.clone(),
        &PostSupervisorRequestInput {
            sender_session_id: "asking-session".into(),
            project_id: "pi".into(),
            kind: SupervisorRequestKind::Question,
            payload,
            reply_to: Some(reply_to),
            deadline_at: future_deadline(),
        },
    )
    .unwrap();
    notify_supervisor_request(&harness.control_db_path);
    let _request_message = harness.receive_message("supervisor_request").await;
    harness.append_text_response("I cannot decide without user input.");
    harness.settle().await;
    let escalated = wait_for_request_status(&harness.control_db_path, id, SupervisorRequestStatus::Escalated).await;
    assert_eq!(
        escalated
            .response
            .as_ref()
            .and_then(|response| response.get("kind"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("error"))
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while harness.question_panels.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("escalated question is sent to the TUI panel");
    tokio::time::sleep(Duration::from_millis(50)).await;

    let messages = list_runtime_mailbox_messages(harness.control_db_path.clone()).unwrap();
    assert_eq!(harness.question_panels.load(Ordering::SeqCst), 1);
    assert!(supervisor_replies_with_kind(&messages, "answer").is_empty());
    assert_eq!(supervisor_replies_with_kind(&messages, "error").len(), 1);
    harness.shutdown().await;
}

#[tokio::test]
async fn startup_recovery_replies_to_the_caller_of_an_expired_request() {
    let harness = build_harness(true, None, DueTaskOptions::default()).await;
    let reply_to = JsValue::object([
        ("sessionId", JsValue::String("asking-session".into())),
        ("agentId", JsValue::Null),
        ("requestId", JsValue::String("expired-advisory".into())),
    ]);
    let id = post_supervisor_request(
        harness.control_db_path.clone(),
        &PostSupervisorRequestInput {
            sender_session_id: "asking-session".into(),
            project_id: "pi".into(),
            kind: SupervisorRequestKind::SupervisorAdvisory,
            payload: JsObject::new(),
            reply_to: Some(reply_to),
            deadline_at: "2000-01-01T00:00:00.000Z".into(),
        },
    )
    .unwrap();

    harness.start().await;
    let completed = wait_for_request_status(&harness.control_db_path, id, SupervisorRequestStatus::Completed).await;
    assert_eq!(
        completed
            .response
            .as_ref()
            .and_then(|response| response.get("reason"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("Supervisor request deadline expired"))
    );
    let messages = list_runtime_mailbox_messages(harness.control_db_path.clone()).unwrap();
    assert_eq!(supervisor_replies_with_kind(&messages, "error").len(), 1);
    harness.shutdown().await;
}

#[tokio::test]
async fn reopens_only_persisted_escalated_questions_at_startup() {
    let harness = build_harness(true, None, DueTaskOptions::default()).await;
    let escalated_id = post_path_question_request(&harness.control_db_path, "restart-escalated");
    let escalated_claim = claim_next_supervisor_request(&harness.control_db_path, &"escalated-claim".into())
        .unwrap()
        .unwrap();
    complete_supervisor_request(
        harness.control_db_path.clone(),
        escalated_claim.id,
        &"escalated-claim".into(),
        &JsValue::object([
            ("kind", JsValue::String("escalate".into())),
            ("reason", JsValue::String("The user must choose.".into())),
        ]),
    )
    .unwrap();

    let completed_id = post_path_question_request(&harness.control_db_path, "restart-completed");
    let completed_claim = claim_next_supervisor_request(&harness.control_db_path, &"completed-claim".into())
        .unwrap()
        .unwrap();
    complete_supervisor_request(
        harness.control_db_path.clone(),
        completed_claim.id,
        &"completed-claim".into(),
        &JsValue::object([
            ("kind", JsValue::String("answer".into())),
            (
                "answers",
                JsValue::object([(
                    "Which path should I use?",
                    JsValue::object([
                        ("answer", JsValue::String("Local".into())),
                        ("reason", JsValue::String("The repo is local.".into())),
                    ]),
                )]),
            ),
            ("answeredBy", JsValue::String("supervisor".into())),
        ]),
    )
    .unwrap();

    harness.start().await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while harness.question_panels.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("persisted escalation reopens a question panel");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(harness.question_panels.load(Ordering::SeqCst), 1);
    assert_eq!(
        read_supervisor_request(harness.control_db_path.clone(), escalated_id)
            .unwrap()
            .unwrap()
            .status,
        SupervisorRequestStatus::Escalated
    );
    assert_eq!(
        read_supervisor_request(harness.control_db_path.clone(), completed_id)
            .unwrap()
            .unwrap()
            .status,
        SupervisorRequestStatus::Completed
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn user_answer_completes_escalation_and_reaches_the_asking_mailbox() {
    let mut harness = build_harness(true, None, DueTaskOptions::default()).await;
    *harness.question_panel_response.lock().unwrap() = Some(JsValue::object([
        (
            "answers",
            JsValue::object([("Which path should I use?", JsValue::String("Local".into()))]),
        ),
        ("cancelled", JsValue::Bool(false)),
    ]));
    harness.start().await;
    let id = post_path_question_request(&harness.control_db_path, "answer-escalated");
    notify_supervisor_request(&harness.control_db_path);
    let _request_message = harness.receive_message("supervisor_request").await;
    harness.append_text_response("I cannot decide without user input.");
    harness.settle().await;

    let answered = wait_for_completed_request(&harness.control_db_path, id).await;
    assert_eq!(harness.question_panels.load(Ordering::SeqCst), 1);
    let stored_response = answered.response.expect("user answer is stored");
    assert_eq!(
        stored_response.get("kind").and_then(JsValue::as_string),
        Some(&JsString::from("answer"))
    );
    assert_eq!(
        stored_response.get("answeredBy").and_then(JsValue::as_string),
        Some(&JsString::from("user"))
    );
    assert_eq!(
        stored_response
            .get("answers")
            .and_then(|answers| answers.get("Which path should I use?"))
            .and_then(|answer| answer.get("answer"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("Local"))
    );

    let messages = list_runtime_mailbox_messages(harness.control_db_path.clone()).unwrap();
    let answer_replies = supervisor_replies_with_kind(&messages, "answer");
    assert_eq!(answer_replies.len(), 1);
    assert_eq!(supervisor_replies_with_kind(&messages, "error").len(), 1);
    assert_eq!(
        answer_replies[0].get("answeredBy").and_then(JsValue::as_string),
        Some(&JsString::from("user"))
    );
    assert_eq!(
        answer_replies[0]
            .get("response")
            .and_then(|response| response.get("answeredBy"))
            .and_then(JsValue::as_string),
        Some(&JsString::from("user"))
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn inspect_session_tool_dispatches_remote_host_requests_through_the_relay() {
    let harness = build_harness(true, None, DueTaskOptions::default()).await;
    harness.start().await;
    let tool = harness
        .runner
        .get_tool_definition("inspect_session")
        .expect("configured Supervisor registers inspect_session");
    let controller = AbortController::new();
    let signal = controller.signal();
    let execute = Arc::clone(&tool.execute);
    let control_db_path = harness.control_db_path.clone();
    let context = harness.runner.create_context();
    let task = tokio::spawn(async move {
        execute(
            "inspect-remote-call".to_owned(),
            JsValue::object([
                ("sessionId", JsValue::String("worker-session".into())),
                ("host", JsValue::String("remote-fixture.invalid".into())),
            ]),
            Some(signal),
            None,
            Some(context),
        )
        .await
    });
    let request = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(message) =
                next_relay_mailbox(&control_db_path, &JsString::from("remote-fixture.invalid"), None).unwrap()
            {
                break message;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("remote inspection is queued for the requested host");

    assert!(request.message_id.starts_with("supervisor_inspect:"));
    controller.abort(None);
    let error = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("aborted remote inspection settles")
        .unwrap()
        .unwrap_err();
    assert_eq!(error.to_string(), "Session inspection cancelled");
    harness.shutdown().await;
}

#[tokio::test]
async fn due_tasks_do_not_poll_outside_the_configured_session() {
    let stub = TasksStub::start(DUE_TASK_JSON, 204).await;
    let harness = build_harness(false, Some(stub.url.clone()), due_options(10)).await;
    harness.start().await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(stub.requests.lock().unwrap().is_empty());
    assert!(harness.messages.lock().unwrap().is_empty());
    harness.shutdown().await;
    stub.stop();
}

fn due_options(interval_ms: u64) -> DueTaskOptions {
    let fetch = fetch_with_options(FetchClientOptions {
        http1_only: true,
        idle_timeout: Some(Duration::from_secs(2)),
    })
    .unwrap();
    DueTaskOptions {
        interval_ms,
        fetch,
        read_token: Arc::new(|| Ok("local-test-token".into())),
    }
}

struct TasksStub {
    url: JsString,
    requests: Arc<Mutex<Vec<String>>>,
    server: tokio::task::JoinHandle<()>,
}

impl TasksStub {
    async fn start(due_tasks: &str, ack_status: u16) -> Self {
        Self::start_with_responses(
            vec![due_tasks.to_owned()],
            std::collections::HashMap::from([("*".to_owned(), ack_status)]),
            Some(due_tasks.to_owned()),
        )
        .await
    }

    async fn start_with_plan(due_responses: Vec<String>, ack_statuses: std::collections::HashMap<String, u16>) -> Self {
        Self::start_with_responses(due_responses, ack_statuses, None).await
    }

    async fn start_with_responses(
        due_responses: Vec<String>,
        ack_statuses: std::collections::HashMap<String, u16>,
        repeat_due_until_ack: Option<String>,
    ) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let response_queue = Arc::new(Mutex::new(std::collections::VecDeque::from(due_responses)));
        let queued_responses = Arc::clone(&response_queue);
        let delivered = Arc::new(AtomicBool::new(false));
        let delivered_state = Arc::clone(&delivered);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let request = read_http_request(&mut stream).await;
                let is_due_read = request.starts_with("GET /tasks/due ");
                recorded.lock().unwrap().push(request.clone());
                let response = if is_due_read {
                    let body = queued_responses
                        .lock()
                        .unwrap()
                        .pop_front()
                        .or_else(|| {
                            repeat_due_until_ack
                                .as_ref()
                                .filter(|_| !delivered_state.load(Ordering::SeqCst))
                                .cloned()
                        })
                        .unwrap_or_else(|| "[]".to_owned());
                    http_response(200, "OK", &body)
                } else {
                    delivered_state.store(true, Ordering::SeqCst);
                    let path = request.split_whitespace().nth(1).unwrap_or_default();
                    let status = ack_statuses
                        .get(path)
                        .or_else(|| ack_statuses.get("*"))
                        .copied()
                        .unwrap_or(204);
                    match status {
                        204 => http_response(204, "No Content", ""),
                        409 => http_response(409, "Conflict", "{\"error\":\"stale\"}"),
                        _ => http_response(status, "Service Unavailable", "{\"error\":\"temporary failure\"}"),
                    }
                };
                if stream.write_all(&response).await.is_err() {
                    return;
                }
            }
        });
        Self {
            url: format!("http://{address}/").into(),
            requests,
            server,
        }
    }

    async fn wait_for_acknowledgement(&self) {
        self.wait_for_acknowledgement_path("*").await;
    }

    async fn wait_for_acknowledgement_path(&self, path: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let acknowledged = self.requests.lock().unwrap().iter().any(|request| {
                    request
                        .lines()
                        .next()
                        .is_some_and(|line| (path == "*" && line.starts_with("POST ")) || line.contains(path))
                });
                if acknowledged {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("due task acknowledgement reaches local server");
    }

    fn stop(self) {
        self.server.abort();
    }
}

async fn read_http_request(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        let count = stream.read(&mut chunk).await.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&chunk[..count]);
        let Some(header_end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        if bytes.len() >= header_end + 4 + content_length {
            return String::from_utf8(bytes).unwrap();
        }
    }
}

fn http_response(status: u16, reason: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}
