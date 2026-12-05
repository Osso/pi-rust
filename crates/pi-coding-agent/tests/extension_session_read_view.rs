use crate::shared_extensions as support;

use pi_coding_agent::core::extensions::ExtensionRunner;
use pi_coding_agent::core::session_manager::{KnownSessionEntry, SessionEntry, lock_session_manager};
use pi_js_compat::js_json;

#[tokio::test]
async fn command_sandbox_save_persists_both_scopes_without_flush() {
    use pi_coding_agent::core::{
        permissions::presets::{SandboxProfileName, SandboxProfileScope},
        settings_manager::{SettingsManager, SettingsManagerCreateOptions},
    };
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap();
    let agent_dir = directory.path().join("agent");
    let targets = [
        (SandboxProfileScope::Global, agent_dir.join("settings.json")),
        (SandboxProfileScope::Project, directory.path().join(".pi/settings.json")),
    ];
    for (_, path) in &targets {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, r#"{"sandboxProfile":"full-access"}"#).unwrap();
    }
    let settings = SettingsManager::create(
        &cwd.into(),
        Some(&agent_dir.to_str().unwrap().into()),
        SettingsManagerCreateOptions {
            project_trusted: Some(true),
        },
    )
    .unwrap();
    pi_coding_agent::modes::interactive::theme::init_theme(Some(&"dark".into()), false).unwrap();
    let runner = ExtensionRunner::new(
        Vec::new(),
        support::runtime(),
        cwd,
        support::session_manager(cwd),
        support::model_registry().await,
        Some(Arc::new(Mutex::new(settings))),
    );
    let expected = "{\n  \"sandboxProfile\": \"read-only\"\n}";
    for (scope, path) in targets {
        runner
            .set_sandbox_profile(Some(SandboxProfileName::ReadOnly), scope)
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !std::fs::read_to_string(&path).is_ok_and(|text| text == expected) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "{scope:?} settings were not saved: {:?}",
                std::fs::read_to_string(&path)
            )
        });
    }
}

#[tokio::test]
async fn core_and_sdk_barrels_forward_frozen_public_contracts() {
    use pi_coding_agent::AgentSettledEvent;
    use pi_coding_agent::core::sdk::{
        ExtensionApi, ExtensionCommandContext, ExtensionContext, ExtensionFactory, PromptTemplate, Skill,
        SlashCommandInfo, SlashCommandSource, ToolDefinition, create_agent_session_runtime, create_bash_tool,
        create_coding_tools, create_edit_tool, create_find_tool, create_grep_tool, create_ls_tool, create_outline_tool,
        create_read_only_tools, create_read_tool, create_references_tool, create_symbol_tool, create_write_tool,
        with_file_mutation_queue,
    };
    use pi_coding_agent::core::{
        AgentToolResult, AgentToolUpdateCallback, BashExecutorOptions, BashResult, ExecOptions, ExecResult,
        ExtensionHandler, ModelRequestEndEvent, ModelRequestStartEvent, execute_bash_with_operations,
    };
    let _: Option<AgentSettledEvent> = None;
    let _: Option<AgentToolUpdateCallback> = None;
    let _: Option<BashExecutorOptions> = None;
    let _: Option<BashResult> = None;
    let _: Option<ExecOptions> = None;
    let _: Option<ExecResult> = None;
    let _: Option<ModelRequestEndEvent> = None;
    let _: Option<ModelRequestStartEvent> = None;
    let settled_event = AgentSettledEvent::default();
    let _: pi_coding_agent::core::extensions::AgentSettledEvent = settled_event;
    let _: Option<ExtensionApi> = None;
    let _: Option<ExtensionCommandContext> = None;
    let _: Option<ExtensionContext> = None;
    let _: Option<ExtensionFactory> = None;
    let _: Option<PromptTemplate> = None;
    let _: Option<Skill> = None;
    let _: Option<SlashCommandInfo> = None;
    let _: Option<SlashCommandSource> = None;
    let _: Option<ToolDefinition> = None;
    let _ = (
        execute_bash_with_operations,
        create_agent_session_runtime,
        create_coding_tools,
        create_read_only_tools,
    );
    let cwd = pi_js_compat::js_json::JsString::from("/tmp");
    let tools = [
        create_bash_tool(&cwd, Default::default()),
        create_edit_tool(&cwd, Default::default()),
        create_find_tool(&cwd, Default::default()),
        create_grep_tool(&cwd, Default::default()),
        create_ls_tool(&cwd, Default::default()),
        create_outline_tool(&cwd, Default::default()),
        create_read_tool(&cwd, Default::default()),
        create_references_tool(&cwd, Default::default()),
        create_symbol_tool(&cwd, Default::default()),
        create_write_tool(&cwd, Default::default()),
    ];
    assert_eq!(
        tools.iter().map(|tool| tool.name()).collect::<Vec<_>>(),
        [
            "bash",
            "edit",
            "find",
            "grep",
            "ls",
            "outline",
            "read",
            "references",
            "symbol",
            "write"
        ]
    );
    assert_eq!(with_file_mutation_queue(&cwd, || async { 123 }).await.unwrap(), 123);
    let _: Option<
        std::sync::Arc<dyn ExtensionHandler<pi_coding_agent::core::extensions::types::SessionStartEvent, ()>>,
    > = None;
    let result = AgentToolResult {
        content: vec![],
        details: Some(pi_js_compat::js_json::JsValue::Null),
        is_error: None,
        terminate: None,
    };
    assert_eq!(
        pi_js_compat::js_json::to_value(&result).unwrap(),
        js_json!({"content":[],"details":null})
    );
}

#[test]
fn extension_barrel_forwards_tool_and_source_contracts() {
    use pi_coding_agent::core::extensions::{
        AgentToolResult, BuildSystemPromptOptions, ExecOptions, ExecResult, KeybindingsManager, SlashCommandInfo,
        SlashCommandSource, SourceInfo, ToolExecutionMode,
    };
    let result = AgentToolResult {
        content: Vec::new(),
        details: Some(pi_js_compat::js_json::JsValue::Null),
        is_error: None,
        terminate: None,
    };
    assert_eq!(
        pi_js_compat::js_json::to_value(&result).unwrap(),
        js_json!({"content":[],"details":null})
    );
    let _: Option<ToolExecutionMode> = None;
    let _: Option<SourceInfo> = None;
    let _: Option<SlashCommandInfo> = None;
    let _: Option<SlashCommandSource> = None;
    let _: Option<ExecOptions> = None;
    let _: Option<ExecResult> = None;
    let _: Option<BuildSystemPromptOptions> = None;
    let _: Option<KeybindingsManager> = None;
}

#[tokio::test]
async fn stale_command_wait_for_idle_reports_the_frozen_error_instead_of_succeeding() {
    let session = support::session_manager("/private/context");
    let runner = ExtensionRunner::new(
        Vec::new(),
        support::runtime(),
        "/private/context",
        session,
        support::model_registry().await,
        None,
    );
    let command = runner.create_command_context();
    command.wait_for_idle().expect("active wait").await;
    runner.invalidate(Some("extension runtime replaced"));
    let error = command.wait_for_idle().err().expect("stale wait must reject");
    assert_eq!(error.message, "extension runtime replaced");
}

#[tokio::test]
async fn readonly_context_snapshot_is_isolated_and_retained_view_tracks_live_writes() {
    let session = support::session_manager("/private/context");
    let runner = ExtensionRunner::new(
        Vec::new(),
        support::runtime(),
        "/private/context",
        session.clone(),
        support::model_registry().await,
        None,
    );
    let context = runner.create_context();
    let view = context.session_manager().unwrap();
    let id = lock_session_manager(&session)
        .append_custom_entry(&"probe".into(), Some(js_json!({"nested":{"value":1}})))
        .unwrap();
    let mut snapshot = view.get_entry(&id).unwrap();
    let SessionEntry::Known(KnownSessionEntry::Custom(entry)) = &mut snapshot else {
        panic!("custom entry");
    };
    entry.data = Some(js_json!({"nested":{"value":99}}));
    assert_ne!(view.get_entry(&id), Some(snapshot));
    assert_eq!(view.get_leaf_id(), Some(id));
    view.set_session_goal_json(&"{\"goal\":1}".into()).unwrap();
    assert_eq!(
        lock_session_manager(&session).get_session_goal_json().unwrap(),
        Some("{\"goal\":1}".into())
    );
    view.clear_session_goal_json().unwrap();
    assert_eq!(lock_session_manager(&session).get_session_goal_json().unwrap(), None);
    runner.invalidate(Some("extension runtime replaced"));
    assert_eq!(
        context.session_manager().err().unwrap().message,
        "extension runtime replaced"
    );
    assert_eq!(view.get_cwd(), "/private/context");
}
