use super::*;

use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::JsObject;
use std::sync::{Arc, Mutex};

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

#[derive(Clone, Default)]
struct Observations {
    prepared: Arc<Mutex<Vec<JsString>>>,
    gated: Arc<Mutex<Vec<JsString>>>,
    executed: Arc<Mutex<Vec<JsString>>>,
    after: Arc<Mutex<Vec<AfterObservation>>>,
}

#[derive(Debug, PartialEq)]
struct AfterObservation {
    tool_call_id: String,
    input: JsString,
    is_error: bool,
    original_result: JsString,
}

struct ProgrammaticTool {
    name: String,
    observations: Observations,
}

impl AgentTool for ProgrammaticTool {
    fn name(&self) -> &str {
        &self.name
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
        let Some(input) = args.get("text").and_then(JsValue::as_string).cloned() else {
            return Ok(JsValue::Object(args));
        };
        self.observations.prepared.lock().unwrap().push(input.clone());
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
        self.observations.executed.lock().unwrap().push(input.clone());
        Box::pin(async move {
            if input == "fail" || input == "prepared:fail" {
                return Err(ToolError::new("boom"));
            }
            Ok(AgentToolResult::text("tool result"))
        })
    }
}

struct ProgrammaticCallFixture {
    fixture: Fixture,
    api: ExtensionApi,
    observations: Observations,
    abort_controller: AbortController,
}

async fn setup_programmatic_call_fixture(no_supervisor: Option<bool>) -> ProgrammaticCallFixture {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_str().unwrap().to_owned();
    let observations = Observations::default();
    let abort_controller = AbortController::new();
    let runtime = extension_support::runtime();
    let api_handle = Arc::new(Mutex::new(None));
    let setup_api_handle = Arc::clone(&api_handle);
    let gate_observations = Arc::clone(&observations.gated);
    let result_observations = Arc::clone(&observations.after);
    let gate_abort_controller = abort_controller.clone();
    let extension = load_programmatic_call_extension(
        &runtime,
        &cwd,
        &temp.path().join("tool-call.ts").display().to_string(),
        setup_api_handle,
        gate_observations,
        result_observations,
        gate_abort_controller,
    )
    .await;
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("auto-approve")));
    let fixture = fixture_with_multi_agent(
        settings,
        vec![
            Arc::new(ProgrammaticTool {
                name: "programmatic".to_owned(),
                observations: observations.clone(),
            }),
            Arc::new(ProgrammaticTool {
                name: "pyrun_eval".to_owned(),
                observations: observations.clone(),
            }),
        ],
        Some(vec!["programmatic".to_owned(), "pyrun_eval".to_owned()]),
        None,
        FixtureOverrides {
            no_supervisor,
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
    let api = api_handle.lock().unwrap().as_ref().cloned().expect("extension API");
    ProgrammaticCallFixture {
        fixture,
        api,
        observations,
        abort_controller,
    }
}

async fn load_programmatic_call_extension(
    runtime: &pi_coding_agent::core::extensions::ExtensionRuntime,
    cwd: &str,
    path: &str,
    setup_api_handle: Arc<Mutex<Option<ExtensionApi>>>,
    gate_observations: Arc<Mutex<Vec<JsString>>>,
    result_observations: Arc<Mutex<Vec<AfterObservation>>>,
    gate_abort_controller: AbortController,
) -> pi_coding_agent::core::extensions::Extension {
    extension_support::extension(runtime, cwd, path, move |api| {
        *setup_api_handle.lock().unwrap() = Some(api.clone());
        api.register_tool_gate(Arc::new(
            move |event: ToolCallEvent,
                  _context: ExtensionContext|
                  -> BoxFuture<'static, Result<Option<ToolCallEventResult>, HandlerError>> {
                let result = gate_programmatic_call(event, &gate_observations, &gate_abort_controller);
                Box::pin(async move { Ok(result) })
            },
        ))
        .unwrap();
        api.on_tool_result(Arc::new(
            move |event: ToolResultEvent,
                  _context: ExtensionContext|
                  -> BoxFuture<'static, Result<Option<ToolResultEventResult>, HandlerError>> {
                let result = rewrite_programmatic_result(event, &result_observations);
                Box::pin(async move { Ok(Some(result)) })
            },
        ))
        .unwrap();
    })
    .await
}

fn text_input(event_input: &pi_js_compat::js_json::JsObject) -> JsString {
    event_input
        .get("text")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default()
}

fn gate_programmatic_call(
    event: ToolCallEvent,
    observations: &Mutex<Vec<JsString>>,
    abort_controller: &AbortController,
) -> Option<ToolCallEventResult> {
    let input = text_input(&event.input);
    observations.lock().unwrap().push(input.clone());
    if input == "prepared:abort" {
        abort_controller.abort(None);
        return None;
    }
    if input == "blocked" || input == "prepared:blocked" {
        return Some(ToolCallEventResult {
            block: Some(true),
            reason: Some("blocked by hook".into()),
            ..Default::default()
        });
    }
    if input != "input" && input != "prepared:input" {
        return None;
    }
    let mut updated_input = event.input;
    updated_input.insert("text".into(), JsValue::String("rewritten".into()));
    Some(ToolCallEventResult {
        input: Some(updated_input),
        ..Default::default()
    })
}

fn rewrite_programmatic_result(
    event: ToolResultEvent,
    observations: &Mutex<Vec<AfterObservation>>,
) -> ToolResultEventResult {
    let input = text_input(&event.input);
    let original_result = event
        .content
        .iter()
        .find_map(|content| match content {
            TextOrImageContent::Text(content) => Some(content.text.clone()),
            TextOrImageContent::Image(_) => None,
        })
        .unwrap_or_default();
    let is_error = event.is_error;
    observations.lock().unwrap().push(AfterObservation {
        tool_call_id: event.tool_call_id,
        input,
        is_error,
        original_result,
    });
    let outcome = if is_error { "error" } else { "success" };
    let content = JsString::from(if is_error { "after error" } else { "after success" });
    ToolResultEventResult {
        content: Some(vec![TextOrImageContent::Text(pi_ai::types::TextContent::new(content))]),
        details: Some(JsValue::from(json!({"hook": outcome}))),
        is_error: Some(is_error),
        ..Default::default()
    }
}

async fn call_programmatic_tool(
    api: &ExtensionApi,
    text: &str,
    tool_call_id: &str,
) -> Result<AgentToolResult, HandlerError> {
    api.call_tool(
        "programmatic".to_owned(),
        JsValue::from(json!({"text": text})),
        None,
        Some(tool_call_id.to_owned()),
    )
    .await
}

fn result_text(result: &AgentToolResult) -> JsString {
    match result.content.first().expect("tool result content") {
        TextOrImageContent::Text(content) => content.text.clone(),
        TextOrImageContent::Image(_) => panic!("expected text tool result"),
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn programmatic_call_bounds_peak_memory_with_unrelated_history() {
    if crate::peak_memory::run_isolated() {
        return;
    }
    let test = setup_programmatic_call_fixture(None).await;
    let agent = test.fixture.session.agent();
    let mut prior = faux_assistant_message("earlier", Default::default());
    let text = JsString::from_utf16(vec![u16::from(b'x'); 8 * 1024 * 1024]);
    prior
        .content
        .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
            text,
        )));
    agent.append_message(AgentMessage::Assistant(Box::new(prior)));
    let count = agent.message_count();
    let measure = crate::peak_memory::measure_growth_kib();
    let result = call_programmatic_tool(&test.api, "input", "large-history-call")
        .await
        .unwrap();
    let growth = measure();
    assert_eq!(agent.message_count(), count);
    assert_eq!(result_text(&result), "after success");
    assert_eq!(test.observations.after.lock().unwrap()[0].input, "rewritten");
    test.fixture.session.dispose();
    eprintln!("programmatic peak growth: {growth} KiB");
    assert!(growth < 8 * 1024, "a nested tool call copied unrelated history");
}

#[tokio::test]
async fn programmatic_call_does_not_execute_after_the_before_hook_aborts_its_signal() {
    let test = setup_programmatic_call_fixture(None).await;
    let result = test
        .api
        .call_tool(
            "programmatic".to_owned(),
            JsValue::from(json!({"text": "abort"})),
            Some(test.abort_controller.signal()),
            Some("aborted-call".to_owned()),
        )
        .await
        .expect("an aborted call returns an error result");

    assert_eq!(result_text(&result), "Operation aborted");
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        test.observations.gated.lock().unwrap().as_slice(),
        [JsString::from("prepared:abort")]
    );
    assert!(test.observations.executed.lock().unwrap().is_empty());
    assert!(test.observations.after.lock().unwrap().is_empty());
    test.fixture.session.dispose();
}

#[tokio::test]
async fn programmatic_call_prepares_arguments_and_returns_block_error_results() {
    let test = setup_programmatic_call_fixture(None).await;
    let success = call_programmatic_tool(&test.api, "input", "success-call")
        .await
        .expect("successful call result");
    let blocked = call_programmatic_tool(&test.api, "blocked", "blocked-call")
        .await
        .expect("blocked call result");

    assert_eq!(
        test.observations.prepared.lock().unwrap().as_slice(),
        [JsString::from("input"), JsString::from("blocked")]
    );
    assert_eq!(
        test.observations.gated.lock().unwrap().as_slice(),
        [JsString::from("prepared:input"), JsString::from("prepared:blocked")]
    );
    assert_eq!(
        test.observations.executed.lock().unwrap().as_slice(),
        [JsString::from("rewritten")]
    );
    assert_eq!(result_text(&success), "after success");
    assert_eq!(success.details, Some(JsValue::from(json!({"hook": "success"}))));
    assert_eq!(success.is_error, Some(false));
    assert_eq!(result_text(&blocked), "blocked by hook");
    assert_eq!(blocked.details, None);
    assert_eq!(blocked.is_error, Some(true));
    assert_eq!(
        test.observations.after.lock().unwrap().as_slice(),
        [AfterObservation {
            tool_call_id: "success-call".to_owned(),
            input: JsString::from("rewritten"),
            is_error: false,
            original_result: JsString::from("tool result")
        }]
    );
    test.fixture.session.dispose();
}

#[tokio::test]
async fn programmatic_call_converts_execution_errors_and_runs_after_hook() {
    let test = setup_programmatic_call_fixture(None).await;
    let failure = call_programmatic_tool(&test.api, "fail", "failure-call")
        .await
        .expect("execution failure must return an error result");

    assert_eq!(
        test.observations.prepared.lock().unwrap().as_slice(),
        [JsString::from("fail")]
    );
    assert_eq!(
        test.observations.gated.lock().unwrap().as_slice(),
        [JsString::from("prepared:fail")]
    );
    assert_eq!(
        test.observations.executed.lock().unwrap().as_slice(),
        [JsString::from("prepared:fail")]
    );
    assert_eq!(result_text(&failure), "after error");
    assert_eq!(failure.details, Some(JsValue::from(json!({"hook": "error"}))));
    assert_eq!(failure.is_error, Some(true));
    assert_eq!(
        test.observations.after.lock().unwrap().as_slice(),
        [AfterObservation {
            tool_call_id: "failure-call".to_owned(),
            input: JsString::from("prepared:fail"),
            is_error: true,
            original_result: JsString::from("boom")
        }]
    );
    test.fixture.session.dispose();
}

#[tokio::test]
async fn programmatic_tool_call_checks_active_state_before_argument_validation() {
    let test = setup_programmatic_call_fixture(None).await;
    let self_call = test
        .api
        .call_tool(
            "pyrun_eval".to_owned(),
            JsValue::Object(JsObject::new()),
            None,
            Some("recursive-call".to_owned()),
        )
        .await
        .expect_err("pi.tools.call must not invoke pyrun_eval recursively");
    assert_eq!(self_call.message, "pyrun_eval cannot call itself through pi.tools.call");
    assert!(test.observations.prepared.lock().unwrap().is_empty());

    let call_on_host = |host: JsString| {
        let params = JsObject::from([
            ("text".into(), JsValue::String("copy".into())),
            ("host".into(), JsValue::String(host)),
        ]);
        test.api.call_tool(
            "pyrun_eval".to_owned(),
            JsValue::Object(params),
            None,
            Some("host-call".to_owned()),
        )
    };
    let this_host = call_on_host(pi_coding_agent_base::server_wire::server_host_id()).await;
    assert_eq!(
        this_host.expect_err("this host is still a recursive call").message,
        "pyrun_eval cannot call itself through pi.tools.call"
    );
    call_on_host("another-host".into())
        .await
        .expect("an evaluation on another host is not recursive");
    assert_eq!(test.observations.executed.lock().unwrap().len(), 1);
    test.observations.prepared.lock().unwrap().clear();
    test.observations.executed.lock().unwrap().clear();

    let invalid = test
        .api
        .call_tool(
            "programmatic".to_owned(),
            JsValue::Object(JsObject::new()),
            None,
            Some("invalid-call".to_owned()),
        )
        .await
        .expect_err("required tool arguments must be validated");
    assert!(
        invalid
            .message
            .to_utf8()
            .unwrap()
            .contains("Validation failed for tool"),
        "error: {:?}",
        invalid.message
    );

    test.api.set_active_tools(Vec::new()).expect("deactivate tool");
    let inactive = test
        .api
        .call_tool(
            "programmatic".to_owned(),
            JsValue::Object(JsObject::new()),
            None,
            Some("inactive-call".to_owned()),
        )
        .await
        .expect_err("inactive tool call must fail before validation");
    assert_eq!(inactive.message, "Tool is not active: programmatic");
    assert!(test.observations.executed.lock().unwrap().is_empty());
    test.fixture.session.dispose();
}

#[tokio::test]
async fn rpc_programmatic_call_can_invoke_active_pyrun_without_relaxing_nested_calls() {
    let test = setup_programmatic_call_fixture(None).await;
    let result = test
        .fixture
        .session
        .call_active_tool(
            "pyrun_eval",
            json!({"text":"input"}).into(),
            None,
            Some("rpc-tool:fixture".into()),
        )
        .await
        .expect("RPC can invoke an active Pyrun tool");
    assert_eq!(result.details, Some(json!({"hook":"success"}).into()));
    let observations = test.observations.after.lock().unwrap();
    assert_eq!(observations[0].tool_call_id, "rpc-tool:fixture");
    assert_eq!(observations[0].input, "rewritten");
    drop(observations);
    test.fixture.session.dispose();
}

#[tokio::test]
async fn standalone_programmatic_call_rejects_disabled_tools_first() {
    let test = setup_programmatic_call_fixture(Some(true)).await;
    let error = test
        .api
        .call_tool(
            "ask_supervisor".to_owned(),
            JsValue::Object(JsObject::new()),
            None,
            None,
        )
        .await
        .expect_err("standalone workers must reject disabled tools before lookup");

    assert_eq!(
        error.message,
        "Tool ask_supervisor is unavailable in standalone worker mode"
    );
    assert!(test.observations.prepared.lock().unwrap().is_empty());
    test.fixture.session.dispose();
}
