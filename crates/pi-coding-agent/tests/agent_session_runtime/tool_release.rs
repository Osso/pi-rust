use super::*;
use pi_ai::providers::faux::FauxProviderHandle;
use pi_ai::types::{AssistantContent, Tool};
use pi_coding_agent::core::extensions::types::ToolDefinition as SdkToolDefinition;
use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, NoTools, create_agent_session};

const REPORT: &str = "release_report";
const INVENTORY: &str = "release_inventory";
const PREVIEW: &str = "release_preview";
const LEGACY_DESCRIPTION: &str = "Report on a matching project.";
const CURRENT_DESCRIPTION: &str = "Report on a matching project in a region.";
const LEGACY_CALL_ID: &str = "legacy-report";

#[tokio::test]
async fn compatible_tool_release_keeps_provider_prefix_until_compaction() {
    let fixture = ReleaseFixture::new();
    let original = fixture.start(fixture.new_transcript(), original_tools()).await;
    let prior = fixture.prompt(&original, "Start the report", None).await;
    let prior_system = prior.system_prompt.as_ref().expect("original system prompt");
    assert!(prior_system.contains(LEGACY_DESCRIPTION));
    assert_eq!(tool_names(&prior), [REPORT, INVENTORY, "end_turn"]);

    let transcript = fixture.reopen_transcript(original).await;
    let restarted = fixture.start(transcript, compatible_tools()).await;
    let legacy_arguments =
        pi_js_compat::js_json::parse_lossless(r#"{"query":"project","limit":2}"#).expect("legacy tool arguments");
    let legacy_call = faux_tool_call(
        REPORT,
        legacy_arguments.as_object().expect("arguments object").clone(),
        Some(LEGACY_CALL_ID.into()),
    );
    let before = fixture
        .prompt(&restarted, "Continue with the old options", Some(legacy_call))
        .await;
    assert_eq!(
        before.system_prompt, prior.system_prompt,
        "restore the exact system prompt"
    );
    assert_eq!(
        serialized_tools(&before),
        serialized_tools(&prior),
        "restore every tool and its position"
    );
    assert_legacy_call_succeeded(&restarted);

    fixture.faux.set_responses(vec![
        faux_assistant_message("Earlier work summarized.", Default::default()).into(),
        faux_assistant_message("Partial turn summarized.", Default::default()).into(),
    ]);
    restarted.compact(None).await.expect("compact the reopened transcript");
    let after = fixture.prompt(&restarted, "Continue after compaction", None).await;

    let fresh = fixture.start(fixture.new_transcript(), compatible_tools()).await;
    let current = fixture.prompt(&fresh, "Start with the new release", None).await;
    let current_system = current.system_prompt.as_ref().expect("current system prompt");
    assert!(current_system.contains(CURRENT_DESCRIPTION));
    assert!(!current_system.contains(LEGACY_DESCRIPTION));
    assert_eq!(tool_names(&current), [PREVIEW, REPORT, INVENTORY, "end_turn"]);
    assert_eq!(request_tool(&current, REPORT).parameters, compatible_parameters());
    assert_eq!(
        after.system_prompt, current.system_prompt,
        "compaction must use the current system prompt"
    );
    assert_eq!(
        serialized_tools(&after),
        serialized_tools(&current),
        "compaction must use the current tools in order"
    );
    restarted.dispose();
    fresh.dispose();
}

#[tokio::test]
async fn startup_restoring_the_saved_selection_keeps_its_prefix() {
    let fixture = ReleaseFixture::new();
    let original = fixture.start(fixture.new_transcript(), original_tools()).await;
    let prior = fixture.prompt(&original, "Start the report", None).await;
    let names = original.get_active_tool_names();
    let transcript = fixture.reopen_transcript(original).await;
    let restarted = fixture.start(transcript, compatible_tools()).await;
    restarted.set_active_tools_by_name(&names).expect("restore selection");
    let request = fixture.prompt(&restarted, "Continue", None).await;
    assert_eq!(request.system_prompt, prior.system_prompt);
    assert_eq!(serialized_tools(&request), serialized_tools(&prior));
    restarted.dispose();
}

#[tokio::test]
async fn incompatible_tool_release_exposes_new_required_parameter_on_restart() {
    let fixture = ReleaseFixture::new();
    let original = fixture.start(fixture.new_transcript(), original_tools()).await;
    let prior = fixture.prompt(&original, "Start the report", None).await;
    assert_eq!(request_tool(&prior, REPORT).parameters, original_parameters());

    let transcript = fixture.reopen_transcript(original).await;
    let mut incompatible = compatible_tools();
    let report = incompatible
        .iter_mut()
        .find(|tool| tool.name == REPORT)
        .expect("report definition");
    report.parameters["required"] = json!(["query", "region"]);
    let required_parameters = report.parameters.clone();
    let restarted = fixture.start(transcript, incompatible).await;
    let first_request = fixture.prompt(&restarted, "Continue without compaction", None).await;
    let report = request_tool(&first_request, REPORT);
    assert_eq!(report.description, CURRENT_DESCRIPTION);
    assert_eq!(
        report.parameters, required_parameters,
        "the model must see the required region immediately"
    );
    restarted.dispose();
}

#[tokio::test]
async fn legacy_prompt_options_without_a_saved_tool_prefix_still_resume() {
    const LEGACY_RULE: &str = "Use the saved release checklist.";
    let fixture = ReleaseFixture::new();
    let original = fixture.start(fixture.new_transcript(), original_tools()).await;
    fixture.prompt(&original, "Start the report", None).await;
    let legacy_options = json!({
        "customPrompt": null,
        "selectedTools": null,
        "toolSnippets": null,
        "promptGuidelines": null,
        "appendSystemPrompt": null,
        "cwd": fixture.cwd,
        "contextFiles": [],
        "rulesContent": LEGACY_RULE,
        "skills": [],
        "childAgent": false,
        "date": "2026-01-01"
    });
    original
        .session_manager()
        .append_custom_entry(&"system_prompt_basis".into(), Some(legacy_options.into()))
        .expect("persist legacy prompt options");

    let transcript = fixture.reopen_transcript(original).await;
    let restarted = fixture.start(transcript, compatible_tools()).await;
    let first_request = fixture.prompt(&restarted, "Continue from legacy options", None).await;
    let system = first_request.system_prompt.as_ref().expect("provider system prompt");
    assert!(
        system.contains(LEGACY_RULE),
        "the request must use the saved prompt options"
    );
    assert_eq!(tool_names(&first_request), [PREVIEW, REPORT, INVENTORY, "end_turn"]);
    assert_eq!(request_tool(&first_request, REPORT).parameters, compatible_parameters());
    restarted.dispose();
}

fn assert_legacy_call_succeeded(session: &AgentSession) {
    let messages = session.messages();
    let result = messages
        .iter()
        .filter_map(AgentMessage::as_tool_result)
        .find(|result| result.tool_call_id == LEGACY_CALL_ID)
        .expect("legacy call result");
    assert!(
        !result.is_error,
        "the old options must still pass validation: {result:?}"
    );
    assert!(matches!(result.content.as_slice(), [TextOrImageContent::Text(text)] if text.text == CURRENT_DESCRIPTION));
}

fn original_parameters() -> serde_json::Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "query": {"type": "string", "description": "Project to find"},
            "limit": {"type": "integer"}
        },
        "required": ["query"]
    })
}

fn compatible_parameters() -> serde_json::Value {
    let mut parameters = original_parameters();
    parameters["properties"]["query"]["description"] = json!("Project to include in the report");
    parameters["properties"]["region"] = json!({"type": "string", "description": "Region to report on"});
    parameters
}

fn original_tools() -> Vec<SdkToolDefinition> {
    vec![
        sdk_tool(REPORT, LEGACY_DESCRIPTION, original_parameters()),
        inventory_tool(),
    ]
}

fn compatible_tools() -> Vec<SdkToolDefinition> {
    vec![
        sdk_tool(PREVIEW, "Preview a release.", empty_parameters()),
        sdk_tool(REPORT, CURRENT_DESCRIPTION, compatible_parameters()),
        inventory_tool(),
    ]
}

fn inventory_tool() -> SdkToolDefinition {
    sdk_tool(INVENTORY, "List release items.", empty_parameters())
}

fn empty_parameters() -> serde_json::Value {
    json!({"type": "object", "additionalProperties": false, "properties": {}})
}

fn sdk_tool(name: &str, description: &'static str, parameters: serde_json::Value) -> SdkToolDefinition {
    SdkToolDefinition {
        name: name.into(),
        label: name.into(),
        description: description.into(),
        parameters,
        prompt_snippet: Some(description.into()),
        prompt_guidelines: None,
        approval_required: Some(false),
        approval_kind: None,
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(move |_, _, _, _, _| {
            Box::pin(async move {
                Ok(pi_coding_agent::core::tools::result::text_result(
                    description,
                    JsValue::Null,
                ))
            })
        }),
        render_call: None,
        render_result: None,
    }
}

fn serialized_tools(context: &Context) -> String {
    serde_json::to_string(&context.tools).expect("serialize provider tools in wire order")
}

fn tool_names(context: &Context) -> Vec<&str> {
    context
        .tools
        .as_ref()
        .expect("provider tools")
        .iter()
        .map(|tool| tool.name.as_str())
        .collect()
}

fn request_tool<'a>(context: &'a Context, name: &str) -> &'a Tool {
    context
        .tools
        .as_ref()
        .expect("provider tools")
        .iter()
        .find(|tool| tool.name == name)
        .expect(name)
}

struct ReleaseFixture {
    _temp: tempfile::TempDir,
    cwd: JsString,
    sessions: JsString,
    control_db: JsString,
    faux: Arc<FauxProviderHandle>,
    registry: ModelRegistry,
}

impl ReleaseFixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("test directory");
        let cwd = temp.path().display().to_string().into();
        let sessions = temp.path().join("sessions").display().to_string().into();
        let control_db = temp.path().join("control.db").display().to_string().into();
        let (faux, registry) = create_runtime_harness_provider();
        Self {
            _temp: temp,
            cwd,
            sessions,
            control_db,
            faux,
            registry,
        }
    }

    fn new_transcript(&self) -> SessionManager {
        SessionManager::create(&self.cwd, Some(&self.sessions), None).expect("create persisted transcript")
    }

    async fn start(&self, transcript: SessionManager, tools: Vec<SdkToolDefinition>) -> AgentSession {
        let settings = serde_json::from_value(json!({
            "compaction": {"idle": false, "keepRecentMessages": 1},
            "retry": {"enabled": false}
        }))
        .expect("test settings");
        create_agent_session(CreateAgentSessionOptions {
            cwd: Some(self.cwd.clone()),
            agent_dir: Some(self.cwd.clone()),
            model_registry: Some(self.registry.clone()),
            model: Some(self.faux.get_model(None).expect("faux model")),
            resource_loader: Some(StaticResourceLoader::new()),
            no_tools: Some(NoTools::Builtin),
            custom_tool_definitions: tools,
            session_manager: Some(transcript),
            settings_manager: Some(Arc::new(Mutex::new(SettingsManager::in_memory(
                settings,
                Default::default(),
            )))),
            control_db_path: Some(self.control_db.clone()),
            disable_runtime_coordination_inbound: true,
            ..Default::default()
        })
        .await
        .expect("start persisted SDK session")
        .session
    }

    async fn reopen_transcript(&self, session: AgentSession) -> SessionManager {
        session
            .session_manager()
            .persist_for_recovery()
            .expect("persist transcript");
        let file = session.session_file().expect("transcript file");
        session.close_transcript().await;
        session.dispose();
        SessionManager::open(&file, Some(&self.sessions), Some(&self.cwd)).expect("reopen persisted transcript")
    }

    async fn prompt(&self, session: &AgentSession, text: &str, call: Option<AssistantContent>) -> Context {
        let mut responses = Vec::new();
        let reply = if let Some(call) = call {
            responses.push(faux_assistant_message("Report complete.", Default::default()).into());
            faux_assistant_message(
                call,
                FauxAssistantMessageOptions {
                    stop_reason: Some(StopReason::ToolUse),
                    ..Default::default()
                },
            )
        } else {
            faux_assistant_message("Done.", Default::default())
        };
        let request = Arc::new(Mutex::new(None));
        let captured = Arc::clone(&request);
        responses.insert(
            0,
            FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
                *captured.lock().unwrap() = Some(context);
                let reply = reply.clone();
                Box::pin(async move { Ok(reply) })
            })),
        );
        self.faux.set_responses(responses);
        session
            .prompt(text, PromptOptions::default())
            .await
            .expect("prompt SDK session");
        request.lock().unwrap().take().expect("first provider request")
    }
}
