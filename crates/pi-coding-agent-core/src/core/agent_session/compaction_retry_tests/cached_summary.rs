//! Cache-driven summaries continue the request of the last turn.

use super::*;
use crate::core::event_bus::EventBusController;
use crate::core::extensions::types::{BeforeAgentStartEvent, BeforeAgentStartEventResult, ExtensionContext};
use crate::core::extensions::{create_extension_runtime, load_extension_from_factory};
use pi_ai::request::{BoxFuture, SimpleStreamOptions};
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
    // Speculative generation starts while the tools of the last reply run.
    assert!(instruction.contains("with the result `No result provided` is still running"));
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

const PROMPT_SUFFIX: &str = "\n\nPersist this run's prompt suffix.";
const ADDITION_ENTRY: &str = "system_prompt_addition";

fn cached_prompt_session_options(directory: &std::path::Path) -> CreateAgentSessionOptions {
    let settings = serde_json::json!({"keepRecentMessages": 1});
    let (mut options, _) = compaction_session_options(directory, settings, 4096.0, None);
    options.no_supervisor = None;
    options.model.as_mut().expect("fixture model").context_window = 1_000_000.0;
    options
}

async fn persisted_prompt_session(directory: &std::path::Path) -> AgentSession {
    let mut options = cached_prompt_session_options(directory);
    let cwd = options.cwd.as_ref().expect("fixture cwd");
    options.resource_loader = Some(prompt_suffix_loader(cwd).await);
    options.session_manager = Some(SessionManager::create(cwd, Some(cwd), None).expect("persisted manager"));
    create_agent_session(options).await.expect("persisted session").session
}

async fn prompt_suffix_loader(cwd: &JsString) -> Arc<StaticResourceLoader> {
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        Arc::new(|api| {
            api.on_before_agent_start(patch_test_prompt)
                .expect("register start handler");
            Box::pin(async { Ok(()) })
        }),
        cwd,
        Arc::new(EventBusController::new()),
        runtime.clone(),
        &"test-prompt-extension".into(),
    )
    .await
    .expect("prompt extension");
    Arc::new(StaticResourceLoader {
        extensions: Some(crate::core::extensions::types::LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    })
}

fn patch_test_prompt(
    event: BeforeAgentStartEvent,
    _: ExtensionContext,
) -> BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>> {
    let system_prompt = match event.prompt.to_utf8_lossy().as_str() {
        "empty suffix" => event.system_prompt,
        "replace prompt" => JsString::from("Replacement prompt"),
        _ => event.system_prompt + PROMPT_SUFFIX,
    };
    Box::pin(async move {
        Ok(Some(BeforeAgentStartEventResult {
            message: None,
            system_prompt: Some(system_prompt),
        }))
    })
}

fn addition_entries(manager: &SessionManager) -> Vec<SessionEntry> {
    manager
        .branch_from_leaf(None)
        .filter(|entry| {
            entry
                .object()
                .get("customType")
                .and_then(JsValue::as_string)
                .is_some_and(|kind| kind == ADDITION_ENTRY)
        })
        .cloned()
        .collect()
}

/// Uses enough tokens on the tool turn to compact before the same run's next request.
fn compact_during_tool_turn(requests: &Requests) -> StreamFn {
    let requests = Arc::clone(requests);
    Arc::new(move |model, context, options| {
        let mut reply = pi_ai::types::AssistantMessage::empty(
            model.api.clone(),
            model.provider.clone(),
            model.id.clone(),
            pi_js_compat::date::js_now_millis(),
        );
        let ordinary_turn = context
            .system_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.ends_with(PROMPT_SUFFIX));
        let mut requests = lock(&requests);
        let starts_tool_turn = ordinary_turn && requests.len() == 1;
        requests.push((context, options));
        if starts_tool_turn {
            reply.content.push(pi_ai::providers::faux::faux_tool_call(
                "missing_tool",
                JsObject::new(),
                None,
            ));
            reply.stop_reason = StopReason::ToolUse;
            reply.usage.input = 25_000.0;
        } else {
            reply.content = faux_assistant_message("done", Default::default()).content;
            reply.stop_reason = StopReason::Stop;
            reply.usage.input = 1_000.0;
        }
        reply.usage.total_tokens = reply.usage.input;
        Box::pin(async move { Ok(response_stream(reply)) })
    })
}

#[tokio::test]
async fn reopened_cached_summary_recovers_suffix_from_same_run_after_compaction() {
    let directory = tempfile::tempdir().expect("session directory");
    let session = persisted_prompt_session(directory.path()).await;
    let settings = pi_js_compat::js_json!({"compaction": {"keepRecentMessages": 1, "thresholdTokens": 20_000}});
    session
        .settings_manager()
        .apply_overrides(settings.as_object().expect("compaction settings"));
    let requests = Requests::default();
    session.agent().set_stream_fn(compact_during_tool_turn(&requests));
    session
        .prompt("seed suffix", PromptOptions::default())
        .await
        .expect("first run");
    let original = addition_entries(&session.session_manager())
        .pop()
        .expect("first addition");
    session
        .prompt("run with a tool", PromptOptions::default())
        .await
        .expect("compacting run");

    let last_reply = session.find_last_assistant_message().expect("reply after compaction");
    let prefix_hash = last_reply.request_prefix_hash.expect("persisted request prefix");
    let (sent, _) = lock(&requests).last().expect("continuation request").clone();
    assert!(
        sent.system_prompt
            .as_ref()
            .expect("sent prompt")
            .ends_with(PROMPT_SUFFIX)
    );
    let session_file = session.session_file().expect("transcript path");
    let cwd = session.cwd().clone();
    session.dispose();
    drop(session);

    let manager = SessionManager::open(&session_file, Some(&cwd), Some(&cwd)).expect("reopen transcript");
    assert!(
        manager.get_entry(original.id().expect("original ID")).is_none(),
        "reopen cut off the original addition"
    );
    let mut options = cached_prompt_session_options(directory.path());
    options.session_manager = Some(manager);
    let restarted = create_agent_session(options).await.expect("restarted session").session;
    assert!(
        !restarted.system_prompt().ends_with(PROMPT_SUFFIX),
        "no new run has applied the extension"
    );
    let saved_reply = restarted.find_last_assistant_message().expect("restored reply");
    assert_eq!(saved_reply.request_prefix_hash.as_deref(), Some(prefix_hash.as_str()));
    let request = restarted
        .cached_summary_request(
            &AbortController::new().signal(),
            saved_reply.request_prefix_hash.as_deref(),
            saved_reply.timestamp + DEFAULT_PROMPT_CACHE_TTL_MS,
        )
        .await
        .expect("build cached summary request")
        .expect("recover cache candidate before another normal run");
    assert_eq!(request.context.system_prompt, sent.system_prompt);
    let manager = restarted.session_manager();
    let additions = addition_entries(&manager);
    assert_eq!(additions.len(), 1);
    assert_eq!(
        additions[0].object().get("data").and_then(JsValue::as_string),
        Some(&PROMPT_SUFFIX.into())
    );
    // The continuation recorded the suffix with the refreshed basis, not as part of compaction.
    let parent = manager
        .get_entry(additions[0].parent_id().expect("addition parent"))
        .expect("entry before suffix");
    assert_eq!(
        parent.object().get("customType").and_then(JsValue::as_string),
        Some(&"system_prompt_basis".into())
    );
    drop(manager);
    restarted.dispose();
}

async fn compact_with_only_a_summary_entry(session: &AgentSession) -> JsString {
    let before = session.session_manager().get_entries();
    session
        .run_auto_compaction("idle", false, false)
        .await
        .expect("cached summary");
    let after = session.session_manager().get_entries();
    assert_eq!(after.len(), before.len() + 1, "only the compaction entry is appended");
    assert_eq!(after[..before.len()], before[..]);
    after
        .last()
        .and_then(SessionEntry::as_compaction)
        .expect("compaction entry")
        .first_kept_entry_id
        .clone()
}

#[tokio::test]
async fn new_runs_record_only_the_suffix_needed_after_compaction() {
    let directory = tempfile::tempdir().expect("session directory");
    let session = persisted_prompt_session(directory.path()).await;
    session
        .agent()
        .set_stream_fn(recording_stream(&Requests::default(), "reply"));
    session
        .prompt("first run", PromptOptions::default())
        .await
        .expect("first run");
    let original = addition_entries(&session.session_manager())
        .pop()
        .expect("first addition");
    let first_kept = compact_with_only_a_summary_entry(&session).await;
    assert_eq!(original.id(), Some(&first_kept), "the cutoff itself is retained");

    session
        .prompt("retain suffix", PromptOptions::default())
        .await
        .expect("run with retained suffix");
    assert_eq!(addition_entries(&session.session_manager()), [original]);
    session
        .prompt("later run", PromptOptions::default())
        .await
        .expect("later run");
    let first_kept = compact_with_only_a_summary_entry(&session).await;
    let reopened =
        SessionManager::open(&session.session_file().expect("session file"), None, None).expect("reopen after cutoff");
    assert!(reopened.get_entry(&first_kept).is_some());
    assert!(
        addition_entries(&reopened).is_empty(),
        "the old suffix is before the cutoff"
    );

    session
        .prompt("record suffix again", PromptOptions::default())
        .await
        .expect("run with trimmed suffix");
    assert_eq!(
        addition_entries(&session.session_manager()).len(),
        2,
        "record the same suffix again only after it is cut off"
    );
    for prompt in ["empty suffix", "replace prompt"] {
        session
            .prompt(prompt, PromptOptions::default())
            .await
            .expect("run without suffix");
        let additions = addition_entries(&session.session_manager());
        assert_eq!(
            additions[0].object().get("data").and_then(JsValue::as_string),
            Some(&JsString::default())
        );
        session
            .prompt("restore suffix", PromptOptions::default())
            .await
            .expect("run with suffix");
    }
    session.dispose();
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
