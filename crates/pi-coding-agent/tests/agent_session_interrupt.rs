use super::*;
use pi_js_compat::js_json::JsString;
use std::sync::Mutex;
use tokio::sync::Notify;

fn set_interrupt_responses(
    fixture: &Fixture,
    started: Arc<Notify>,
    captured: Arc<Mutex<Vec<pi_ai::types::UserContent>>>,
) {
    let first_started = Arc::clone(&started);
    let second_captured = Arc::clone(&captured);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_context: Context,
                  options: Option<SimpleStreamOptions>,
                  _state: pi_ai::providers::faux::FauxProviderStateSnapshot,
                  _model: Model| {
                let started = Arc::clone(&first_started);
                Box::pin(async move {
                    let signal = options
                        .expect("initial request options")
                        .stream
                        .request
                        .signal
                        .expect("initial request abort signal");
                    started.notify_one();
                    signal.wait().await;
                    Ok(faux_assistant_message(
                        "aborted response",
                        FauxAssistantMessageOptions {
                            stop_reason: Some(pi_ai::types::StopReason::Aborted),
                            ..Default::default()
                        },
                    ))
                })
            },
        )),
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |context: Context, _options, _state, _model| {
                let captured = Arc::clone(&second_captured);
                Box::pin(async move {
                    let user_content = context
                        .messages
                        .iter()
                        .rev()
                        .find_map(|message| match message {
                            pi_ai::types::Message::User(user) => Some(user.content.clone()),
                            _ => None,
                        })
                        .expect("replacement user message");
                    captured.lock().unwrap().push(user_content);
                    Ok(faux_assistant_message(
                        "replacement response",
                        FauxAssistantMessageOptions::default(),
                    ))
                })
            },
        )),
    ]);
}

async fn start_blocked_prompt(
    fixture: &Fixture,
    started: &Notify,
) -> tokio::task::JoinHandle<Result<(), pi_coding_agent::core::agent_session::AgentSessionError>> {
    let session = fixture.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("initial request", PromptOptions::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .expect("initial provider request starts");
    prompt
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn blocked_turn_wake_does_not_copy_message_payloads() {
    const PROBE: &str = "PI_BLOCKED_TURN_WAKE_RSS";
    if std::env::var_os(PROBE).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(PROBE, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.contains("blocked wake peak growth:"),
            "{stderr}"
        );
        eprint!("{stderr}");
        return;
    }
    let mut settings = pi_js_compat::js_json::JsObject::new();
    settings.insert(
        "supervisor".into(),
        JsValue::from(json!({"sessionId":"supervisor-session"})),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            persist_session: true,
            ..Default::default()
        },
    )
    .await;
    let started = Arc::new(Notify::new());
    set_interrupt_responses(&fixture, started.clone(), Arc::default());
    let prompt = start_blocked_prompt(&fixture, &started).await;
    enqueue_test_supervisor_interrupt(&fixture, "older request");
    let agent = fixture.session.agent();
    agent.append_message(AgentMessage::User(pi_ai::types::UserMessage {
        role: pi_ai::types::UserRole::Tag,
        timestamp: pi_js_compat::date::js_now_millis() + 60_000.0,
        content: pi_ai::types::UserContent::Text(JsString::from_utf16(vec![120; 8 * 1024 * 1024])),
        provider_native: None,
        input_source: None,
    }));
    agent.append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
        "later reply",
        Default::default(),
    ))));
    let peak_kib = || -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let peak = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
        peak.split_whitespace().nth(1).unwrap().parse().unwrap()
    };
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let baseline = peak_kib();
    fixture.session.drain_runtime_coordination().await.unwrap();
    let growth = peak_kib().saturating_sub(baseline);
    assert!(fixture.session.is_streaming(), "stale interrupt stopped the newer turn");
    eprintln!("blocked wake peak growth: {growth} KiB");
    assert!(growth < 8192, "mailbox wake copied message content: {growth} KiB");
    agent.truncate_messages(1);
    fixture
        .session
        .interrupt(&JsString::default(), pi_ai::types::InputSource::Interactive)
        .await
        .unwrap();
    prompt.await.unwrap().unwrap();
    fixture.session.dispose();
}

fn image_block(image: pi_ai::types::ImageContent) -> pi_ai::types::TextOrImageContent {
    pi_ai::types::TextOrImageContent::Image(image)
}

#[test]
#[ignore = "spawned by background_sqlite_contention_reporting_is_silent_but_reports_other_errors"]
fn background_sqlite_reporting_child() {
    let mode = std::env::var("PI_TEST_SQLITE_REPORT_MODE").expect("child test mode");
    let message = "Failed to refresh runtime mailbox listeners:";
    if mode == "contention" {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("locked.sqlite");
        let lock = rusqlite::Connection::open(&path).unwrap();
        lock.execute_batch("BEGIN IMMEDIATE").unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA busy_timeout = 0").unwrap();
        let error: pi_coding_agent::core::sqlite::ControlDbError =
            db.execute_batch("BEGIN IMMEDIATE").unwrap_err().into();
        pi_coding_agent::core::sqlite::report_background_sqlite_error(message, &error);
    } else {
        let error = pi_coding_agent::core::sqlite::ControlDbError::new("forced listener refresh failure");
        pi_coding_agent::core::sqlite::report_background_sqlite_error(message, &error);
    }
}

#[test]
fn background_sqlite_contention_reporting_is_silent_but_reports_other_errors() {
    use std::process::Command;

    let executable = std::env::current_exe().expect("current test executable");
    let run_child = |mode: &str| {
        Command::new(&executable)
            .args([
                "--exact",
                "interrupt::background_sqlite_reporting_child",
                "--ignored",
                "--nocapture",
            ])
            .env("PI_TEST_SQLITE_REPORT_MODE", mode)
            .output()
            .expect("spawn SQLite report child")
    };

    let contention = run_child("contention");
    assert!(contention.status.success());
    assert!(!String::from_utf8_lossy(&contention.stderr).contains("Failed to refresh runtime mailbox listeners:"));

    let other_error = run_child("other");
    assert!(other_error.status.success());
    let stderr = String::from_utf8_lossy(&other_error.stderr);
    assert!(stderr.contains("Failed to refresh runtime mailbox listeners:"));
    assert!(stderr.contains("forced listener refresh failure"));
}

fn enqueue_test_supervisor_interrupt(fixture: &Fixture, reason: &str) {
    use pi_coding_agent::core::session_control_db::{
        EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
        RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message,
    };

    let target_session_id = fixture.session.session_id();
    let message_id = JsString::from(format!(
        "supervisor_interrupt:{}:test",
        target_session_id.to_utf8().expect("session ID is UTF-8")
    ));
    let body = JsString::from(format!(
        "Supervisor interrupt: {}\nIf a tool call or turn was running, the Supervisor stopped it. Continue your work with this in mind.",
        reason.trim()
    ));
    let message = pi_js_compat::js_json::JsValue::Object(pi_js_compat::js_json::JsObject::from([
        ("body".into(), pi_js_compat::js_json::JsValue::String(body)),
        ("id".into(), pi_js_compat::js_json::JsValue::String(message_id.clone())),
        ("kind".into(), pi_js_compat::js_json::JsValue::String("message".into())),
        (
            "status".into(),
            pi_js_compat::js_json::JsValue::String("pending".into()),
        ),
        (
            "fromAgentId".into(),
            pi_js_compat::js_json::JsValue::String("main".into()),
        ),
        (
            "toAgentId".into(),
            pi_js_compat::js_json::JsValue::String("main".into()),
        ),
    ]));
    let input = EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: None,
        recipient: RuntimeMailboxAddress {
            session_id: target_session_id,
            agent_id: None,
        },
        sender: RuntimeMailboxAddress {
            session_id: "supervisor-session".into(),
            agent_id: None,
        },
        kind: RuntimeMailboxMessageKind::Message,
        store_ref: RuntimeMailboxStoreRef {
            message_id,
            session_path: "supervisor-mail".into(),
        },
        message,
        updated_at: None,
    };
    let control_db_path = JsString::from(fixture._temp_dir.path().join("control.db").to_str().unwrap());
    enqueue_stored_runtime_mailbox_message(control_db_path, &input).expect("queue Supervisor interrupt");
}

fn capture_faux_context_response(
    captured: Arc<Mutex<Vec<String>>>,
    tool_call_id: &'static str,
) -> pi_ai::providers::faux::FauxResponseStep {
    use pi_ai::providers::faux::faux_tool_call;
    use pi_ai::types::{AssistantContent, StopReason, TextContent};

    pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
        let captured = Arc::clone(&captured);
        Box::pin(async move {
            captured
                .lock()
                .unwrap()
                .push(serde_json::to_string(&context.messages).unwrap());
            Ok(faux_assistant_message(
                vec![
                    AssistantContent::Text(TextContent::new("Done.")),
                    faux_tool_call(
                        "end_turn",
                        pi_js_compat::js_json::JsObject::from([(
                            "reason".into(),
                            pi_js_compat::js_json::JsValue::String("Done.".into()),
                        )]),
                        Some(tool_call_id.to_owned()),
                    ),
                ],
                FauxAssistantMessageOptions {
                    stop_reason: Some(StopReason::ToolUse),
                    ..Default::default()
                },
            ))
        })
    }))
}

#[tokio::test]
async fn supervisor_interrupt_stops_a_blocked_bash_turn_and_keeps_queued_follow_up() {
    use pi_ai::providers::faux::faux_tool_call;
    use pi_ai::types::StopReason;
    use pi_coding_agent::core::runtime_process::{is_process_identity_alive, read_process_identity};
    use pi_coding_agent::core::tools::bash::BashTool;
    use pi_js_compat::js_json::{JsObject, JsValue};

    let _signal_wake_guard = RUNTIME_MAILBOX_SIGNAL_TEST_LOCK.lock().await;
    let workspace = tempfile::tempdir().unwrap();
    let cwd = JsString::from(workspace.path().to_str().unwrap());
    let mut settings = JsObject::new();
    settings.insert(
        "supervisor".into(),
        JsValue::from(json!({"sessionId": "supervisor-session"})),
    );
    let bash: Arc<dyn pi_agent_core::agent::types::AgentTool> = Arc::new(BashTool::new(cwd.clone()));
    let fixture = fixture_with_multi_agent(
        settings,
        vec![bash],
        Some(vec!["bash".to_owned()]),
        Some(vec!["bash".to_owned()]),
        FixtureOverrides {
            persist_session: true,
            cwd: Some(cwd),
            ..Default::default()
        },
    )
    .await;
    let pid_file = workspace.path().join("bash.pid");
    let command = format!("echo $$ > {}; sleep 600", pid_file.to_str().unwrap());
    let first_response = faux_assistant_message(
        vec![faux_tool_call(
            "bash",
            JsObject::from([("command".into(), JsValue::String(command.into()))]),
            Some("blocked-bash".to_owned()),
        )],
        FauxAssistantMessageOptions {
            stop_reason: Some(StopReason::ToolUse),
            ..Default::default()
        },
    );
    let captured_contexts = Arc::new(Mutex::new(Vec::<String>::new()));
    fixture.faux.set_responses(vec![
        first_response.into(),
        capture_faux_context_response(Arc::clone(&captured_contexts), "finish-interrupt"),
        capture_faux_context_response(Arc::clone(&captured_contexts), "finish-follow-up"),
    ]);

    let session = fixture.session.clone();
    let initial_prompt = tokio::spawn(async move {
        session
            .prompt("start the blocked command", PromptOptions::default())
            .await
    });
    let shell_identity = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok(pid_text) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = pid_text.trim().parse::<u32>()
                && let Ok(identity) = read_process_identity(pid)
            {
                return identity;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Bash shell starts");
    fixture.session.follow_up("then summarize", Some(&[])).await.unwrap();
    enqueue_test_supervisor_interrupt(&fixture, "  skip the stuck build  ");

    assert_interrupt_and_follow_up_delivered(&captured_contexts, &fixture).await;
    let prompt_result = tokio::time::timeout(std::time::Duration::from_secs(5), initial_prompt)
        .await
        .expect("interrupted turn and queued follow-up finish")
        .expect("initial prompt task");
    fixture.session.dispose();

    let delivered_contexts = captured_contexts.lock().unwrap().clone();
    assert!(
        delivered_contexts
            .iter()
            .any(|context| context.contains("Supervisor interrupt: skip the stuck build"))
    );
    assert!(
        delivered_contexts
            .iter()
            .any(|context| context.contains("then summarize"))
    );
    assert!(!is_process_identity_alive(&shell_identity));
    prompt_result.expect("initial prompt succeeds");
}

async fn assert_interrupt_and_follow_up_delivered(captured_contexts: &Mutex<Vec<String>>, fixture: &Fixture) {
    let delivered_interrupt = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let delivered = {
                let contexts = captured_contexts.lock().unwrap();
                let interrupt_received = contexts
                    .iter()
                    .any(|context| context.contains("Supervisor interrupt: skip the stuck build"));
                interrupt_received.then(|| contexts.clone())
            };
            if let Some(contexts) = delivered {
                return contexts;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Supervisor interrupt resumes the blocked turn");
    if !delivered_interrupt
        .iter()
        .any(|context| context.contains("then summarize"))
    {
        let follow_up_delivery = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if captured_contexts
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|context| context.contains("then summarize"))
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(
            follow_up_delivery.is_ok(),
            "queued follow-up was not delivered; contexts={:?}, remaining={:?}, has_pending_messages={}",
            captured_contexts.lock().unwrap().as_slice(),
            fixture.session.get_follow_up_messages(),
            fixture.session.has_pending_messages()
        );
    }
}

#[test]
fn blocked_turn_interrupt_requires_a_fresh_message_from_the_configured_supervisor() {
    use pi_coding_agent::core::blocked_turn_mailbox::read_blocked_turn_mailbox_action;
    use pi_coding_agent::core::session_control_db::{RuntimeMailboxAddress, register_runtime_mailbox_listener};
    use pi_coding_agent::supervisor::interrupt::send_supervisor_interrupt;
    use pi_coding_agent::supervisor::mail::SupervisorAddress;
    use pi_js_compat::js_json::{JsObject, JsValue};

    let temporary = tempfile::tempdir().unwrap();
    let control_db_path = JsString::from(temporary.path().join("control.sqlite").to_str().unwrap());
    let target_session_id = JsString::from("worker-session");
    let recipient = RuntimeMailboxAddress {
        session_id: target_session_id.clone(),
        agent_id: None,
    };
    let target = SupervisorAddress {
        session_id: target_session_id,
        host: None,
    };
    register_runtime_mailbox_listener(
        &control_db_path,
        &recipient,
        std::process::id(),
        None,
        Default::default(),
    )
    .unwrap();
    send_supervisor_interrupt(
        &control_db_path,
        &JsString::from("supervisor-session"),
        &target,
        &JsString::from("stop the stuck build"),
    )
    .unwrap();
    let started_before = pi_js_compat::date::js_now_millis() - 60_000.0;
    let mut global_settings = JsObject::new();
    global_settings.insert(
        "supervisor".into(),
        JsValue::from(json!({"sessionId":"supervisor-session"})),
    );
    let action = |settings: &JsObject, started_at| {
        read_blocked_turn_mailbox_action(&control_db_path, &recipient, started_at, settings, None).unwrap()
    };

    assert!(action(&global_settings, started_before));
    assert!(!action(
        &global_settings,
        pi_js_compat::date::js_now_millis() + 60_000.0
    ));

    let mut wrong_supervisor = JsObject::new();
    wrong_supervisor.insert(
        "supervisor".into(),
        JsValue::from(json!({"sessionId":"different-supervisor"})),
    );
    assert!(!action(&wrong_supervisor, started_before));

    let remote_host = pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str()) + "-remote";
    let mut remote_supervisor = JsObject::new();
    remote_supervisor.insert(
        "supervisor".into(),
        JsValue::from(json!({"sessionId":"supervisor-session","host":remote_host})),
    );
    assert!(!action(&remote_supervisor, started_before));
}

#[tokio::test]
async fn relayed_supervisor_interrupt_is_authorized_by_the_configured_remote_host() {
    use pi_coding_agent::core::blocked_turn_mailbox::read_blocked_turn_mailbox_action;
    use pi_coding_agent::core::session_control_db::{
        RuntimeMailboxAddress, list_runtime_mailbox_messages, register_runtime_mailbox_listener,
    };
    use pi_coding_agent::supervisor::interrupt::send_supervisor_interrupt;
    use pi_js_compat::js_json::{JsObject, JsValue};

    let temporary = tempfile::tempdir().unwrap();
    let supervisor_db = JsString::from(temporary.path().join("supervisor.sqlite").to_str().unwrap());
    let target_db = JsString::from(temporary.path().join("target.sqlite").to_str().unwrap());
    let supervisor_host = JsString::from("supervisor-host");
    let target_host = JsString::from("target-host");
    let target_session_id = JsString::from("worker-session");
    let recipient = RuntimeMailboxAddress {
        session_id: target_session_id.clone(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(&target_db, &recipient, std::process::id(), None, Default::default()).unwrap();

    let _pair = relay_pair::pair_relays(&target_db, &target_host, &supervisor_db, &supervisor_host, false);

    send_supervisor_interrupt(
        &supervisor_db,
        &JsString::from("supervisor-session"),
        &pi_coding_agent::supervisor::mail::SupervisorAddress {
            session_id: target_session_id.clone(),
            host: Some(target_host),
        },
        &JsString::from("stop the remote stuck build"),
    )
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if !list_runtime_mailbox_messages(&target_db).unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("target host receives the relayed interrupt");
    let messages = list_runtime_mailbox_messages(&target_db).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].sender_host, Some(supervisor_host.clone()));

    let mut global_settings = JsObject::new();
    global_settings.insert(
        "supervisor".into(),
        JsValue::from(json!({"sessionId":"supervisor-session","host":"supervisor-host"})),
    );
    let turn_started_at = pi_js_compat::date::js_now_millis() - 60_000.0;
    let action =
        read_blocked_turn_mailbox_action(&target_db, &recipient, turn_started_at, &global_settings, None).unwrap();
    assert!(action);
}

#[tokio::test]
async fn interrupt_preserves_an_image_only_follow_up_when_text_is_empty() {
    let fixture = fixture().await;
    let started = Arc::new(Notify::new());
    let captured = Arc::new(Mutex::new(Vec::new()));
    set_interrupt_responses(&fixture, Arc::clone(&started), Arc::clone(&captured));
    let initial_prompt = start_blocked_prompt(&fixture, &started).await;
    let image = pi_ai::types::ImageContent::new("AQID", "image/png");
    fixture
        .session
        .follow_up("", Some(std::slice::from_ref(&image)))
        .await
        .expect("queue image follow-up");

    fixture
        .session
        .interrupt(&JsString::default(), pi_ai::types::InputSource::Interactive)
        .await
        .expect("interrupt and submit queued image");
    initial_prompt
        .await
        .expect("initial prompt task")
        .expect("initial prompt");

    assert_eq!(
        *captured.lock().unwrap(),
        vec![pi_ai::types::UserContent::Blocks(vec![
            pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new("")),
            image_block(image),
        ])]
    );
    assert_eq!(fixture.session.pending_message_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn interrupt_without_user_input_aborts_without_replacement_prompt() {
    let fixture = fixture().await;
    let started = Arc::new(Notify::new());
    let captured = Arc::new(Mutex::new(Vec::new()));
    set_interrupt_responses(&fixture, Arc::clone(&started), Arc::clone(&captured));
    let initial_prompt = start_blocked_prompt(&fixture, &started).await;

    fixture
        .session
        .interrupt(&JsString::default(), pi_ai::types::InputSource::Interactive)
        .await
        .expect("abort without queued input");
    initial_prompt
        .await
        .expect("initial prompt task")
        .expect("initial prompt");

    assert!(captured.lock().unwrap().is_empty());
    assert_eq!(fixture.session.pending_message_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn interrupt_releases_reservation_when_replacement_prompt_fails() {
    let fixture = fixture().await;
    let started = Arc::new(Notify::new());
    let captured = Arc::new(Mutex::new(Vec::new()));
    set_interrupt_responses(&fixture, Arc::clone(&started), Arc::clone(&captured));
    let initial_prompt = start_blocked_prompt(&fixture, &started).await;
    fixture
        .session
        .follow_up("Queued before failure", Some(&[]))
        .await
        .expect("queue follow-up");
    let mut model = fixture.session.model();
    model.provider = "unconfigured-interrupt".to_owned();
    fixture.session.agent().set_model(model);

    assert!(
        fixture
            .session
            .interrupt(&JsString::default(), pi_ai::types::InputSource::Interactive)
            .await
            .is_err()
    );
    initial_prompt
        .await
        .expect("initial prompt task")
        .expect("initial prompt");

    assert!(captured.lock().unwrap().is_empty());
    assert_eq!(fixture.session.pending_message_count(), 0);
    fixture.session.dispose();
}

#[tokio::test]
async fn interrupt_combines_queued_text_images_and_explicit_text_in_order() {
    let fixture = fixture().await;
    let started = Arc::new(Notify::new());
    let captured = Arc::new(Mutex::new(Vec::new()));
    set_interrupt_responses(&fixture, Arc::clone(&started), Arc::clone(&captured));
    let initial_prompt = start_blocked_prompt(&fixture, &started).await;
    let images = [
        pi_ai::types::ImageContent::new("AQID", "image/png"),
        pi_ai::types::ImageContent::new("BAUG", "image/png"),
    ];
    fixture
        .session
        .steer("  Describe both images  ", Some(&images))
        .await
        .expect("queue steering text and images");
    fixture
        .session
        .agent()
        .follow_up(AgentMessage::Assistant(Box::new(faux_assistant_message(
            "discarded assistant queue entry",
            FauxAssistantMessageOptions::default(),
        ))));
    fixture
        .session
        .follow_up("Include their colors", Some(&[]))
        .await
        .expect("queue follow-up text");
    fixture
        .session
        .follow_up("   ", Some(&[]))
        .await
        .expect("queue whitespace-only follow-up");

    fixture
        .session
        .interrupt(
            &JsString::from("  Include their labels  "),
            pi_ai::types::InputSource::Interactive,
        )
        .await
        .expect("interrupt and submit combined input");
    initial_prompt
        .await
        .expect("initial prompt task")
        .expect("initial prompt");

    assert_eq!(
        *captured.lock().unwrap(),
        vec![pi_ai::types::UserContent::Blocks(vec![
            pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                "Describe both images  \n\nInclude their colors\n\n  Include their labels",
            )),
            image_block(images[0].clone()),
            image_block(images[1].clone()),
        ])]
    );
    assert_eq!(fixture.session.pending_message_count(), 0);
    fixture.session.dispose();
}

#[path = "support/relay_pair.rs"]
mod relay_pair;
