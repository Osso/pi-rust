pub use crate::shared_agent_support as support;

use pi_js_compat::js_json::JsString;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::{
    Agent, AgentEvent, AgentListener, AgentMessage, AgentOptions, AgentTool, AgentToolResult, ContinueOptions,
    PromptInput,
};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{AssistantContent, AssistantMessage, AssistantMessageEvent, StopReason, TextContent, UserContent};
use pi_ai::utils::event_stream::create_assistant_message_event_stream;
use pi_js_compat::abort::AbortSignal;
use serde_json::json;
use support::*;

fn message_listener(events: Arc<Mutex<Vec<AgentEvent>>>) -> AgentListener {
    Arc::new(move |event, _signal| {
        let events = Arc::clone(&events);
        Box::pin(async move {
            events.lock().unwrap().push(event);
            Ok(())
        })
    })
}

fn user_message(text: &str) -> AgentMessage {
    AgentMessage::User(user(text))
}

fn user_block_message(text: &str) -> AgentMessage {
    AgentMessage::User(user_block(text))
}

async fn aborting_agent() -> Agent {
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(|_model, _context, options| {
        let signal = options.stream.request.signal;
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Start {
                partial: AssistantMessage::empty("openai-responses", "openai", "mock", 1000.0),
            });
            tokio::spawn(async move {
                loop {
                    if signal.as_ref().is_some_and(pi_js_compat::abort::AbortSignal::aborted) {
                        sender.push(AssistantMessageEvent::Error {
                            reason: pi_ai::types::ErrorReason::Aborted,
                            error: text_assistant("Aborted"),
                        });
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            });
            Ok(stream)
        })
    });
    Agent::new(AgentOptions {
        stream_fn: Some(stream_fn),
        ..Default::default()
    })
    .unwrap()
}

#[path = "agent/part_1.rs"]
mod part_1;

#[path = "agent/part_2.rs"]
mod part_2;

#[path = "agent/part_3.rs"]
mod part_3;
