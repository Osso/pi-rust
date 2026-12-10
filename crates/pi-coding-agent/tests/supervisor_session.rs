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

#[path = "supervisor_session/support_1.rs"]
mod support_1;

#[path = "supervisor_session/support_2.rs"]
mod support_2;

#[path = "supervisor_session/part_1.rs"]
mod part_1;

#[path = "supervisor_session/part_2.rs"]
mod part_2;

use support_1::*;
use support_2::*;
