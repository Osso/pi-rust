use super::*;
use crate::core::extensions::ToolDefinition;
use crate::core::remote_host::server_host_id;
use crate::core::resource_loader::StaticResourceLoader;
use crate::core::sdk::{CreateAgentSessionOptions, create_agent_session};
use pi_agent_core::AgentToolResult;
use pi_ai::providers::faux::{faux_assistant_message, faux_provider, faux_tool_call};

fn recording_tool(name: &str, executed: Arc<Mutex<Vec<String>>>) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        label: name.into(),
        description: "Record the tool call ID".into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: Some(false),
        approval_kind: None,
        parameters: serde_json::json!({"type": "object", "properties": {"host": {"type": ["string", "null"]}}}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(move |id, _, _, _, _| {
            lock(&executed).push(id);
            Box::pin(async { Ok(AgentToolResult::text("executed")) })
        }),
        render_call: None,
        render_result: None,
    }
}

fn call(name: &str, id: &str, host: Option<JsValue>) -> AssistantContent {
    let mut args = JsObject::new();
    if let Some(host) = host {
        args.insert("host".into(), host);
    }
    faux_tool_call(name, args, Some(id.to_owned()))
}

fn tool_batch(calls: Vec<AssistantContent>) -> AssistantMessage {
    let mut message = faux_assistant_message(calls, Default::default());
    message.stop_reason = StopReason::ToolUse;
    message
}

#[tokio::test]
async fn restored_remote_tool_calls_are_not_repeated() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = JsString::from(directory.path().to_str().unwrap());
    let local = server_host_id();
    let remote = JsValue::String(local.clone() + "-remote-fixture");
    let mut manager = SessionManager::in_memory(Some(&cwd), None).unwrap();
    manager
        .append_message(AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text("Run the saved batch".into()),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        }))
        .unwrap();
    manager
        .append_message(
            tool_batch(vec![
                call("pyrun_eval", "restored-pyrun", Some(remote.clone())),
                call("bash", "restored-bash", Some(remote.clone())),
                call("pyrun_eval", "local", None),
                call("pyrun_eval", "null-host", Some(JsValue::Null)),
                call("bash", "same-host", Some(JsValue::String(local))),
            ])
            .into(),
        )
        .unwrap();

    let fixture = faux_provider(Default::default());
    fixture.set_responses(vec![
        tool_batch(vec![
            call("pyrun_eval", "fresh-pyrun", Some(remote.clone())),
            call("bash", "fresh-bash", Some(remote)),
        ])
        .into(),
        faux_assistant_message("Done", Default::default()).into(),
    ]);
    let executed = Arc::new(Mutex::new(Vec::new()));
    let session = create_agent_session(CreateAgentSessionOptions {
        no_supervisor: Some(true),
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd),
        model: Some(fixture.get_model(None).unwrap()),
        tools: Some(vec!["pyrun_eval".to_owned(), "bash".to_owned()]),
        custom_tool_definitions: ["pyrun_eval", "bash"]
            .map(|name| recording_tool(name, Arc::clone(&executed)))
            .into(),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(manager),
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    session.agent().set_stream_fn(Arc::new(move |model, context, options| {
        let result = fixture.provider.stream_simple(model, context, options);
        Box::pin(async move { result.map_err(|error| AgentError::new(error.message())) })
    }));

    session.agent().continue_run(ContinueOptions::default()).await.unwrap();

    let mut executed = lock(&executed).clone();
    executed.sort();
    assert_eq!(
        executed,
        ["fresh-bash", "fresh-pyrun", "local", "null-host", "same-host"]
    );
    let messages = session.agent().messages();
    let errors: Vec<_> = messages
        .iter()
        .filter_map(AgentMessage::as_tool_result)
        .filter(|result| result.is_error)
        .collect();
    assert_eq!(
        errors
            .iter()
            .map(|result| result.tool_call_id.as_str())
            .collect::<Vec<_>>(),
        ["restored-pyrun", "restored-bash"]
    );
    for error in errors {
        assert_eq!(
            error.content,
            [TextOrImageContent::Text(TextContent::new(
                "Remote execution outcome is unknown. The call was not repeated. Check the remote result before retrying."
            ))]
        );
    }
    session.dispose();
}
