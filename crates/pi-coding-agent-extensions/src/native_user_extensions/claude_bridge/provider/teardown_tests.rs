use super::*;

#[test]
fn claude_bridge_quota_rejection_classification_matches_source() {
    let disabled: JsString = "Your organization has disabled Claude subscription access for Claude Code · Use an Anthropic API key instead, or ask your admin to enable access".into();
    let rejection =
        js_json::parse_lossless(r#"{"rateLimitType":"five_hour","resetsAt":123,"errorCode":"quota"}"#).unwrap();
    assert_eq!(quota_rejection(&disabled, Some(&rejection)), None);
    for window in [
        "five_hour",
        "seven_day",
        "seven_day_opus",
        "seven_day_sonnet",
        "seven_day_overage_included",
    ] {
        let rejection = js_json::parse_lossless(format!(r#"{{"rateLimitType":"{window}","resetsAt":123}}"#)).unwrap();
        assert_eq!(quota_rejection(&"quota".into(), Some(&rejection)), Some(Some(123.0)));
    }
    let credits =
        js_json::parse_lossless(r#"{"rateLimitType":"five_hour","resetsAt":123,"errorCode":"credits_required"}"#)
            .unwrap();
    assert_eq!(quota_rejection(&"quota".into(), Some(&credits)), None);
    assert_eq!(quota_rejection(&"quota".into(), None), None);
}

#[test]
fn claude_bridge_rewrite_events_fan_out_the_source_labels_and_mirror_branches() {
    let dir = tempfile::tempdir().unwrap();
    let owner = super::super::ownership::Ownership::default();
    let identity = Arc::new(());
    let state = Arc::new(Mutex::new(QueryState::default()));
    let sessions = Arc::new(Mutex::new(Ok(super::super::sessions::SessionStore::at(
        dir.path().join("cc"),
        dir.path().join("agent"),
    ))));
    let mut logs = super::super::logging::Logs::new().unwrap();
    logs.enabled = true;
    logs.debug("rewrite probe").unwrap();
    let hook_state = state;
    let hook_sessions = sessions.clone();
    let hook_logs = Ok(logs.clone());
    owner.subscribe(
        &identity,
        Arc::new(move |key, rotate, event| {
            mark_local_rebuild(&hook_state, &hook_sessions, key, rotate, event, &hook_logs)
        }),
    );
    let key = JsString::from("rewrite-log");
    owner.mark_rebuild(&key, false, "session_compact").unwrap();
    sessions
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .record(&key, "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(), 2, dir.path())
        .unwrap();
    owner.mark_rebuild(&key, false, "session_tree").unwrap();
    let text = std::fs::read_to_string(super::super::logging::debug_path().unwrap()).unwrap();
    let lines = text
        .lines()
        .filter_map(|line| {
            line.split_once(&format!("[{}] ", logs.module_id))
                .map(|(_, message)| message)
        })
        .filter(|line| *line != "rewrite probe")
        .collect::<Vec<_>>();
    assert_eq!(
        lines,
        vec![
            "session_compact: history rewritten, no session to mark yet",
            "session_tree: marking needsRebuild on session aaaaaaaa"
        ]
    );
}
#[test]
fn claude_bridge_teardown_resolves_all_mcp_calls_with_plain_reason_and_clears_queued_results() {
    let model = pi_ai::providers::models_data::builtin_model("anthropic", "claude-opus-5-5").unwrap();
    let context = Context {
        system_prompt: None,
        messages: Vec::new(),
        tools: None,
    };
    let bridge = BridgeProvider::new(JsValue::Null, Err(CallbackError::new("unused")));
    let (sender, _) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
    let (_, commands) = mpsc::unbounded_channel();
    let stop = pi_js_compat::abort::AbortController::new();
    let mut actor = QueryActor::new(
        &model,
        &context,
        sender,
        (commands, stop.signal()),
        Arc::new(Mutex::new(HashSet::new())),
        &bridge,
        Arc::new(Mutex::new(QueryObservations::default())),
    );
    for (tool, id) in [("first", 1.0), ("second", 2.0)] {
        let frame = JsValue::object([
            ("request_id", JsValue::String(tool.into())),
            (
                "request",
                JsValue::object([("message", JsValue::object([("id", JsValue::Number(id))]))]),
            ),
        ]);
        actor.pending_calls.insert(tool.into(), frame);
        actor.pending_results.insert(tool.into(), JsValue::Null);
    }
    let frames = actor.drain_pending_calls(&"Operation aborted".into());
    assert_eq!(frames,js_json::parse_lossless(r#"[{"type":"control_response","response":{"subtype":"success","request_id":"first","response":{"mcp_response":{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"Operation aborted"}]}}}}},{"type":"control_response","response":{"subtype":"success","request_id":"second","response":{"mcp_response":{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"Operation aborted"}]}}}}}]"#).unwrap().as_array().unwrap().to_vec());
    assert!(actor.pending_calls.is_empty());
    assert!(actor.pending_results.is_empty());
}
