#[path = "../examples/extensions/tic_tac_toe.rs"]
mod example;
use crate::shared_extensions as extension_support;

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use serde_json::{Value, json};
use std::sync::Arc;

fn details(board: [&str; 3], status: &str, turn: &str, row: usize, col: usize) -> Value {
    json!({"board":board.map(|line|line.chars().map(|c|c.to_string()).collect::<Vec<_>>()),
        "agentCursorRow":row,"agentCursorCol":col,"status":status,"currentTurn":turn})
}
fn restored(state: Value) -> Value {
    json!({"event":"append","message":{"role":"toolResult","toolCallId":"previous","toolName":"tic_tac_toe","content":[],"details":state,"isError":false,"timestamp":0}})
}
fn factory() -> pi_coding_agent::core::extensions::ExtensionFactory {
    Arc::new(|api| {
        let result = example::tic_tac_toe_extension(api);
        Box::pin(async move { result })
    })
}

use extension_support as scheduler;

#[tokio::test(start_paused = true)]
async fn sibling_moves_finish_before_play_through_real_agent_scheduler() {
    use pi_agent_core::agent::{AgentContext, AgentEvent, AgentLoopConfig, AgentMessage, agent_loop};
    use pi_coding_agent::core::extensions::*;
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_str().unwrap();
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        factory(),
        &JsString::from(cwd),
        scheduler::event_bus(),
        runtime.clone(),
        &JsString::from("tic-tac-toe"),
    )
    .await
    .unwrap();
    let model_registry = pi_coding_agent::core::model_registry::ModelRegistry::in_memory(
        pi_coding_agent::core::auth_storage::AuthStorage::in_memory(serde_json::Map::new()),
    )
    .unwrap();
    let core_session = scheduler::session_manager(cwd);
    let mut runner = ExtensionRunner::new(
        vec![extension],
        runtime,
        cwd,
        core_session.clone(),
        Arc::new(model_registry),
        None,
    );
    scheduler::bind(&mut runner);
    let initial = details(["X  ", "   ", "   "], "playing", "O", 0, 0);
    core_session
        .lock()
        .unwrap()
        .append_message(serde_json::from_value(restored(initial)["message"].clone()).unwrap())
        .unwrap();
    runner
        .emit(&mut ExtensionEvent::SessionStart(SessionStartEvent {
            reason: SessionStartReason::Startup,
            previous_session_file: None,
        }))
        .await;
    let tool = pi_coding_agent::core::extensions::wrapper::wrap_definition_tool(
        runner.get_tool_definition("tic_tac_toe").unwrap(),
        &runner,
    );
    let stream_fn = scripted_sibling_moves();
    let model = serde_json::from_value(json!({"id":"fixture","name":"Fixture","api":"openai-responses","provider":"fixture","baseUrl":"https://invalid.test","reasoning":false,"input":["text"],"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":8192,"maxTokens":1024})).unwrap();
    let mut config = AgentLoopConfig::new(
        model,
        Arc::new(|messages| Box::pin(async move { pi_agent_core::harness::messages::convert_to_llm(&messages) })),
    );
    config.tool_execution = pi_agent_core::harness::ToolExecutionMode::Parallel;
    let started = tokio::time::Instant::now();
    let mut stream = agent_loop(
        vec![
            serde_json::from_value(json!({"role":"user","content":"move down, right, then play","timestamp":0}))
                .unwrap(),
        ],
        AgentContext {
            system_prompt: JsString::default(),
            messages: vec![],
            tools: Some(vec![tool]),
        },
        config,
        None,
        Some(stream_fn),
    );
    let mut results = Vec::new();
    while let Some(event) = stream.next().await {
        if let AgentEvent::MessageEnd {
            message: AgentMessage::ToolResult(result),
        } = event.unwrap()
        {
            assert!(!result.is_error, "{}: {:?}", result.tool_call_id, result.content);
            results.push(result);
        }
    }
    assert_eq!(results.len(), 3);
    assert_eq!(
        results.iter().map(|r| r.tool_call_id.as_str()).collect::<Vec<_>>(),
        ["0", "1", "2"]
    );
    assert!(started.elapsed() >= std::time::Duration::from_millis(600));
    assert_scheduled_move_results(&results);
}

fn assert_scheduled_move_results(results: &[pi_ai::types::ToolResultMessage]) {
    let final_state = results[2].details.as_ref().unwrap();
    assert_eq!(
        final_state["board"],
        pi_js_compat::js_json!([["X", " ", " "], [" ", "O", " "], [" ", " ", " "]])
    );
    assert_eq!(
        results[0].details.as_ref().unwrap()["agentCursorRow"],
        pi_js_compat::js_json!(1)
    );
    assert_eq!(
        results[0].details.as_ref().unwrap()["agentCursorCol"],
        pi_js_compat::js_json!(0)
    );
    assert_eq!(
        results[1].details.as_ref().unwrap()["agentCursorRow"],
        pi_js_compat::js_json!(1)
    );
    assert_eq!(
        results[1].details.as_ref().unwrap()["agentCursorCol"],
        pi_js_compat::js_json!(1)
    );
    assert_eq!(final_state["agentCursorRow"], pi_js_compat::js_json!(0));
    assert_eq!(final_state["agentCursorCol"], pi_js_compat::js_json!(0));
    assert_eq!(final_state["currentTurn"], pi_js_compat::js_json!("X"));
}

fn scripted_sibling_moves() -> pi_agent_core::agent::StreamFn {
    use pi_agent_core::agent::StreamFn;
    use pi_ai::types::{AssistantContent, AssistantMessage, AssistantMessageEvent, DoneReason, StopReason, ToolCall};
    use pi_ai::utils::event_stream::create_assistant_message_event_stream;
    let mut turn = AssistantMessage::empty("openai-responses", "fixture", "fixture", 0.0);
    turn.stop_reason = StopReason::ToolUse;
    turn.content = ["move_down", "move_right", "play"]
        .into_iter()
        .enumerate()
        .map(|(index, action)| {
            AssistantContent::ToolCall(ToolCall::new(
                index.to_string(),
                "tic_tac_toe",
                (json!({"action":action}).as_object().unwrap().clone())
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
            ))
        })
        .collect();
    let turn = Arc::new(std::sync::Mutex::new(Some(turn)));
    let stream_fn: StreamFn = Arc::new(move |_, _, _| {
        let turn = turn.lock().unwrap().take();
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            let (reason, message) = match turn {
                Some(turn) => (DoneReason::ToolUse, turn),
                None => (
                    DoneReason::Stop,
                    AssistantMessage::empty("openai-responses", "fixture", "fixture", 0.0),
                ),
            };
            sender.push(AssistantMessageEvent::Done { reason, message });
            Ok(stream)
        })
    });
    stream_fn
}

// Shared support is compiled once per integration target.
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
#[path = "support/ui_thread.rs"]
pub mod shared_ui_thread;
