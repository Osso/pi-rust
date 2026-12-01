#[path = "../examples/extensions/protected_paths.rs"]
mod protected_paths;

use super::*;

use std::path::Path;
use std::sync::Mutex;

use pi_agent_core::AgentEvent;
use pi_ai::providers::faux::faux_tool_call;
use pi_ai::request::BoxFuture;
use pi_ai::types::{AssistantContent, StopReason, TextContent, TextOrImageContent};
use pi_coding_agent::core::extensions::types::{
    AgentEndEvent, ExtensionApi, ExtensionContext, HandlerError, LoadExtensionsResult, MessageEndEvent,
    MessageEndEventResult, ToolName, ToolResultEvent, ToolResultEventResult, TurnEndEvent,
};

async fn bound_session(
    cwd: &Path,
    settings: serde_json::Value,
    active_tools: &[String],
    configure: impl FnOnce(&ExtensionApi) + Send + 'static,
) -> Fixture {
    let cwd = cwd.to_str().expect("test cwd");
    let runtime = extension_support::runtime();
    let extension = extension_support::extension(&runtime, cwd, "/tmp/event-payloads.ts", configure).await;
    let fixture = fixture_with_multi_agent(
        serde_json::from_value(settings).expect("test settings"),
        Vec::new(),
        None,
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
        .expect("bind extension");
    fixture
        .session
        .set_active_tools_by_name(active_tools)
        .expect("set fixture tools");
    fixture
}

fn write_call(id: &str, path: &str) -> AssistantContent {
    faux_tool_call(
        "write",
        pi_js_compat::js_json!({"path": path, "content": "fixture"})
            .into_object()
            .expect("write arguments"),
        Some(id.to_owned()),
    )
}

#[tokio::test]
async fn live_tool_hooks_classify_builtin_write() {
    let cwd = tempfile::tempdir().expect("test cwd");
    let results = Arc::new(Mutex::new(Vec::new()));
    let result_sink = Arc::clone(&results);
    let fixture = bound_session(
        cwd.path(),
        json!({"approvalPolicy": "on-request", "approvalPreset": "ask-me"}),
        &["write".to_owned()],
        move |api| {
            protected_paths::protected_paths_extension(api).expect("register protected paths");
            api.on_tool_result(
                move |event: ToolResultEvent,
                      _ctx: ExtensionContext|
                      -> BoxFuture<'static, Result<Option<ToolResultEventResult>, HandlerError>> {
                    result_sink.lock().unwrap().push((event.tool_call_id, event.tool_name));
                    Box::pin(async { Ok(None) })
                },
            )
            .expect("register tool_result");
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![
                write_call("protected", ".env.example"),
                write_call("permitted", "safe.txt"),
            ],
            FauxAssistantMessageOptions {
                stop_reason: Some(StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("Write the files", Default::default())
        .await
        .unwrap();

    let messages = fixture.session.messages();
    let protected = messages
        .iter()
        .filter_map(AgentMessage::as_tool_result)
        .find(|result| result.tool_call_id == "protected")
        .expect("protected write result");
    assert_eq!(
        (
            protected.is_error,
            cwd.path().join(".env.example").exists(),
            results.lock().unwrap().as_slice(),
        ),
        (true, false, [("permitted".to_owned(), ToolName::Write)].as_slice()),
    );
    assert_eq!(
        protected.content,
        [TextOrImageContent::Text(TextContent::new(
            "Path \".env.example\" is protected"
        ))],
    );
    assert_eq!(std::fs::read_to_string(cwd.path().join("safe.txt")).unwrap(), "fixture");
    fixture.session.dispose();
}

const OVERRIDDEN_COST: f64 = 0.123;
type ObservedCosts = Mutex<Vec<(&'static str, f64)>>;

fn observe_assistant_cost(costs: &ObservedCosts, source: &'static str, messages: &[AgentMessage]) {
    if let Some(assistant) = messages.iter().find_map(AgentMessage::as_assistant) {
        costs.lock().unwrap().push((source, assistant.usage.cost.total));
    }
}

fn register_cost_override(api: &ExtensionApi, costs: Arc<ObservedCosts>) {
    api.on_message_end(
        |event: MessageEndEvent,
         _ctx: ExtensionContext|
         -> BoxFuture<'static, Result<Option<MessageEndEventResult>, HandlerError>> {
            Box::pin(async move {
                let AgentMessage::Assistant(mut assistant) = event.message else {
                    return Ok(None);
                };
                assistant.usage.cost.total = OVERRIDDEN_COST;
                Ok(Some(MessageEndEventResult {
                    message: Some(AgentMessage::Assistant(assistant)),
                }))
            })
        },
    )
    .expect("register message_end");
    let turn_costs = Arc::clone(&costs);
    api.on_turn_end(
        move |event: TurnEndEvent, _ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            observe_assistant_cost(&turn_costs, "turn_end", std::slice::from_ref(&event.message));
            Box::pin(async { Ok(None) })
        },
    )
    .expect("register turn_end");
    api.on_agent_end(
        move |event: AgentEndEvent, _ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            observe_assistant_cost(&costs, "agent_end", &event.messages);
            Box::pin(async { Ok(None) })
        },
    )
    .expect("register agent_end");
}

// Port of the pinned regression #3982, with checks for the later loop events.
#[tokio::test]
async fn message_end_override_reaches_finalized_assistant_message() {
    let cwd = tempfile::tempdir().expect("test cwd");
    let costs = Arc::new(ObservedCosts::default());
    let extension_costs = Arc::clone(&costs);
    let fixture = bound_session(cwd.path(), json!({}), &[], move |api| {
        register_cost_override(api, extension_costs);
    })
    .await;
    let session_costs = Arc::clone(&costs);
    fixture.session.subscribe_with_session(move |session, event| {
        let AgentSessionEvent::Message(event) = event else {
            return;
        };
        let AgentEvent::MessageEnd { message } = &event.event else {
            return;
        };
        if message.as_assistant().is_some() {
            observe_assistant_cost(&session_costs, "message_end", std::slice::from_ref(message));
            observe_assistant_cost(&session_costs, "message_end live state", &session.messages());
        }
    });
    let agent_costs = Arc::clone(&costs);
    fixture.session.agent().subscribe(Arc::new(move |event, _signal| {
        if let AgentEvent::MessageEnd { message } = event {
            observe_assistant_cost(&agent_costs, "later agent listener", &[message]);
        }
        Box::pin(async { Ok(()) })
    }));
    fixture.faux.set_responses(vec![
        faux_assistant_message("hello", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture.session.prompt("hi", Default::default()).await.unwrap();

    observe_assistant_cost(&costs, "final live state", &fixture.session.messages());
    let transcript = fixture.session.session_manager().build_session_context();
    observe_assistant_cost(&costs, "session transcript", &transcript.messages);
    assert_eq!(
        *costs.lock().unwrap(),
        [
            ("message_end", OVERRIDDEN_COST),
            ("message_end live state", OVERRIDDEN_COST),
            ("later agent listener", OVERRIDDEN_COST),
            ("turn_end", OVERRIDDEN_COST),
            ("agent_end", OVERRIDDEN_COST),
            ("final live state", OVERRIDDEN_COST),
            ("session transcript", OVERRIDDEN_COST),
        ],
    );
    fixture.session.dispose();
}
