use std::collections::HashSet;
use std::sync::Arc;

use pi_ai::providers::faux::faux_provider;
use pi_js_compat::js_json::JsString;

use crate::core::extensions::ToolDefinition;
use crate::core::resource_loader::InlineExtension;
use crate::core::sdk::{CreateAgentSessionOptions, create_agent_session};

#[test]
fn reload_active_tool_names_add_only_new_defaults_allowed_by_initial_configuration() {
    let previous_tool_names = vec!["read".to_owned(), "custom".to_owned()];
    let previous_tool_name_set = previous_tool_names.iter().cloned().collect::<HashSet<_>>();
    let active_tool_names = vec!["custom".to_owned(), "bash".to_owned(), "custom".to_owned()];
    let default_names = crate::core::tools::DEFAULT_ACTIVE_TOOL_NAMES
        .iter()
        .map(|name| name.as_str().to_owned())
        .collect::<Vec<_>>();

    let mut expected = vec!["custom".to_owned(), "bash".to_owned()];
    expected.extend(
        default_names
            .iter()
            .filter(|name| !previous_tool_name_set.contains(name.as_str()) && name.as_str() != "bash")
            .cloned(),
    );
    let restored = crate::core::tools::get_reload_active_tool_names(&previous_tool_names, &active_tool_names, None);
    assert_eq!(restored, expected);
    assert_eq!(&restored[..4], ["custom", "bash", "edit", "write"]);
    assert!(!restored.iter().any(|name| name == "read"));

    let configured_tool_names = vec!["write".to_owned()];
    assert_eq!(
        crate::core::tools::get_reload_active_tool_names(
            &previous_tool_names,
            &active_tool_names,
            Some(&configured_tool_names),
        ),
        ["custom", "bash", "write"]
    );

    let no_configured_tools = Vec::new();
    assert_eq!(
        crate::core::tools::get_reload_active_tool_names(
            &previous_tool_names,
            &active_tool_names,
            Some(&no_configured_tools),
        ),
        ["custom", "bash"]
    );
}

#[tokio::test]
async fn late_registration_reactivates_allowlisted_tools_in_registry_order() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = JsString::from(directory.path().to_str().unwrap());
    let model = faux_provider(Default::default()).get_model(None).unwrap();
    // The CLI allowlist order differs from the registry's built-in order.
    let allowlist = ["echo_test", "ls", "find", "grep", "write", "edit", "bash", "read"];
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd),
        model: Some(model),
        no_supervisor: Some(true),
        tools: Some(allowlist.map(str::to_owned).into()),
        extension_factories: vec![InlineExtension::Named {
            name: "tool-order-fixture".into(),
            factory: Arc::new(|api| {
                let api = api.clone();
                Box::pin(async move {
                    let live = api.clone();
                    api.register_command(
                        "install-echo",
                        None,
                        None,
                        Arc::new(move |_, _| {
                            let live = live.clone();
                            Box::pin(async move {
                                live.set_active_tools(Vec::new())?;
                                live.register_tool(echo_test_definition())
                            })
                        }),
                    )?;
                    Ok(())
                })
            }),
            hidden: None,
        }],
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    let runner = session.extension_runner();
    let command = runner.get_prompt_command("install-echo").unwrap();
    let expected = [
        "read",
        "bash",
        "edit",
        "write",
        "grep",
        "find",
        "ls",
        "echo_test",
        "end_turn",
    ];
    for _ in 0..3 {
        (command.handler)(JsString::default(), runner.create_command_context())
            .await
            .unwrap();
        assert_eq!(runner.get_active_tools().unwrap(), expected);
    }
    session.dispose();
}

#[tokio::test]
async fn reload_keeps_the_active_tool_selection() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = JsString::from(directory.path().to_str().unwrap());
    let model = faux_provider(Default::default()).get_model(None).unwrap();
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd),
        model: Some(model),
        no_supervisor: Some(true),
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    // Drop bash and move write first; both choices must survive reload.
    let mut selected = session.get_active_tool_names();
    selected.retain(|name| name != "bash" && name != "write");
    selected.insert(0, "write".to_owned());
    session.set_active_tools_by_name(&selected).unwrap();
    let before = session.get_active_tool_names();
    assert!(!before.iter().any(|name| name == "bash"));

    session.reload(None).await.unwrap();

    assert_eq!(session.get_active_tool_names(), before);
    session.dispose();
}

#[tokio::test]
async fn registered_tool_prompt_metadata_is_normalized_and_omits_blank_entries() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = JsString::from(directory.path().to_str().unwrap());
    let model = faux_provider(Default::default()).get_model(None).unwrap();
    let mut echo = echo_test_definition();
    echo.prompt_snippet = Some("  Print\n  a test message.  ".into());
    echo.prompt_guidelines = Some(vec![
        "  First echo instruction.  ".into(),
        "\t".into(),
        "First echo instruction.".into(),
        "Second echo instruction.".into(),
    ]);
    let mut blank = echo_test_definition();
    blank.name = "blank_test".to_owned();
    blank.prompt_snippet = Some(" \t\n ".into());
    blank.prompt_guidelines = Some(vec!["  ".into()]);
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd),
        model: Some(model),
        no_supervisor: Some(true),
        tools: Some(vec!["echo_test".to_owned(), "blank_test".to_owned()]),
        custom_tool_definitions: vec![echo, blank],
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    assert_eq!(session.get_active_tool_names(), ["echo_test", "blank_test", "end_turn"]);
    let prompt = String::from_utf16_lossy(session.system_prompt().units());
    assert!(prompt.contains("- echo_test: Print a test message.\n"));
    assert!(!prompt.contains("- blank_test:"));
    assert!(prompt.contains("- First echo instruction.\n- Second echo instruction.\n"));
    assert_eq!(prompt.matches("First echo instruction.").count(), 1);
    session.dispose();
}

fn echo_test_definition() -> ToolDefinition {
    ToolDefinition {
        name: "echo_test".to_owned(),
        label: "Echo test".into(),
        description: "Return a test message".into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: serde_json::json!({"type": "object", "properties": {}}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(|_, _, _, _, _| Box::pin(async { Ok(pi_agent_core::AgentToolResult::text("echo test")) })),
        render_call: None,
        render_result: None,
    }
}
