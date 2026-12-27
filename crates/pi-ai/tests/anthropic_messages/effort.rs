//! A changed effort level goes into the messages, so the cached prefix stays the same.
use super::*;

const BETA: &str = "mid-conversation-output-config-2026-07-01";

struct Exchange {
    body: Value,
    headers: Value,
    reply: Value,
}

impl Exchange {
    /// The messages without cache markers, which move with each request.
    fn messages(&self) -> Vec<Value> {
        let mut messages = self.body["messages"].as_array().unwrap().clone();
        for message in &mut messages {
            for block in message["content"].as_array_mut().into_iter().flatten() {
                block.as_object_mut().unwrap().remove("cache_control");
            }
            if let [block] = message["content"].as_array().map_or(&[][..], Vec::as_slice)
                && message["role"] == "user"
                && block["type"] == "text"
            {
                message["content"] = block["text"].clone();
            }
        }
        messages
    }

    fn has_beta(&self) -> bool {
        self.headers["anthropic-beta"]
            .as_str()
            .is_some_and(|value| value.contains(BETA))
    }
}

async fn send(supported: bool, history: &[Value], effort: &str) -> Exchange {
    let compat = json!({"forceAdaptiveThinking": true, "supportsPerMessageEffort": supported});
    let options = json!({"apiKey": "test-key", "thinkingEnabled": true, "effort": effort});
    let script = vec![sse_response(sse(&minimal_events(None)))];
    let model = model("vendor", "opus", Some(compat));
    let (_, reply, requests) = run_stream(model, context(json!(history), None, None), options, script, None).await;
    Exchange {
        body: serde_json::from_str(requests[0]["body"].as_str().unwrap()).unwrap(),
        headers: requests[0]["headers"].clone(),
        reply,
    }
}

fn effort_change(effort: &str) -> Value {
    json!({"role": "system", "content": [], "output_config": {"effort": effort}})
}

#[tokio::test]
async fn an_effort_change_extends_the_previous_request_and_stays_in_place() {
    let mut history = vec![user(json!("one"))];
    let first = send(true, &history, "high").await;
    assert!(!first.has_beta());

    history.extend([first.reply.clone(), user(json!("two"))]);
    let changed = send(true, &history, "low").await;
    assert_eq!(changed.body["output_config"], json!({"effort": "high"}));
    let messages = changed.messages();
    assert_eq!(messages[..1], first.messages()[..]);
    assert_eq!(
        messages[2..],
        [effort_change("low"), json!({"role": "user", "content": "two"})]
    );
    assert!(changed.has_beta());
    assert_eq!(
        changed.reply["requestHashes"]["settings"],
        first.reply["requestHashes"]["settings"]
    );

    // The history is read back from the stored replies, as after a restart.
    history.extend([changed.reply.clone(), user(json!("three"))]);
    let unchanged = send(true, &history, "low").await;
    assert_eq!(unchanged.messages()[..messages.len()], messages[..]);
    assert_eq!(unchanged.messages().len(), messages.len() + 2);

    history.extend([unchanged.reply.clone(), user(json!("four"))]);
    let back = send(true, &history, "high").await;
    assert_eq!(back.body["output_config"], json!({"effort": "high"}));
    assert_eq!(back.messages()[messages.len() + 2..][1], effort_change("high"));
    assert!(back.reply["requestHashes"].get("unchangedMessages").is_none());
}

#[tokio::test]
async fn a_change_during_a_tool_loop_starts_at_the_next_user_input() {
    let mut history = vec![user(json!("one"))];
    let mut reply = send(true, &history, "high").await.reply;
    reply["content"] = json!([{"type": "toolCall", "id": "call_1", "name": "read", "arguments": {}}]);
    reply["stopReason"] = json!("toolUse");
    let result = json!({
        "role": "toolResult", "toolCallId": "call_1", "toolName": "read",
        "content": [{"type": "text", "text": "ok"}], "isError": false, "timestamp": 1
    });
    history.extend([reply, result]);

    let in_loop = send(true, &history, "low").await;
    assert_eq!(in_loop.body["output_config"], json!({"effort": "high"}));
    assert!(!in_loop.has_beta());
    assert_eq!(in_loop.reply["requestHashes"]["effort"], "high");

    history.extend([in_loop.reply.clone(), user(json!("two"))]);
    let next = send(true, &history, "low").await.messages();
    assert_eq!(next[..3], in_loop.messages()[..]);
    assert_eq!(next[4], effort_change("low"));
}

#[tokio::test]
async fn without_an_earlier_reply_the_selected_effort_is_the_top_level_value() {
    // The context after a compaction that kept no reply.
    let history = [user(json!("summary")), user(json!("next"))];
    let request = send(true, &history, "low").await;
    assert_eq!(request.body["output_config"], json!({"effort": "low"}));
    assert_eq!(request.messages().len(), 2);
    assert!(!request.has_beta());
}

#[tokio::test]
async fn a_model_without_support_gets_the_changed_top_level_value() {
    let first = send(false, &[user(json!("one"))], "high").await;
    let history = [user(json!("one")), first.reply, user(json!("two"))];
    let changed = send(false, &history, "low").await;
    assert_eq!(changed.body["output_config"], json!({"effort": "low"}));
    assert_eq!(changed.messages().len(), 3);
    assert!(!changed.has_beta());
}

#[tokio::test]
async fn disabled_thinking_sends_no_effort_message() {
    let first = send(true, &[user(json!("one"))], "high").await;
    let second_history = [user(json!("one")), first.reply.clone(), user(json!("two"))];
    let second = send(true, &second_history, "low").await;
    let mut history = second_history.to_vec();
    history.extend([second.reply, user(json!("three"))]);
    let compat = json!({"forceAdaptiveThinking": true, "supportsPerMessageEffort": true});
    let options = json!({"apiKey": "test-key", "thinkingEnabled": false});
    let script = vec![sse_response(sse(&minimal_events(None)))];
    let model = model("vendor", "opus", Some(compat));
    let (_, _, requests) = run_stream(model, context(json!(history), None, None), options, script, None).await;
    let body = requests[0]["body"].as_str().unwrap();
    assert!(!body.contains("output_config"), "{body}");
}

#[tokio::test]
async fn a_changed_first_message_keeps_a_constant_opening_when_the_proxy_moves_the_system_prompt() {
    let messages_for = async |moves: bool, first: &str| {
        let compat = json!({
            "forceAdaptiveThinking": true, "supportsPerMessageEffort": true,
            "movesSystemPromptAfterFirstUser": moves
        });
        let options = json!({"apiKey": "test-key", "thinkingEnabled": true, "effort": "high"});
        let script = vec![sse_response(sse(&minimal_events(None)))];
        let history = json!([user(json!(first))]);
        let (_, reply, requests) = run_stream(
            model("vendor", "opus", Some(compat)),
            context(history, None, None),
            options,
            script,
            None,
        )
        .await;
        let exchange = Exchange {
            body: serde_json::from_str(requests[0]["body"].as_str().unwrap()).unwrap(),
            headers: requests[0]["headers"].clone(),
            reply,
        };
        exchange.messages()
    };
    let before = messages_for(true, "first request").await;
    let after_compaction = messages_for(true, "summary").await;
    assert_eq!(before.len(), 3);
    assert_eq!(before[..2], after_compaction[..2]);
    assert_eq!(before[0]["role"], "user");
    assert_eq!(before[1]["role"], "assistant");
    assert_eq!(after_compaction[2], json!({"role": "user", "content": "summary"}));
    assert_eq!(
        messages_for(false, "summary").await,
        [json!({"role": "user", "content": "summary"})]
    );
}
