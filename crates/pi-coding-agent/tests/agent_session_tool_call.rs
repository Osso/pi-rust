use super::*;

use pi_agent_core::ToolError;
use pi_agent_core::agent::types::{AgentTool, AgentToolResult, AgentToolUpdateCallback};
use pi_agent_core::harness::types::AgentToolExecutionContext;
use pi_ai::request::BoxFuture;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::extensions::types::{
    ExtensionApi, ExtensionContext, HandlerError, LoadExtensionsResult, ToolCallEvent, ToolCallEventResult,
    ToolResultEvent, ToolResultEventResult,
};
use serde_json::Value;

struct ProgrammaticTool {
    prepared_inputs: Arc<std::sync::Mutex<Vec<JsString>>>,
    executed_inputs: Arc<std::sync::Mutex<Vec<JsString>>>,
}

impl AgentTool for ProgrammaticTool {
    fn name(&self) -> &str {
        "programmatic"
    }

    fn description(&self) -> JsString {
        "Programmatic tool test".into()
    }

    fn parameters(&self) -> &Value {
        static PARAMETERS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| {
            json!({
                "type": "object",
                "properties": {"text": {"type": "string"}},
                "required": ["text"]
            })
        })
    }

    fn label(&self) -> JsString {
        "Programmatic".into()
    }

    fn prepare_arguments(&self, args: JsValue) -> Result<JsValue, ToolError> {
        let mut args = args
            .as_object()
            .cloned()
            .ok_or_else(|| ToolError::new("arguments must be an object"))?;
        let input = args
            .get("text")
            .and_then(JsValue::as_string)
            .cloned()
            .unwrap_or_default();
        self.prepared_inputs.lock().unwrap().push(input.clone());
        args.insert("text".into(), JsValue::String(JsString::from("prepared:") + &input));
        Ok(JsValue::Object(args))
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: AgentToolUpdateCallback,
        _execution: Option<AgentToolExecutionContext>,
    ) -> BoxFuture<'static, Result<AgentToolResult, ToolError>> {
        let input = params
            .get("text")
            .and_then(JsValue::as_string)
            .cloned()
            .unwrap_or_default();
        self.executed_inputs.lock().unwrap().push(input.clone());
        Box::pin(async move {
            if input == "prepared:fail" {
                return Err(ToolError::new("boom"));
            }
            Ok(AgentToolResult::text("tool result"))
        })
    }
}

fn result_text(result: &AgentToolResult) -> JsString {
    match result.content.first().expect("tool result content") {
        TextOrImageContent::Text(content) => content.text.clone(),
        TextOrImageContent::Image(_) => panic!("expected text tool result"),
    }
}

#[tokio::test]
async fn programmatic_tool_call_preserves_prepare_hooks_and_error_results() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_str().unwrap().to_owned();
    let prepared_inputs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let executed_inputs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate_inputs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let result_events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let api_handle = Arc::new(std::sync::Mutex::new(None));
    let runtime = extension_support::runtime();
    let gate_observations = Arc::clone(&gate_inputs);
    let result_observations = Arc::clone(&result_events);
    let setup_api_handle = Arc::clone(&api_handle);
    let extension = extension_support::extension(
        &runtime,
        &cwd,
        &temp.path().join("tool-call.ts").display().to_string(),
        move |api| {
            *setup_api_handle.lock().unwrap() = Some(api.clone());
            api.register_tool_gate(Arc::new(
                move |event: ToolCallEvent,
                      _context: ExtensionContext|
                      -> BoxFuture<'static, Result<Option<ToolCallEventResult>, HandlerError>> {
                    let input = event
                        .input
                        .get("text")
                        .and_then(JsValue::as_string)
                        .cloned()
                        .unwrap_or_default();
                    gate_observations.lock().unwrap().push(input.clone());
                    if input == "blocked" || input == "prepared:blocked" {
                        return Box::pin(async {
                            Ok(Some(ToolCallEventResult {
                                block: Some(true),
                                reason: Some("blocked by hook".into()),
                                ..Default::default()
                            }))
                        });
                    }
                    if input != "input" && input != "prepared:input" {
                        return Box::pin(async { Ok(None) });
                    }
                    let mut updated_input = event.input;
                    updated_input.insert("text".into(), JsValue::String("rewritten".into()));
                    Box::pin(async move {
                        Ok(Some(ToolCallEventResult {
                            input: Some(updated_input),
                            ..Default::default()
                        }))
                    })
                },
            ))
            .unwrap();
            api.on_tool_result(Arc::new(
                move |event: ToolResultEvent,
                      _context: ExtensionContext|
                      -> BoxFuture<'static, Result<Option<ToolResultEventResult>, HandlerError>> {
                    let input = event
                        .input
                        .get("text")
                        .and_then(JsValue::as_string)
                        .cloned()
                        .unwrap_or_default();
                    let original_result = event
                        .content
                        .iter()
                        .find_map(|content| match content {
                            TextOrImageContent::Text(content) => Some(content.text.clone()),
                            TextOrImageContent::Image(_) => None,
                        })
                        .unwrap_or_default();
                    result_observations.lock().unwrap().push((
                        event.tool_call_id.clone(),
                        input,
                        event.is_error,
                        original_result,
                    ));
                    let outcome = if event.is_error { "error" } else { "success" };
                    let content = JsString::from(if event.is_error { "after error" } else { "after success" });
                    Box::pin(async move {
                        Ok(Some(ToolResultEventResult {
                            content: Some(vec![TextOrImageContent::Text(pi_ai::types::TextContent::new(content))]),
                            details: Some(JsValue::from(json!({"hook": outcome}))),
                            is_error: Some(event.is_error),
                            ..Default::default()
                        }))
                    })
                },
            ))
            .unwrap();
        },
    )
    .await;
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("auto-approve")));
    let fixture = fixture_with_multi_agent(
        settings,
        vec![Arc::new(ProgrammaticTool {
            prepared_inputs: Arc::clone(&prepared_inputs),
            executed_inputs: Arc::clone(&executed_inputs),
        })],
        Some(vec!["programmatic".to_owned()]),
        None,
        FixtureOverrides {
            cwd: Some(cwd.into()),
            extensions: Some(LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
    )
    .await;
    fixture
        .session
        .bind_extensions(ExtensionBindings::default())
        .await
        .expect("bind extensions");
    let api: ExtensionApi = api_handle.lock().unwrap().as_ref().cloned().expect("extension API");

    let success = api
        .call_tool(
            "programmatic".to_owned(),
            JsValue::from(json!({"text": "input"})),
            None,
            Some("success-call".to_owned()),
        )
        .await;
    let failure = api
        .call_tool(
            "programmatic".to_owned(),
            JsValue::from(json!({"text": "fail"})),
            None,
            Some("failure-call".to_owned()),
        )
        .await;
    let blocked = api
        .call_tool(
            "programmatic".to_owned(),
            JsValue::from(json!({"text": "blocked"})),
            None,
            Some("blocked-call".to_owned()),
        )
        .await;

    let success = success.expect("successful call result");
    let failure = failure.expect("execution failure must return an error result");
    let blocked = blocked.expect("blocked call result");
    let observed_prepared = prepared_inputs.lock().unwrap().clone();
    let observed_gates = gate_inputs.lock().unwrap().clone();
    let observed_executed = executed_inputs.lock().unwrap().clone();
    let observed_results = result_events.lock().unwrap().clone();
    assert_eq!(
        observed_prepared.as_slice(),
        [
            JsString::from("input"),
            JsString::from("fail"),
            JsString::from("blocked")
        ],
        "gate inputs {observed_gates:?}; executed inputs {observed_executed:?}; result events {observed_results:?}; success {success:?}; failure {failure:?}; blocked {blocked:?}"
    );
    assert_eq!(
        observed_gates.as_slice(),
        [
            JsString::from("prepared:input"),
            JsString::from("prepared:fail"),
            JsString::from("prepared:blocked")
        ]
    );
    assert_eq!(
        observed_executed.as_slice(),
        [JsString::from("rewritten"), JsString::from("prepared:fail")]
    );
    assert_eq!(result_text(&success), "after success");
    assert_eq!(success.details, Some(JsValue::from(json!({"hook": "success"}))));
    assert_eq!(success.is_error, Some(false));
    assert_eq!(result_text(&failure), "after error");
    assert_eq!(failure.details, Some(JsValue::from(json!({"hook": "error"}))));
    assert_eq!(failure.is_error, Some(true));
    assert_eq!(result_text(&blocked), "blocked by hook");
    assert_eq!(blocked.details, None);
    assert_eq!(blocked.is_error, Some(true));
    assert_eq!(
        result_events.lock().unwrap().as_slice(),
        [
            (
                "success-call".to_owned(),
                JsString::from("rewritten"),
                false,
                JsString::from("tool result")
            ),
            (
                "failure-call".to_owned(),
                JsString::from("prepared:fail"),
                true,
                JsString::from("boom")
            )
        ]
    );
    fixture.session.dispose();
}
