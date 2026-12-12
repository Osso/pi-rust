pub use crate::shared_agent_support as support;

use pi_js_compat::js_json::JsValue;
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::{Agent, AgentMessage, AgentOptions, ContinueOptions};
use pi_ai::types::{AssistantContent, TextContent, TextOrImageContent, ToolResultMessage, ToolResultRole, UserContent};
use pi_ai::utils::event_stream::create_assistant_message_event_stream;
use serde_json::json;
use support::*;

#[tokio::test]
async fn processes_agent_end_follow_up_before_continuing_terminal_tool_result_tail() {
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let requests_hook = Arc::clone(&requests);
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(Arc::new(move |_model, context, _options| {
            requests_hook
                .lock()
                .unwrap()
                .push(serde_json::to_string(&context.messages).unwrap());
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(pi_ai::types::AssistantMessageEvent::Done {
                    reason: pi_ai::types::DoneReason::Stop,
                    message: text_assistant("Processed"),
                });
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();

    let mut end_turn = text_assistant("");
    end_turn.content = vec![AssistantContent::ToolCall(tool_call(
        "end-1",
        "end_turn",
        json!({"reason": "Finished work"}),
    ))];
    end_turn.stop_reason = pi_ai::types::StopReason::ToolUse;

    agent.set_messages(vec![
        AgentMessage::User(user_block("Initial")),
        AgentMessage::Assistant(Box::new(end_turn)),
        AgentMessage::ToolResult(ToolResultMessage {
            role: ToolResultRole::Tag,
            tool_call_id: "end-1".to_owned(),
            tool_name: "end_turn".to_owned(),
            content: vec![TextOrImageContent::Text(TextContent::new("Turn ended: Finished work"))],
            details: Some(JsValue::from(json!({"reason": "Finished work"}))),
            is_error: false,
            timestamp: 1000.0,
        }),
    ]);
    agent.follow_up(AgentMessage::User(user_block("Queued follow-up")));

    agent
        .continue_run(ContinueOptions {
            process_queued_messages_first: true,
            ..Default::default()
        })
        .await
        .unwrap();

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("Queued follow-up"));
    let last = agent.messages().last().cloned().unwrap();
    assert_eq!(last.role(), "assistant");
    let queued = agent.messages().iter().any(|message| match message {
        AgentMessage::User(user) => match &user.content {
            UserContent::Text(text) => text == "Queued follow-up",
            UserContent::Blocks(blocks) => blocks.iter().any(|block| {
                matches!(
                    block,
                    TextOrImageContent::Text(text) if text.text == "Queued follow-up"
                )
            }),
        },
        _ => false,
    });
    assert!(queued);
}

#[tokio::test]
async fn continues_an_empty_transcript_from_queued_steering() {
    let requests = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let requests_hook = Arc::clone(&requests);
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(Arc::new(move |_model, context, _options| {
            requests_hook
                .lock()
                .unwrap()
                .push(serde_json::to_value(context.messages).unwrap());
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(pi_ai::types::AssistantMessageEvent::Done {
                    reason: pi_ai::types::DoneReason::Stop,
                    message: text_assistant("Processed"),
                });
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();
    agent.steer(AgentMessage::User(user("Idle steering")));

    agent
        .continue_run(ContinueOptions {
            process_queued_messages_first: true,
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(requests.lock().unwrap().len(), 1);
    assert_eq!(requests.lock().unwrap()[0][0]["content"], "Idle steering");
    assert_eq!(
        agent.messages().iter().map(AgentMessage::role).collect::<Vec<_>>(),
        vec!["user", "assistant"]
    );
}

#[tokio::test]
async fn clear_all_queues_returns_steering_then_follow_up_messages() {
    let agent = Agent::new(AgentOptions::default()).unwrap();
    let steering = AgentMessage::User(user_block("steering"));
    let follow_up = AgentMessage::User(user_block("follow-up"));
    agent.steer(steering.clone());
    agent.follow_up(follow_up.clone());

    assert_eq!(agent.clear_all_queues(), vec![steering, follow_up]);
    assert!(!agent.has_queued_messages());
}

type CapturedAgentRequests = Arc<Mutex<Vec<pi_ai::types::Context>>>;
type ExecutedToolValues = Arc<Mutex<Vec<String>>>;

fn restored_echo_agent() -> (Agent, CapturedAgentRequests, ExecutedToolValues) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_hook = Arc::clone(&requests);
    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let executed_hook = Arc::clone(&executed);
    let tool = TestTool::new("echo", move |_id, params| {
        let value = params["value"].as_string().unwrap().to_utf8().unwrap();
        executed_hook.lock().unwrap().push(value.clone());
        text_result(format!("echoed: {value}"))
    });
    let agent = Agent::new(AgentOptions {
        initial_state: Some(pi_agent_core::agent::AgentInitialState {
            tools: Some(vec![Arc::new(tool)]),
            ..Default::default()
        }),
        stream_fn: Some(Arc::new(move |_model, context, _options| {
            requests_hook.lock().unwrap().push(context);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(pi_ai::types::AssistantMessageEvent::Done {
                    reason: pi_ai::types::DoneReason::Stop,
                    message: text_assistant("Reported"),
                });
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();
    (agent, requests, executed)
}

#[test]
fn pending_calls_keep_assistant_order_after_out_of_order_results() {
    let (agent, _, _) = restored_echo_agent();
    let call = |id: &str| tool_call(id, "echo", json!({"value": id}));
    let batch = tool_use(
        ["z", "a", "b", "c"]
            .into_iter()
            .map(|id| AssistantContent::ToolCall(call(id)))
            .collect(),
    );
    let saved = |id: &str| {
        AgentMessage::ToolResult(ToolResultMessage {
            role: ToolResultRole::Tag,
            tool_call_id: id.to_owned(),
            tool_name: "echo".into(),
            content: vec![TextOrImageContent::Text(TextContent::new(id))],
            details: None,
            is_error: false,
            timestamp: 1000.0,
        })
    };
    agent.set_messages(vec![AgentMessage::Assistant(Box::new(batch)), saved("c"), saved("a")]);
    assert_eq!(agent.restored_pending_tool_calls(), vec![call("z"), call("b")]);
    agent.append_message(saved("b"));
    agent.append_message(saved("z"));
    assert!(agent.restored_pending_tool_calls().is_empty());
}

fn restored_echo_messages() -> Vec<AgentMessage> {
    vec![
        AgentMessage::User(user_block("Echo this")),
        AgentMessage::Assistant(Box::new(tool_use(vec![AssistantContent::ToolCall(tool_call(
            "call-1",
            "echo",
            pi_js_compat::js_json!({"value": "restored"}),
        ))]))),
    ]
}

fn request_roles(context: &pi_ai::types::Context) -> Vec<String> {
    serde_json::to_value(&context.messages)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["role"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn runs_restored_tools_before_queued_steering() {
    for process_queued_messages_first in [false, true] {
        let (agent, requests, executed) = restored_echo_agent();
        agent.set_messages(restored_echo_messages());
        agent.steer(AgentMessage::User(user_block("Also report the result")));

        agent
            .continue_run(ContinueOptions {
                process_queued_messages_first,
                ..Default::default()
            })
            .await
            .unwrap();

        assert_eq!(*executed.lock().unwrap(), vec!["restored"]);
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            request_roles(&requests[0]),
            vec!["user", "assistant", "toolResult", "user"]
        );
        let messages = serde_json::to_value(&requests[0].messages).unwrap();
        assert_eq!(messages[3]["content"][0]["text"], "Also report the result");
    }
}

#[tokio::test]
async fn delivers_start_messages_together_after_restored_tools() {
    let (agent, requests, executed) = restored_echo_agent();
    agent.set_messages(restored_echo_messages());

    agent
        .continue_run(ContinueOptions {
            start_messages: vec![
                AgentMessage::User(user_block("hook A")),
                AgentMessage::User(user_block("hook B")),
            ],
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(*executed.lock().unwrap(), vec!["restored"]);
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        request_roles(&requests[0]),
        vec!["user", "assistant", "toolResult", "user", "user"]
    );
    let messages = serde_json::to_value(&requests[0].messages).unwrap();
    assert_eq!(messages[3]["content"][0]["text"], "hook A");
    assert_eq!(messages[4]["content"][0]["text"], "hook B");
}

#[tokio::test]
async fn removes_start_message_batch_when_restored_tool_terminates() {
    let executed = Arc::new(Mutex::new(0usize));
    let executed_hook = Arc::clone(&executed);
    let tool = TestTool::new("end_turn", move |_id, _params| {
        *executed_hook.lock().unwrap() += 1;
        pi_agent_core::agent::AgentToolResult {
            terminate: Some(true),
            ..text_result("done")
        }
    });
    let requests = Arc::new(Mutex::new(Vec::<pi_ai::types::Context>::new()));
    let requests_hook = Arc::clone(&requests);
    let agent = Agent::new(AgentOptions {
        initial_state: Some(pi_agent_core::agent::AgentInitialState {
            tools: Some(vec![Arc::new(tool)]),
            ..Default::default()
        }),
        stream_fn: Some(Arc::new(move |_model, context, _options| {
            requests_hook.lock().unwrap().push(context);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(pi_ai::types::AssistantMessageEvent::Done {
                    reason: pi_ai::types::DoneReason::Stop,
                    message: text_assistant("unexpected"),
                });
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();
    agent.set_messages(vec![
        AgentMessage::User(user_block("End the task")),
        AgentMessage::Assistant(Box::new(tool_use(vec![AssistantContent::ToolCall(tool_call(
            "end-call",
            "end_turn",
            pi_js_compat::js_json!({"value": "finish"}),
        ))]))),
    ]);

    agent
        .continue_run(ContinueOptions {
            start_messages: vec![AgentMessage::User(user_block("do not send"))],
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(*executed.lock().unwrap(), 1);
    assert!(requests.lock().unwrap().is_empty());
    assert!(!agent.has_queued_messages());
}

#[test]
fn clear_individual_queues_returns_removed_messages() {
    let agent = Agent::new(AgentOptions::default()).unwrap();
    let steering = vec![
        AgentMessage::User(user_block("steer A")),
        AgentMessage::User(user_block("steer B")),
    ];
    let follow_up = AgentMessage::User(user_block("follow-up"));
    for message in &steering {
        agent.steer(message.clone());
    }
    agent.follow_up(follow_up.clone());

    assert_eq!(agent.clear_steering_queue(), steering);
    assert_eq!(agent.clear_follow_up_queue(), vec![follow_up]);
    assert!(!agent.has_queued_messages());
}
