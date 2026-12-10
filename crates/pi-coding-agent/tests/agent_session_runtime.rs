//! Behavioral tests for `core/agent-session-runtime.ts`.

use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::js_json::encode_node_utf8;
use pi_js_compat::node_fs::exists_sync;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::types::{AgentMessage, AgentTool};
use pi_agent_core::agent::{Agent, AgentInitialState, AgentOptions};
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxResponseStep, RegisterFauxProviderOptions,
    faux_assistant_message, faux_provider, faux_text, faux_tool_call,
};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{Context, Message, Model, StopReason, TextOrImageContent, UserContent};
use pi_coding_agent::core::agent_session::{
    AgentSession, AgentSessionConfig, PromptOptions, ToolDefinition, WorkingDirectoryRecoveryHandlers,
};
use pi_coding_agent::core::agent_session_runtime::{
    AgentSessionRuntime, AgentSessionRuntimeDiagnostic, AgentSessionServices, CreateAgentSessionRuntimeFactory,
    CreateAgentSessionRuntimeOptions, CreateAgentSessionRuntimeResult, ForkPosition, NewSessionOptions,
    create_agent_session_runtime,
};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::types::{
    ExtensionEvent, LoadExtensionsResult, SessionBeforeForkResult, SessionBeforeSwitchResult, SessionShutdownEvent,
    SessionShutdownReason,
};
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::resource_loader::StaticResourceLoader;
use pi_coding_agent::core::session_control_db::{
    WritableSessionMetadata, read_session_metadata, read_session_name_state, write_session_metadata,
};
use pi_coding_agent::core::session_manager::{SessionManager, SetMetadataControlDbPathOptions, lock_session_manager};
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use serde_json::json;

macro_rules! handler {
    ($ty:ty, [$($cap:ident),+], |$event:ident, $ctx:ident| $body:expr) => {{
        $(let $cap = Arc::clone(&$cap);)+
        move |$event: $ty, $ctx: pi_coding_agent::core::extensions::ExtensionContext| {
            $(let $cap = Arc::clone(&$cap);)+
            Box::pin(async move { $body })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<_>, pi_coding_agent::core::extensions::HandlerError>,
                >
        }
    }};
}

#[path = "../examples/extensions/dynamic_tools.rs"]
mod dynamic_tools_example;
#[path = "../examples/extensions/hello.rs"]
mod hello_example;

#[path = "support/env_probe.rs"]
mod env_probe;
use crate::shared_executable_script as executable_script;

#[path = "support/runtime_initial_event.rs"]
mod runtime_initial_event;
#[path = "support/runtime_loop_restart.rs"]
mod runtime_loop_restart;
#[path = "support/runtime_reopen_cwd.rs"]
mod runtime_reopen_cwd;
#[path = "support/runtime_restart.rs"]
mod runtime_restart;

#[test]
#[ignore = "child process probe"]
fn runtime_notification_provider_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let harness = runtime.block_on(build_harness(false, false));
    let session = harness.runtime.session();
    let named = JsString::from("Bug Hunt");
    session.set_session_name(Some(&named), None).expect("set name");
    let notification = pi_coding_agent::core::desktop_notification::DesktopNotification {
        title: "Title".into(),
        body: "Body".into(),
        urgency: None,
        expire_time_ms: None,
    };
    let _first = pi_coding_agent::core::desktop_notification::send_desktop_notification(&notification, None)
        .expect("send named notification");
    let renamed = JsString::from("Renamed Hunt");
    session.set_session_name(Some(&renamed), None).expect("rename session");
    let _second = pi_coding_agent::core::desktop_notification::send_desktop_notification(&notification, None)
        .expect("send renamed notification");
    session.clear_session_name().expect("clear session name");
    let _third = pi_coding_agent::core::desktop_notification::send_desktop_notification(&notification, None)
        .expect("send unnamed notification");

    let log_path = std::path::PathBuf::from(std::env::var_os("PI_NOTIFY_LOG").expect("log path"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let log = loop {
        let log = std::fs::read_to_string(&log_path).unwrap_or_default();
        if log.lines().count() == 3 {
            break log;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "three notification calls were not captured: {log}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let mut calls: Vec<String> = log.lines().map(str::to_owned).collect();
    assert_eq!(calls.len(), 3);
    calls.sort();
    let cwd = session.session_manager().get_cwd().clone();
    let cwd_name = std::path::Path::new(&encode_node_utf8(&cwd))
        .file_name()
        .expect("session cwd basename")
        .to_string_lossy()
        .into_owned();
    let short_id = encode_node_utf8(&session.session_id().slice(0, 8));
    let mut expected = vec![
        "Bug Hunt: Title".to_owned(),
        "Renamed Hunt: Title".to_owned(),
        format!("{cwd_name} ({short_id}): Title"),
    ];
    expected.sort();
    assert_eq!(calls, expected);
}

use crate::shared_scripted_registry as scripted_registry;

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

#[test]
fn absolute_relocation_repairs_deleted_process_directory_before_invalidation() {
    env_probe::run_probe("absolute_relocation_deleted_cwd_probe", &[]);
}

#[tokio::test]
#[ignore = "process cwd probe invoked by absolute_relocation_repairs_deleted_process_directory_before_invalidation"]
async fn absolute_relocation_deleted_cwd_probe() {
    if !env_probe::in_probe() {
        return;
    }
    let harness = build_harness(false, false).await;
    let original = std::env::current_dir().unwrap();
    let deleted = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    std::env::set_current_dir(deleted.path()).unwrap();
    deleted.close().unwrap();
    assert!(std::env::current_dir().is_err());
    let target_path = target.path().to_path_buf();
    let expected = target_path.clone();
    let invalidated = Arc::new(AtomicBool::new(false));
    let observed = invalidated.clone();
    harness.runtime.set_before_session_invalidate(Some(Arc::new(move || {
        assert_eq!(std::env::current_dir().unwrap(), expected);
        observed.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    })));
    harness
        .runtime
        .relocate(&JsString::from(target_path.to_str().unwrap()), None)
        .await
        .unwrap();
    assert_eq!(std::env::current_dir().unwrap(), target_path);
    assert!(invalidated.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        harness.runtime.session().cwd(),
        &JsString::from(target.path().to_str().unwrap())
    );
    let entries = harness.runtime.session().session_manager().get_entries();
    assert!(entries.iter().any(|entry| matches!(entry, pi_coding_agent::core::session_manager::SessionEntry::Known(pi_coding_agent::core::session_manager::KnownSessionEntry::CustomMessage(message)) if message.custom_type == "cwd_changed")));
    std::env::set_current_dir(original).unwrap();
}

#[path = "agent_session_runtime/support_1.rs"]
mod support_1;

#[path = "agent_session_runtime/part_1.rs"]
mod part_1;

#[path = "agent_session_runtime/part_2.rs"]
mod part_2;

#[path = "agent_session_runtime/part_3.rs"]
mod part_3;

use support_1::*;
