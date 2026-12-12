pub use crate::shared_agent_support as support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::{
    AfterToolCallResult, AgentContext, AgentEvent, AgentEventSink, AgentLoopConfig, AgentMessage, AgentToolResult,
};
use pi_agent_core::agent::{agent_loop, agent_loop_continue, run_agent_loop};
use pi_agent_core::harness::BeforeToolCallResult;
use pi_agent_core::harness::{ThinkingLevel, ToolExecutionMode};
use pi_ai::types::{
    AssistantContent, AssistantMessageEvent, StopReason, TextContent, TextOrImageContent, ToolCallExecution,
    UserContent,
};
use pi_ai::utils::event_stream::create_assistant_message_event_stream;
use pi_js_compat::{
    abort::AbortController,
    js_json as json,
    js_json::{JsString, JsValue},
};
use support::*;

fn context(messages: Vec<AgentMessage>, tools: Vec<Arc<dyn pi_agent_core::agent::AgentTool>>) -> AgentContext {
    AgentContext {
        system_prompt: JsString::default(),
        messages,
        tools: Some(tools),
    }
}

async fn collect_events_allowing_failure(
    mut stream: pi_ai::utils::event_stream::EventStream<AgentEvent, Vec<AgentMessage>>,
) -> (Vec<AgentEvent>, Option<JsString>) {
    let mut events = Vec::new();
    let mut failure = None;
    while let Some(event) = stream.next().await {
        match event {
            Ok(event) => events.push(event),
            Err(error) => failure = Some(error.message().to_owned()),
        }
    }
    (events, failure)
}

fn fixture_string(value: &JsValue) -> String {
    value
        .as_string()
        .expect("string fixture")
        .to_utf8()
        .expect("scalar fixture")
}

fn config() -> AgentLoopConfig {
    AgentLoopConfig::new(model(), identity_convert())
}

fn agent_message(message: pi_ai::types::UserMessage) -> AgentMessage {
    AgentMessage::User(message)
}

fn echo_tool_with_mode(execution_mode: Option<ToolExecutionMode>) -> TestTool {
    let mut tool = TestTool::new("echo", |_id, params| {
        text_result(format!("echoed: {}", fixture_string(&params["value"])))
    });
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    tool.execution_mode = execution_mode;
    tool
}

fn register_stop_test_queue_polls(
    cfg: &mut AgentLoopConfig,
    steering_polls: &Arc<AtomicUsize>,
    follow_up_polls: &Arc<AtomicUsize>,
) {
    cfg.get_steering_messages = {
        let steering_polls = Arc::clone(steering_polls);
        Some(Arc::new(move || {
            let steering_polls = Arc::clone(&steering_polls);
            Box::pin(async move {
                steering_polls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            })
        }))
    };
    cfg.get_follow_up_messages = {
        let follow_up_polls = Arc::clone(follow_up_polls);
        Some(Arc::new(move || {
            let follow_up_polls = Arc::clone(&follow_up_polls);
            Box::pin(async move {
                follow_up_polls.fetch_add(1, Ordering::SeqCst);
                Ok(vec![agent_message(user("follow up should stay queued"))])
            })
        }))
    };
}

fn stop_test_stream(llm_calls: &Arc<AtomicUsize>) -> pi_agent_core::agent::StreamFn {
    let llm_calls = Arc::clone(llm_calls);
    Arc::new(move |_model, _context, _options| {
        let call = llm_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            let message = if call == 0 {
                tool_use(vec![AssistantContent::ToolCall(tool_call(
                    "tool-1",
                    "echo",
                    json!({"value": "hello"}),
                ))])
            } else {
                text_assistant("should not run")
            };
            let reason = if call == 0 {
                pi_ai::types::DoneReason::ToolUse
            } else {
                pi_ai::types::DoneReason::Stop
            };
            sender.push(AssistantMessageEvent::Done { reason, message });
            Ok(stream)
        })
    })
}

const TOOL_RESULT_CAP_PREFIX: &str = "[tool output truncated: max 11264 bytes / 2010 lines]\n";

async fn tool_result_for(text: String, details: Option<JsValue>) -> pi_ai::types::ToolResultMessage {
    let tool = TestTool::new("big", move |_id, _params| AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(text.clone()))],
        details: details.clone(),
        is_error: None,
        terminate: None,
    });
    let stream = agent_loop(
        vec![agent_message(user("run"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(scripted_stream_fn(vec![
            Script::message(tool_use(vec![AssistantContent::ToolCall(tool_call(
                "call-1",
                "big",
                json!({"value": "x"}),
            ))])),
            Script::message(text_assistant("done")),
        ])),
    );
    let (_events, result) = collect_events(stream).await;
    result
        .unwrap()
        .into_iter()
        .find_map(|message| match message {
            AgentMessage::ToolResult(result) => Some(result),
            _ => None,
        })
        .expect("loop must produce a tool result")
}

fn tool_result_text(result: &pi_ai::types::ToolResultMessage) -> JsString {
    JsString::join(
        result.content.iter().map(|part| match part {
            TextOrImageContent::Text(text) => &text.text,
            TextOrImageContent::Image(_) => panic!("expected text content"),
        }),
        "",
    )
}

fn aborted_batch_result_texts(events: &[AgentEvent]) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::MessageEnd {
                message: AgentMessage::ToolResult(result),
            } => Some((
                result.tool_call_id.clone(),
                result
                    .content
                    .iter()
                    .filter_map(|content| match content {
                        TextOrImageContent::Text(text) => Some(text.text.to_utf8().unwrap()),
                        TextOrImageContent::Image(_) => None,
                    })
                    .collect::<String>(),
            )),
            _ => None,
        })
        .collect()
}

fn tool_event_ids(events: &[AgentEvent], is_start: bool) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match (is_start, event) {
            (true, AgentEvent::ToolExecutionStart { tool_call_id, .. })
            | (false, AgentEvent::ToolExecutionEnd { tool_call_id, .. }) => Some(tool_call_id.clone()),
            _ => None,
        })
        .collect()
}

#[cfg(target_os = "linux")]
#[path = "agent_loop/parallel_memory.rs"]
mod parallel_memory;

#[path = "agent_loop/part_1.rs"]
mod part_1;

#[path = "agent_loop/part_2.rs"]
mod part_2;

#[path = "agent_loop/part_3.rs"]
mod part_3;

#[path = "agent_loop/part_4.rs"]
mod part_4;
