//! Request hashes name the part of a request that changed since the previous one.
use super::*;

/// The assistant message for a request with `messages`, as the session stores it.
async fn reply_to(messages: &[Value], system: &str, tool: &str, reasoning: Option<&str>) -> Value {
    let tools = json!([{"name": tool, "description": "d", "parameters": {"type": "object", "properties": {}}}]);
    let context = context(json!(messages), Some(system), Some(tools));
    let mut options = api_key();
    if let Some(effort) = reasoning {
        options["thinkingEnabled"] = json!(true);
        options["thinkingBudgetTokens"] = json!(effort.len() * 1024);
    }
    let script = vec![sse_response(sse(&minimal_events(None)))];
    run_stream(model("anthropic", "claude-test", None), context, options, script, None)
        .await
        .1
}

/// Three requests of one session: two exchanges, then a third user message.
async fn conversation() -> Vec<Value> {
    let mut messages = vec![user(json!("one"))];
    for text in ["two", "three"] {
        let reply = reply_to(&messages, "system", "read", None).await;
        messages.extend([reply, user(json!(text))]);
    }
    messages
}

#[tokio::test]
async fn an_extended_conversation_has_unchanged_hashes() {
    let messages = conversation().await;
    let hashes = reply_to(&messages, "system", "read", None).await["requestHashes"].clone();
    assert!(hashes.get("unchangedMessages").is_none(), "{hashes}");
    let previous = &messages[3]["requestHashes"];
    for part in ["settings", "tools", "system"] {
        assert_eq!(hashes[part], previous[part], "{part}");
        assert_eq!(hashes[part].as_str().unwrap().len(), 16);
    }
    assert_ne!(hashes["messages"], previous["messages"]);
}

#[tokio::test]
async fn a_changed_earlier_message_is_located() {
    let mut messages = conversation().await;
    messages[2] = user(json!("changed"));
    let hashes = reply_to(&messages, "system", "read", None).await["requestHashes"].clone();
    assert_eq!(
        hashes["unchangedMessages"], 1,
        "only the message before the first reply is known to be equal"
    );
    messages[0] = user(json!("changed"));
    let hashes = reply_to(&messages, "system", "read", None).await["requestHashes"].clone();
    assert_eq!(hashes["unchangedMessages"], 0);
}

#[tokio::test]
async fn each_changed_part_changes_only_its_own_hash() {
    let messages = conversation().await;
    let base = reply_to(&messages, "system", "read", None).await["requestHashes"].clone();
    for (part, changed) in [
        ("system", reply_to(&messages, "new system", "read", None).await),
        ("tools", reply_to(&messages, "system", "write", None).await),
        ("settings", reply_to(&messages, "system", "read", Some("high")).await),
    ] {
        for (name, hash) in base.as_object().unwrap() {
            assert_eq!(
                changed["requestHashes"][name] == *hash,
                name != part,
                "{part} changed, {name} compared"
            );
        }
    }
}
