//! Behavioral tests for `core/agent-session.ts`.

#[cfg(target_os = "linux")]
#[test]
fn streamed_update_serializes_without_an_intermediate_message_tree() {
    use pi_agent_core::agent::types::AgentEvent;
    use pi_ai::types::AssistantMessageEvent;
    use pi_coding_agent::core::agent_session::AgentMessageEvent;

    if peak_memory::run_isolated() {
        return;
    }
    let text = "x".repeat(4 * 1024 * 1024);
    let partial = faux_assistant_message(text.as_str(), Default::default());
    let event = AgentSessionEvent::Message(AgentMessageEvent {
        event: AgentEvent::MessageUpdate {
            message: AgentMessage::Assistant(Box::new(partial.clone())),
            assistant_message_event: Box::new(AssistantMessageEvent::TextDelta {
                content_index: 0,
                delta: JsString::from_utf16(vec![0xd800]),
                partial,
            }),
        },
        runtime_message_marker: None,
    });
    let measure = peak_memory::measure_growth_kib();
    let line = serde_json::to_string(&event).unwrap();
    let growth = measure();
    eprintln!("streamed update peak growth: {growth} KiB");
    assert_eq!(line.matches(&text).count(), 2);
    assert!(line.contains("\"partial\":"));
    assert!(line.contains(r"\ud800"));
    assert!(growth < 24 * 1024, "streamed update copied payloads: {growth} KiB");
}

#[path = "agent_session_bash_parity.rs"]
mod bash_parity;
#[path = "agent_session_before_agent_start.rs"]
mod before_agent_start;
#[path = "support/cached_prefix.rs"]
mod cached_prefix;
#[path = "support/env_probe.rs"]
mod env_probe;
#[path = "agent_session_extension_events.rs"]
mod extension_events;
#[path = "agent_session_extension_sends.rs"]
mod extension_sends;
#[path = "agent_session_headless_lifecycle.rs"]
mod headless_lifecycle;
#[path = "agent_session_html_renderers.rs"]
mod html_renderers;
#[path = "agent_session_interrupt.rs"]
mod interrupt;
#[cfg(target_os = "linux")]
#[path = "support/peak_memory.rs"]
mod peak_memory;
use crate::shared_image_fixtures as image_fixtures;
#[path = "support/extensions.rs"]
mod extension_support;
#[path = "support/idle_compaction_restart.rs"]
mod idle_compaction_restart;
#[path = "agent_session_management_lifecycle.rs"]
mod management_lifecycle;
#[path = "agent_session_manual_compaction_queue.rs"]
mod manual_compaction_queue;
#[path = "agent_session_manual_tool_compaction.rs"]
mod manual_tool_compaction;
#[path = "agent_session_prompt_images.rs"]
mod prompt_images;
#[path = "agent_session/prompt_rules_compaction.rs"]
mod prompt_rules_compaction;
#[path = "agent_session_reload_models_json.rs"]
mod reload_models_json;
#[path = "agent_session_thinking_cycle.rs"]
mod thinking_cycle;
#[path = "agent_session_tool_call.rs"]
mod tool_call;
#[path = "agent_session_tool_relocation.rs"]
mod tool_relocation;

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::js_json::encode_node_utf8;
use pi_js_compat::node_fs::exists_sync;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pi_agent_core::agent::AgentOptions;
use pi_agent_core::agent::types::AgentMessage;
use pi_agent_core::agent::{Agent, AgentInitialState};
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxProviderHandle, RegisterFauxProviderOptions,
    faux_assistant_message, faux_provider,
};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{Context, Model};
use pi_coding_agent::core::agent_session::{
    AgentSession, AgentSessionConfig, AgentSessionEvent, CycleDirection, ExtensionBindings, MultiAgentRuntimeRole,
    NavigateTreeOptions, PromptOptions, StreamingBehavior, SupervisorDecisionRequester, ToolDefinition,
};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::types::{ExtensionMode, ExtensionUiContext, ExtensionUiDialogOptions};
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::session_control_db::write_session_name;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::core::tool_detach_registry::ToolDetachHandle;
use serde_json::json;

use crate::shared_scripted_registry as scripted_registry;

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/image_fixtures.rs"]
pub mod shared_image_fixtures;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

#[tokio::test]
#[ignore = "controlled PATH probe"]
async fn never_ask_deny_read_only_builtins_probe() {
    if !env_probe::in_probe() {
        return;
    }
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("never")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!("never-ask-deny")));
    let fixture = fixture_with(
        settings,
        Vec::new(),
        Some(
            ["find", "ls", "outline", "symbol", "references", "write"]
                .map(str::to_owned)
                .to_vec(),
        ),
        None,
    )
    .await;
    let cwd = fixture._temp_dir.path();
    std::fs::write(
        cwd.join("sample.rs"),
        "pub fn sample_function() {}\npub fn caller() { sample_function(); }\n",
    )
    .expect("fixture file");
    let calls = [
        ("find", pi_js_compat::js_json!({"pattern": "sample.rs"}), "sample.rs"),
        ("ls", pi_js_compat::js_json!({}), "sample.rs"),
        (
            "outline",
            pi_js_compat::js_json!({"path": "sample.rs"}),
            "outline: sample_function",
        ),
        (
            "symbol",
            pi_js_compat::js_json!({"name": "sample_function"}),
            "symbol: sample_function",
        ),
        (
            "references",
            pi_js_compat::js_json!({"name": "sample_function"}),
            "references: caller",
        ),
        (
            "write",
            pi_js_compat::js_json!({"path": "blocked.txt", "content": "must not write"}),
            "Blocked by approval policy: never",
        ),
    ];
    let tool_calls = calls
        .iter()
        .map(|(name, args, _)| {
            pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                format!("call-{name}"),
                *name,
                args.as_object().cloned().expect("arguments"),
            ))
        })
        .collect::<Vec<_>>();
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            tool_calls,
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
    fixture
        .session
        .prompt("inspect files", PromptOptions::default())
        .await
        .expect("prompt");

    let results: Vec<_> = fixture
        .session
        .messages()
        .into_iter()
        .filter_map(|message| message.as_tool_result().cloned())
        .collect();
    assert_eq!(results.len(), calls.len());
    for (name, _, expected) in calls {
        let result = results.iter().find(|result| result.tool_name == name).expect(name);
        let text = JsString::join(
            result.content.iter().filter_map(|content| match content {
                pi_ai::types::TextOrImageContent::Text(text) => Some(&text.text),
                _ => None,
            }),
            "",
        )
        .to_utf8()
        .expect("UTF-8 tool result");
        assert_eq!(result.is_error, name == "write", "{name}: {text}");
        assert!(text.contains(expected), "{name}: {text}");
    }
    assert!(!cwd.join("blocked.txt").exists());
    fixture.session.dispose();
}

#[test]
#[ignore = "child process probe"]
fn permission_prompt_notification_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let approval = Arc::new(ApprovalPromptTool {
            name: "mcp__approval__prompt".to_owned(),
            calls: Arc::new(std::sync::Mutex::new(Vec::new())),
            response: json!({"behavior":"allow","updatedInput":{"text":"approved"}}),
        });
        let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
        settings.insert(
            JsString::from("permissionPromptTool"),
            JsValue::from(json!("mcp__approval__prompt")),
        );
        let fixture = permission_fixture(
            settings,
            vec![
                Arc::new(PermissionEchoTool {
                    executed: Arc::new(std::sync::Mutex::new(Vec::new())),
                }),
                approval,
            ],
        )
        .await;
        fixture
            .session
            .prompt("hi", PromptOptions::default())
            .await
            .expect("prompt");
    });
}

#[path = "agent_session/support_1.rs"]
mod support_1;

#[path = "agent_session/support_2.rs"]
mod support_2;

#[path = "agent_session/support_3.rs"]
mod support_3;

#[path = "agent_session/part_1.rs"]
mod part_1;

#[path = "agent_session/part_2.rs"]
mod part_2;

#[path = "agent_session/part_3.rs"]
mod part_3;

#[path = "agent_session/part_4.rs"]
mod part_4;

#[path = "agent_session/part_5.rs"]
mod part_5;

#[path = "agent_session/part_6.rs"]
mod part_6;

#[path = "agent_session/part_7.rs"]
mod part_7;

#[path = "agent_session/part_8.rs"]
mod part_8;

#[path = "agent_session/part_9.rs"]
mod part_9;

#[path = "agent_session/part_10.rs"]
mod part_10;

#[path = "agent_session/part_11.rs"]
mod part_11;

#[path = "agent_session/question_compaction.rs"]
mod question_compaction;

use support_1::*;
use support_2::*;
use support_3::*;
