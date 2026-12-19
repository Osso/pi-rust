//! Behavioral tests for agents-core runtime, registration, and mailbox flows.

#[cfg(unix)]
#[path = "support/remote_child_grants.rs"]
mod remote_child_grants;

use pi_js_compat::js_json::JsString;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use pi_agent_core::AgentMessage;
use pi_agent_core::agent::types::AgentToolResult;
use pi_ai::request::BoxFuture;
use pi_coding_agent::bundled_extensions::agents_core::agent_name_tool::{RenameAgentParams, rename_agent};
use pi_coding_agent::bundled_extensions::agents_core::control_runtime::{
    AgentSteeringRequest, AgentSteeringRuntimeBinding, CancelAgentParams, cancel_agent, request_agent_steering,
    steer_agent,
};
use pi_coding_agent::bundled_extensions::agents_core::mailbox_runtime::{
    ContactParentParams, SendAgentMessageParams, contact_parent, send_agent_message,
};
use pi_coding_agent::bundled_extensions::agents_core::runtime::{
    MultiAgentExtensionOptions, create_multi_agent_pi_request_handler, create_multi_agent_runtime_handles,
    multi_agent_extension, wait_agents,
};
use pi_coding_agent::bundled_extensions::agents_core::shared::{
    ChildAgentDispatchInput, ChildAgentSession, ChildAgentSessionFactory, empty_agent,
};
use pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::{SpawnAgentRuntimeInput, spawn_agent};
use pi_coding_agent::bundled_extensions::agents_core::viewer::{ListAgentsParams, list_agents};
use pi_coding_agent::core::desktop_notification::{DesktopNotification, DesktopNotificationHandle, DesktopNotifier};
use pi_coding_agent::core::event_bus::{EventBus, EventBusController, EventRequest};
use pi_coding_agent::core::extensions::types::{
    ExtensionActions, ExtensionContext, ExtensionContextActions, ExtensionMode, ExtensionUiContext, NotifyType,
};
use pi_coding_agent::core::extensions::{ExtensionRunner, create_extension_runtime, load_extension_from_factory};
use pi_coding_agent::core::multi_agent_store::{
    AgentLifecycle, AgentResult, AgentSnapshot, AgentTranscriptCommandResult, LifecycleNotificationLifecycle,
    MultiAgentStore, MultiAgentStoreOptions, SessionPersistence,
};
use pi_coding_agent::core::session_control_db::{
    bootstrap_multi_agent_agent, get_control_db_path, list_runtime_mailbox_messages, read_multi_agent_agent,
    write_session_metadata,
};
use pi_coding_agent::core::session_manager::{SessionManager, SharedSessionManager};
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsValue as Value;

#[tokio::test]
async fn background_completion_notification_rejection_escapes_continuation() {
    if std::env::var_os("PI_BG_NOTIFY_REJECTION_PROBE").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "agents_core_runtime::background_completion_notification_rejection_escapes_continuation",
                "--nocapture",
            ])
            .env("PI_BG_NOTIFY_REJECTION_PROBE", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let sender = Mutex::new(Some(sender));
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(error) = info.payload().downcast_ref::<CallbackError>() {
            if let Some(sender) = sender.lock().unwrap().take() {
                sender.send(error.thrown_value()).unwrap();
            }
        } else {
            previous(info);
        }
    }));
    let test = test_dir();
    let store = store_with_persistence(&test);
    let ui = Arc::new(RejectBackgroundCompletion::default());
    let options = MultiAgentExtensionOptions {
        store: Some(store.clone()),
        create_child_session: Some(fake_factory("finished", true)),
        runtime_handles: Some(create_multi_agent_runtime_handles()),
        ..Default::default()
    };
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result = multi_agent_extension(pi, &options);
            Box::pin(async move { result })
        }),
        &test.cwd.as_str().into(),
        Arc::new(EventBusController::new()),
        create_extension_runtime(),
        &"<first-party:agents-core>".into(),
    )
    .await
    .unwrap();
    let session = SessionManager::open(&test.session_path, None, Some(&test.cwd.as_str().into())).unwrap();
    let (runner, _) = test_context_with_extensions(
        &test,
        Arc::new(Mutex::new(session)),
        Some(ui.clone()),
        None,
        false,
        vec![extension],
        Some(store.clone()),
    )
    .await;
    let command = runner.get_command("bg").unwrap().handler;
    command("finish work".into(), runner.create_command_context())
        .await
        .unwrap();
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), receiver)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        error,
        pi_js_compat::abort::AbortReason::Value(json!({"rejected":"background completion"}))
    );
    let agents = store.list_agents();
    let job = agents.iter().find(|agent| agent.agent_type == "background").unwrap();
    assert_eq!(job.lifecycle, AgentLifecycle::Completed);
    let notices = ui.notifications.lock().unwrap();
    assert!(notices.contains(&(
        pi_js_compat::js_format!(
            "Background job {} started. Use /jobs to inspect it or wait_agent to wait for any completion.",
            job.id
        ),
        Some(NotifyType::Info)
    )));
    assert!(notices.contains(&("Background Job is completed: finished".into(), Some(NotifyType::Info))));
}

#[test]
fn stale_lifecycle_mirror_retires_without_listener_errors() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "agents_core_runtime::stale_lifecycle_mirror_child",
            "--test-threads=1",
            "--nocapture",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("1 passed"), "{stdout}");
    assert!(!stderr.contains("listener failed"), "{stderr}");
}

#[tokio::test]
#[ignore = "child process of stale_lifecycle_mirror_retires_without_listener_errors"]
async fn stale_lifecycle_mirror_child() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (runner, ctx) = test_context(&test, None, None, false).await;
    let mut agent = seed_child(&store, &test, "worker", "worker-transcript");
    create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    })
    .handle(&json!({"method":"agents.list"}), &ctx, None, None)
    .await
    .unwrap();
    runner.invalidate(None);
    for lifecycle in [AgentLifecycle::WaitingForInput, AgentLifecycle::Running] {
        agent.lifecycle = lifecycle;
        agent.revision += 1;
        store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    }
}

#[path = "agents_core_runtime/support_1.rs"]
mod support_1;

#[path = "agents_core_runtime/support_2.rs"]
mod support_2;

#[path = "agents_core_runtime/part_1.rs"]
mod part_1;

#[path = "agents_core_runtime/part_2.rs"]
mod part_2;

#[path = "agents_core_runtime/part_3.rs"]
mod part_3;

#[path = "agents_core_runtime/part_4.rs"]
mod part_4;

#[path = "agents_core_runtime/part_5.rs"]
mod part_5;

#[path = "agents_core_runtime/part_6.rs"]
mod part_6;

#[path = "agents_core_runtime/stall_wake.rs"]
mod stall_wake;

#[path = "agents_core_runtime/network_access.rs"]
mod network_access;

#[path = "agents_core_runtime/tool_errors.rs"]
mod tool_errors;

#[path = "agents_core_runtime/foreman_lifecycle.rs"]
mod foreman_lifecycle;

#[path = "agents_core_runtime/profile_model.rs"]
mod profile_model;

#[path = "agents_core_runtime/question_reopen.rs"]
mod question_reopen;

#[path = "agents_core_runtime/relocation_recovery.rs"]
mod relocation_recovery;

#[path = "agents_core_runtime/foreman_spawn.rs"]
mod foreman_spawn;

use support_1::*;
use support_2::*;
