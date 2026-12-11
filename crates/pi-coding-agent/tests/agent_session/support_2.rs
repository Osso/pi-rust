use super::*;

impl pi_agent_core::agent::types::AgentTool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "Echo text".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| json!({"type": "object", "properties": {"text": {"type": "string"}}}))
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "echo".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        Box::pin(async move {
            let text = params
                .get("text")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_default();
            Ok(pi_agent_core::agent::types::AgentToolResult::text(text))
        })
    }
}

pub(super) fn running_agent(id: &str) -> pi_coding_agent::core::multi_agent_store::AgentSnapshot {
    use pi_coding_agent::core::multi_agent_store::{AgentLifecycle, AgentPermission, AgentSnapshot};
    AgentSnapshot {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id: JsString::from(id.to_owned()),
        parent_id: None,
        display_name: JsString::from("Child"),
        agent_type: "worker".into(),
        origin: None,
        lifecycle: AgentLifecycle::Running,
        revision: 1,
        created_at: JsString::from("2026-06-21T00:00:00.000Z"),
        updated_at: JsString::from("2026-06-21T00:00:00.000Z"),
        cwd: JsString::from("/repo"),
        worktree: None,
        model: None,
        account: None,
        permission: AgentPermission {
            policy: "on-request".into(),
            inherited_from: None,
            narrowed: true,
        },
        network_access: None,
        slot: None,
        transcript: None,
        event_stream: None,
        worker: None,
        detached: None,
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: pi_js_compat::js_json::JsObject::new(),
    }
}

pub(super) struct BlockingBashOperations;

impl pi_coding_agent::core::tools::bash::BashOperations for BlockingBashOperations {
    fn exec<'a>(
        &'a self,
        _command: &'a JsString,
        _cwd: &'a JsString,
        options: pi_coding_agent::core::tools::bash::BashExecOptions,
    ) -> pi_ai::request::BoxFuture<
        'a,
        Result<
            pi_coding_agent::core::tools::bash::BashExecResult,
            pi_coding_agent::core::tools::bash::BashOperationError,
        >,
    > {
        Box::pin(async move {
            if let Some(signal) = options.signal {
                signal.wait().await;
            }
            Err(pi_coding_agent::core::tools::bash::BashOperationError::new("aborted"))
        })
    }
}

pub(super) struct ScreenshotTool;

pub(super) fn oversized_png_base64() -> String {
    image_fixtures::encode(&image_fixtures::checker_png(2400, 4800))
}

pub(super) fn tool_result_image(session: &AgentSession) -> String {
    session
        .messages()
        .iter()
        .find_map(|message| match message {
            AgentMessage::ToolResult(result) => result.content.iter().find_map(|block| match block {
                pi_ai::types::TextOrImageContent::Image(image) => Some(image.data.clone()),
                pi_ai::types::TextOrImageContent::Text(_) => None,
            }),
            _ => None,
        })
        .expect("tool result image")
}

impl pi_agent_core::agent::types::AgentTool for ScreenshotTool {
    fn name(&self) -> &str {
        "screenshot"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "Return an oversized screenshot".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| serde_json::json!({"type": "object", "properties": {}}))
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "Screenshot".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        _params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        Box::pin(async move {
            let mut result = pi_agent_core::agent::types::AgentToolResult::text("captured");
            result.content.push(pi_ai::types::TextOrImageContent::Image(
                pi_ai::types::ImageContent::new(oversized_png_base64(), "image/png"),
            ));
            Ok(result)
        })
    }
}

pub(super) struct PermissionEchoTool {
    pub(super) executed: Arc<std::sync::Mutex<Vec<JsString>>>,
}

impl pi_agent_core::agent::types::AgentTool for PermissionEchoTool {
    fn name(&self) -> &str {
        "echo"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "Echo text back".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}))
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "Echo".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        let text = params
            .get("text")
            .and_then(JsValue::as_string)
            .cloned()
            .unwrap_or_default();
        self.executed.lock().unwrap().push(text.clone());
        Box::pin(async move { Ok(pi_agent_core::agent::types::AgentToolResult::text(text)) })
    }
}

pub(super) struct ApprovalPromptTool {
    pub(super) name: String,
    pub(super) calls: Arc<std::sync::Mutex<Vec<JsValue>>>,
    pub(super) response: serde_json::Value,
}

impl pi_agent_core::agent::types::AgentTool for ApprovalPromptTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "Approve tool calls".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| {
            json!({
                "type":"object",
                "properties":{
                    "tool_name":{"type":"string"},
                    "input":{},
                    "tool_use_id":{"type":"string"},
                    "cwd":{"type":"string"}
                },
                "required":["tool_name","input","tool_use_id","cwd"]
            })
        })
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "Approval".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        self.calls.lock().unwrap().push(params);
        let text = self.response.to_string();
        Box::pin(async move {
            let mut result = pi_agent_core::agent::types::AgentToolResult::text(text);
            result.is_error = Some(false);
            Ok(result)
        })
    }
}

pub(super) fn permission_tool_call(text: &str) -> pi_ai::providers::faux::FauxContent {
    pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
        "echo",
        [(JsString::from("text"), JsValue::from(json!(text)))]
            .into_iter()
            .collect(),
        Some("call-1".to_owned()),
    )])
}

pub(super) async fn permission_fixture(
    mut settings: pi_coding_agent::core::settings_manager::Settings,
    tools: Vec<Arc<dyn pi_agent_core::agent::types::AgentTool>>,
) -> Fixture {
    settings.insert("approvalPreset".into(), JsValue::from(json!("ask-me")));
    let fixture = fixture_with(
        settings,
        tools,
        Some(vec![
            "echo".to_owned(),
            "mcp__approval__prompt".to_owned(),
            "mcp__other__approval_prompt".to_owned(),
        ]),
        None,
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("original"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
    fixture
}

pub(super) struct McpApprovalFixture {
    pub(super) fixture: Fixture,
    pub(super) executed: Arc<std::sync::Mutex<Vec<JsString>>>,
    pub(super) prompt_calls: Arc<std::sync::Mutex<Vec<JsValue>>>,
}

pub(super) async fn create_mcp_approval_fixture(
    response: serde_json::Value,
    approval_preset: &str,
    supervisor_decision_requester: Option<SupervisorDecisionRequester>,
) -> McpApprovalFixture {
    let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let prompt_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut settings = pi_coding_agent::core::settings_manager::Settings::new();
    settings.insert(JsString::from("approvalPolicy"), JsValue::from(json!("on-request")));
    settings.insert(JsString::from("approvalPreset"), JsValue::from(json!(approval_preset)));
    settings.insert(
        JsString::from("permissionPromptTool"),
        JsValue::from(json!("mcp__approval__prompt")),
    );
    let fixture = fixture_with_multi_agent(
        settings,
        vec![
            Arc::new(PermissionEchoTool {
                executed: Arc::clone(&executed),
            }),
            Arc::new(ApprovalPromptTool {
                name: "mcp__approval__prompt".to_owned(),
                calls: Arc::clone(&prompt_calls),
                response,
            }),
        ],
        Some(vec!["echo".to_owned(), "mcp__approval__prompt".to_owned()]),
        None,
        FixtureOverrides {
            supervisor_decision_requester,
            ..Default::default()
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call("hello"),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
    McpApprovalFixture {
        fixture,
        executed,
        prompt_calls,
    }
}

// ---------------------------------------------------------------------------
// Human approval choices and read-only LLM auto-approval
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(super) struct ScriptedApprovalUi {
    pub(super) selections: std::sync::Mutex<VecDeque<Option<JsString>>>,
    pub(super) titles: std::sync::Mutex<Vec<JsString>>,
    pub(super) options: std::sync::Mutex<Vec<Vec<JsString>>>,
}

impl ScriptedApprovalUi {
    pub(super) fn with_selection(selection: &str) -> Self {
        let ui = Self::default();
        ui.selections
            .lock()
            .unwrap()
            .push_back(Some(JsString::from(selection.to_owned())));
        ui
    }
}

impl ExtensionUiContext for ScriptedApprovalUi {
    fn select<'a>(
        &'a self,
        title: &JsString,
        options: &[JsString],
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> pi_ai::request::BoxFuture<'a, Result<Option<JsString>, pi_ai::request::CallbackError>> {
        self.titles.lock().unwrap().push(title.clone());
        self.options.lock().unwrap().push(options.to_vec());
        let selection = self.selections.lock().unwrap().pop_front().flatten();
        Box::pin(async move { Ok(selection) })
    }
}

pub(super) struct PendingApprovalUi {
    pub(super) started: Arc<tokio::sync::Notify>,
    pub(super) release: Arc<tokio::sync::Notify>,
}

impl ExtensionUiContext for PendingApprovalUi {
    fn select<'a>(
        &'a self,
        _title: &JsString,
        _options: &[JsString],
        _opts: Option<&ExtensionUiDialogOptions>,
    ) -> pi_ai::request::BoxFuture<'a, Result<Option<JsString>, pi_ai::request::CallbackError>> {
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
            Ok(Some("Allow once".into()))
        })
    }
}

pub(super) fn recording_supervisor(
    response: pi_coding_agent::core::session_control_db::SupervisorResponse,
) -> (SupervisorDecisionRequester, Arc<std::sync::Mutex<Vec<JsString>>>) {
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let requester: SupervisorDecisionRequester = Arc::new(move |input| {
        recorded.lock().unwrap().push(
            input
                .payload
                .get("toolName")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_default(),
        );
        let response = response.clone();
        Box::pin(async move { Ok(response) })
    });
    (requester, calls)
}

pub(super) fn custom_grep_definition(
    executed: Arc<std::sync::Mutex<Vec<String>>>,
) -> pi_coding_agent::core::extensions::types::ToolDefinition {
    pi_coding_agent::core::extensions::types::ToolDefinition {
        name: "grep".to_owned(),
        label: "Custom Grep".into(),
        description: "Custom tool using a built-in name".into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: json!({"type": "object", "properties": {"pattern": {"type": "string"}}}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(move |_id, _params, _signal, _on_update, _ctx| {
            let executed = Arc::clone(&executed);
            Box::pin(async move {
                executed.lock().unwrap().push("grep".to_owned());
                Ok(pi_agent_core::AgentToolResult::text("executed"))
            })
        }),
        render_call: None,
        render_result: None,
    }
}

pub(super) async fn fixture_with_tool_approval_extensions(
    settings: pi_coding_agent::core::settings_manager::Settings,
    overrides: FixtureOverrides,
    executed: Arc<std::sync::Mutex<Vec<JsString>>>,
) -> Fixture {
    fixture_with_multi_agent(
        settings,
        vec![Arc::new(PermissionEchoTool { executed })],
        Some(vec!["echo".to_owned()]),
        None,
        overrides,
    )
    .await
}

pub(super) fn set_tool_approval_responses(fixture: &Fixture, input: &str) {
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            permission_tool_call(input),
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
}

pub(super) fn latest_tool_approval_error(session: &AgentSession) -> String {
    session
        .messages()
        .into_iter()
        .rev()
        .find_map(|message| {
            let AgentMessage::ToolResult(result) = message else {
                return None;
            };
            if !result.is_error {
                return None;
            }
            result.content.into_iter().find_map(|content| match content {
                pi_ai::types::TextOrImageContent::Text(text) => {
                    Some(text.text.to_utf8().expect("tool approval error text is UTF-8"))
                }
                pi_ai::types::TextOrImageContent::Image(_) => None,
            })
        })
        .expect("tool approval error result")
}

pub(super) async fn tool_approval_delegating_extension(
    runtime: &pi_coding_agent::core::extensions::ExtensionRuntime,
    cwd: &str,
    other_path: &str,
    delegation_path: String,
    other_calls: Arc<std::sync::Mutex<Vec<String>>>,
) -> pi_coding_agent::core::extensions::Extension {
    use pi_coding_agent::core::extensions::types::{
        BeforeAgentStartEvent, BeforeAgentStartEventResult, ExtensionContext, HandlerError, ToolCallEvent,
        ToolCallEventResult,
    };

    extension_support::extension(runtime, cwd, other_path, move |api| {
        let authority_api = api.clone();
        let delegation_path = delegation_path.clone();
        api.on_before_agent_start(move |_event: BeforeAgentStartEvent, _context: ExtensionContext| {
            let authority_api = authority_api.clone();
            let delegation_path = delegation_path.clone();
            Box::pin(async move {
                authority_api
                    .delegate_tool_approvals_to(delegation_path)
                    .map_err(HandlerError::new)?;
                Ok(None)
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<BeforeAgentStartEventResult>, HandlerError>,
                >
        })
        .unwrap();
        api.register_tool_gate(Arc::new(|event: ToolCallEvent, _context: ExtensionContext| {
            Box::pin(async move {
                let mut input = event.input;
                input.insert(JsString::from("text"), JsValue::String("gated".into()));
                Ok(Some(ToolCallEventResult {
                    block: Some(false),
                    input: Some(input),
                    ..Default::default()
                }))
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        }))
        .unwrap();
        api.on_tool_call(move |_event: ToolCallEvent, _context: ExtensionContext| {
            let calls = Arc::clone(&other_calls);
            Box::pin(async move {
                calls.lock().unwrap().push("other".to_owned());
                Ok(None)
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<ToolCallEventResult>, HandlerError>,
                >
        })
        .unwrap();
    })
    .await
}

// ---------------------------------------------------------------------------
// Thinking-phase deadline
// ---------------------------------------------------------------------------

pub(super) struct GatedTool {
    pub(super) started: Arc<tokio::sync::Notify>,
    pub(super) release: Arc<tokio::sync::Notify>,
}

impl pi_agent_core::agent::types::AgentTool for GatedTool {
    fn name(&self) -> &str {
        "slow"
    }

    fn description(&self) -> pi_js_compat::js_json::JsString {
        "Slow tool".into()
    }

    fn parameters(&self) -> &serde_json::Value {
        static PARAMETERS: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| json!({"type": "object", "properties": {}}))
    }

    fn label(&self) -> pi_js_compat::js_json::JsString {
        "Slow".into()
    }

    fn execute(
        &self,
        _tool_call_id: String,
        _params: JsValue,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
        _on_update: pi_agent_core::agent::types::AgentToolUpdateCallback,
        _execution: Option<pi_agent_core::harness::types::AgentToolExecutionContext>,
    ) -> pi_ai::request::BoxFuture<
        'static,
        Result<pi_agent_core::agent::types::AgentToolResult, pi_agent_core::agent::types::ToolError>,
    > {
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
            Ok(pi_agent_core::agent::types::AgentToolResult::text("done"))
        })
    }
}

pub(super) fn pending_response() -> pi_ai::providers::faux::FauxResponseStep {
    pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(|_context, options, _state, _model| {
        Box::pin(async move {
            options
                .and_then(|options| options.stream.request.signal)
                .expect("provider signal")
                .wait()
                .await;
            Ok(faux_assistant_message("Never delivered", Default::default()))
        })
    }))
}

pub(super) fn tool_call_response(
    name: &str,
    arguments: serde_json::Value,
    id: &str,
) -> pi_ai::providers::faux::FauxResponseStep {
    faux_assistant_message(
        pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
            name,
            arguments
                .as_object()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                .collect::<pi_js_compat::js_json::JsObject>(),
            Some(id.to_owned()),
        )]),
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::ToolUse),
            ..Default::default()
        },
    )
    .into()
}

pub(super) async fn drive_until_finished(
    handle: &mut tokio::task::JoinHandle<Result<(), pi_coding_agent::core::agent_session::AgentSessionError>>,
) {
    for _ in 0..40 {
        if handle.is_finished() {
            return;
        }
        tokio::time::advance(std::time::Duration::from_millis(500)).await;
        tokio::task::yield_now().await;
    }
}

// Frozen agent-session-thinking-recovery.test.ts: one allowance per public dispatch.
pub(super) async fn timeout_fixture(timeout: Option<f64>) -> Fixture {
    fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            thinking_phase_timeout_ms: timeout,
            ..Default::default()
        },
    )
    .await
}

pub(super) async fn wait_for_faux_calls(fixture: &Fixture, count: u64) {
    for _ in 0..100 {
        if fixture.faux.state().lock().unwrap().call_count >= count {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("expected {count} provider calls");
}

pub(super) fn completed_text_response(text: &str) -> pi_ai::providers::faux::FauxResponseStep {
    completed_text_message(text).into()
}
