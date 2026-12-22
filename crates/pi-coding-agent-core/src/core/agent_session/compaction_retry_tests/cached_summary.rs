//! Cache-driven summaries continue the request of the last turn.

use super::*;
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{Context, StopReason};

type Requests = Arc<Mutex<Vec<(Context, SimpleStreamOptions)>>>;

/// Answers every request with 150,000 context tokens and records what it received.
fn recording_stream(requests: &Requests, reply: &'static str) -> StreamFn {
    let requests = Arc::clone(requests);
    Arc::new(move |model, context, options| {
        lock(&requests).push((context, options));
        let mut message = faux_assistant_message(reply, FauxAssistantMessageOptions::default());
        message.api = model.api.clone();
        message.provider = model.provider.clone();
        message.model = model.id.clone();
        message.timestamp = pi_js_compat::date::js_now_millis();
        message.stop_reason = StopReason::Stop;
        message.usage.input = 150_000.0;
        message.usage.total_tokens = 150_000.0;
        Box::pin(async move { Ok(response_stream(message)) })
    })
}

fn json(value: impl serde::Serialize) -> serde_json::Value {
    serde_json::to_value(value).expect("serializable request part")
}

#[tokio::test]
async fn idle_summary_extends_the_request_of_the_last_turn() {
    let (session, _directory) = create_compaction_retry_session().await;
    let mut model = session.model();
    model.context_window = 1_000_000.0;
    session.set_model(model).await.expect("large context model");
    session.agent().set_tools(vec![crate::core::tools::ls::create_ls_tool(
        "/",
        crate::core::tools::ls::LsToolOptions::default(),
    )]);
    let requests = Requests::default();
    session.agent().set_stream_fn(recording_stream(&requests, "reply"));
    session
        .prompt("last question", PromptOptions::default())
        .await
        .expect("last turn");
    session
        .run_auto_compaction("idle", false, false)
        .await
        .expect("idle compaction");

    let requests = lock(&requests).clone();
    let [(turn, turn_options), (summary, summary_options)] = requests.as_slice() else {
        panic!("expected one turn and one summary, got {}", requests.len());
    };
    assert_eq!(summary.system_prompt, turn.system_prompt);
    assert_eq!(json(&summary.tools), json(&turn.tools));
    assert_eq!(turn.tools.as_ref().map(Vec::len), Some(1));
    let sent = turn.messages.len();
    assert_eq!(json(&summary.messages[..sent]), json(&turn.messages));
    // Only the reply of that turn and the instruction follow the shared prefix.
    assert_eq!(summary.messages.len(), sent + 2);
    assert!(json(&summary.messages[sent]).to_string().contains("reply"));
    let instruction = json(&summary.messages[sent + 1]).to_string();
    assert!(instruction.contains("context checkpoint summary"));
    // The model must not record this request as a user decision to stop work.
    assert!(instruction.contains("automatic request from the Pi runtime, not from the user"));
    assert!(instruction.contains("work continues"));
    assert!(!instruction.to_lowercase().contains("pause the work"), "{instruction}");
    assert_eq!(summary_options.reasoning, turn_options.reasoning);
    assert_eq!(summary_options.thinking_budgets, turn_options.thinking_budgets);
    assert_eq!(summary_options.stream.max_tokens, turn_options.stream.max_tokens);
    assert_eq!(summary_options.stream.session_id, turn_options.stream.session_id);
    assert_eq!(
        summary_options.stream.cache_retention,
        turn_options.stream.cache_retention
    );
    assert_eq!(json(&summary_options.stream.extra), json(&turn_options.stream.extra));
    session.dispose();
}

#[tokio::test]
async fn a_cached_summary_runs_no_tool_and_adds_only_its_compaction_entry() {
    for calls_tool in [false, true] {
        let (session, directory) = create_compaction_retry_session().await;
        let mut model = session.model();
        model.context_window = 1_000_000.0;
        session.set_model(model).await.expect("large context model");
        session
            .agent()
            .set_tools(vec![crate::core::tools::write::create_write_tool(
                directory.path().to_str().expect("UTF-8 directory"),
                crate::core::tools::write::WriteToolOptions::default(),
            )]);
        let requests = Requests::default();
        session.agent().set_stream_fn(recording_stream(&requests, "reply"));
        session
            .prompt("last question", PromptOptions::default())
            .await
            .expect("last turn");
        let entries = lock(&session.inner.session_manager).get_entries();
        let messages = json(session.agent().state().messages);

        let summary_requests = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&summary_requests);
        session.agent().set_stream_fn(Arc::new(move |model, _, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            let mut reply = faux_assistant_message("summary", FauxAssistantMessageOptions::default());
            reply.api = model.api.clone();
            reply.provider = model.provider.clone();
            reply.model = model.id.clone();
            reply.stop_reason = StopReason::Stop;
            if calls_tool {
                let arguments = pi_js_compat::js_json!({"path": "from-summary.txt", "content": "ran"});
                let arguments = arguments.into_object().expect("tool arguments");
                reply
                    .content
                    .push(pi_ai::providers::faux::faux_tool_call("write", arguments, None));
                reply.stop_reason = StopReason::ToolUse;
            }
            Box::pin(async move { Ok(response_stream(reply)) })
        }));
        session
            .run_auto_compaction("idle", false, false)
            .await
            .expect("idle compaction");

        assert_eq!(summary_requests.load(Ordering::SeqCst), 1);
        assert!(!directory.path().join("from-summary.txt").exists(), "the tool call ran");
        let after = lock(&session.inner.session_manager).get_entries();
        assert_eq!(after[..entries.len()], entries[..], "the history changed");
        let added: Vec<_> = after[entries.len()..].iter().map(|entry| entry.entry_type()).collect();
        if calls_tool {
            assert!(added.is_empty(), "{added:?}");
            assert_eq!(json(session.agent().state().messages), messages);
        } else {
            assert_eq!(added, [JsString::from("compaction")]);
        }
        session.dispose();
    }
}

#[tokio::test]
async fn a_changed_request_prefix_starts_no_early_summary() {
    let (session, _directory) = create_compaction_retry_session().await;
    let mut model = session.model();
    model.context_window = 1_000_000.0;
    session.set_model(model).await.expect("large context model");
    let requests = Requests::default();
    session.agent().set_stream_fn(recording_stream(&requests, "reply"));
    session
        .prompt("last question", PromptOptions::default())
        .await
        .expect("last turn");
    let turn_requests = lock(&requests).len();
    // A restart after an update can restore the conversation with another system prompt.
    session
        .agent()
        .set_system_prompt(JsString::from("prompt of the updated version"));

    session
        .run_auto_compaction("idle", false, false)
        .await
        .expect("idle compaction");
    session
        .start_background_compaction(150_000.0, 100_000.0)
        .await
        .expect("background start gate");

    assert_eq!(lock(&requests).len(), turn_requests, "no summary request");
    assert!(lock(&session.inner.background_compaction_cache).is_none());
    session.dispose();
}

#[tokio::test]
async fn claude_bridge_does_not_start_a_cache_driven_summary() {
    let (session, _directory) = create_compaction_retry_session().await;
    let mut model = session.model();
    model.base_url = "claude-bridge".into();
    session.agent().set_model(model.clone());
    let mut reply = faux_assistant_message("reply", FauxAssistantMessageOptions::default());
    reply.provider = model.provider;
    reply.model = model.id;
    reply.timestamp = pi_js_compat::date::js_now_millis();
    reply.usage.input = 150_000.0;
    reply.usage.total_tokens = 150_000.0;
    append_message_to_session_and_agent(&session, AgentMessage::Assistant(Box::new(reply)));
    let requests = Requests::default();
    session.agent().set_stream_fn(recording_stream(&requests, "summary"));

    assert!(session.find_idle_compaction_target().is_none());
    session
        .start_background_compaction(100_000.0, 100_000.0)
        .await
        .expect("background start gate");

    assert!(lock(&session.inner.background_compaction_cache).is_none());
    assert!(lock(&requests).is_empty());
    session.dispose();
}

#[tokio::test]
async fn compaction_start_says_when_it_only_applies_a_background_summary() {
    for in_background in [true, false] {
        let (session, _directory) = create_compaction_retry_session().await;
        let mut model = session.model();
        model.context_window = 1_000_000.0;
        session.set_model(model).await.expect("large context model");
        let requests = Requests::default();
        session.agent().set_stream_fn(recording_stream(&requests, "reply"));
        session
            .prompt("question", PromptOptions::default())
            .await
            .expect("turn");
        let starts = Arc::new(Mutex::new(Vec::new()));
        let requests_at_start = Arc::new(AtomicUsize::new(0));
        let ended = Arc::new(tokio::sync::Notify::new());
        let (seen, sent, count, end) = (
            Arc::clone(&starts),
            Arc::clone(&requests),
            Arc::clone(&requests_at_start),
            Arc::clone(&ended),
        );
        session.subscribe(Arc::new(move |event| match event {
            AgentSessionEvent::CompactionStart(start) => {
                lock(&seen).push(json(start));
                count.store(lock(&sent).len(), Ordering::SeqCst);
            }
            AgentSessionEvent::CompactionEnd(_) => end.notify_one(),
            _ => {}
        }));
        if in_background {
            session
                .start_background_compaction(150_000.0, 100_000.0)
                .await
                .expect("start background compaction");
        } else {
            session
                .run_auto_compaction("threshold", false, false)
                .await
                .expect("compaction");
        }

        // An idle session applies the finished background summary itself.
        ended.notified().await;
        let starts = lock(&starts).clone();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0]["reason"], "threshold");
        let expected = in_background.then_some(serde_json::Value::Bool(true));
        assert_eq!(starts[0].get("appliesBackgroundResult"), expected.as_ref());
        let asks_model = lock(&requests).len() > requests_at_start.load(Ordering::SeqCst);
        assert_eq!(asks_model, !in_background);
        session.dispose();
    }
}
