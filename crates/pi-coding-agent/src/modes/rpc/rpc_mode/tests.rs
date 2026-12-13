use super::*;
use std::time::Instant;

fn select_request() -> RpcExtensionUiRequestPayload {
    RpcExtensionUiRequestPayload::Select {
        title: "Pick".into(),
        options: vec!["one".into(), "two".into()],
        timeout: None,
    }
}

fn value_response(id: &str, value: &str) -> JsValue {
    pi_js_compat::js_json!({"type":"extension_ui_response","id":id,"value":value})
}

#[tokio::test]
async fn rpc_agent_controls_accept_server_steering_and_a_shared_store() {
    let controls = RpcAgentControls {
        store: Arc::new(crate::core::multi_agent_store::MultiAgentStore::new(Default::default())),
        child_sessions: ChildSessions::default(),
        steer_multi_agent: Some(Arc::new(|_, _, _| Box::pin(async { Ok(()) }))),
        wake_wait_agents_after_steering: None,
    };
    assert!(controls.store.list_agents().is_empty());
    (controls.steer_multi_agent.unwrap())("agent-1".into(), "hello".into(), "session-1".into())
        .await
        .unwrap();
}

#[test]
fn rpc_agent_store_updates_emit_the_current_snapshot() {
    use crate::core::multi_agent_store::{AgentLifecycle, AgentPermission, AgentSnapshot};

    let store = MultiAgentStore::new(Default::default());
    let events = Arc::new(Mutex::new(Vec::new()));
    let received = Arc::clone(&events);
    let _subscription = subscribe_agent_updates(&store, move |event| lock(&received).push(event));
    let id = store
        .allocate_agent_id_for_lifecycle_coordinator("agent")
        .expect("agent id");
    let agent = AgentSnapshot {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id,
        parent_id: Some("root".into()),
        display_name: "helper".into(),
        agent_type: "helper".into(),
        origin: None,
        lifecycle: AgentLifecycle::Running,
        revision: 1,
        created_at: "2026-11-27T00:00:00.000Z".into(),
        updated_at: "2026-11-27T00:00:00.000Z".into(),
        cwd: "/repo".into(),
        worktree: None,
        model: None,
        account: None,
        permission: AgentPermission {
            policy: "on-request".into(),
            inherited_from: None,
            narrowed: true,
        },
        network_access: None,
        slot: None,
        transcript: None,
        event_stream: None,
        worker: None,
        detached: None,
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: pi_js_compat::js_json::JsObject::new(),
    };
    store
        .publish_lifecycle_coordinator_snapshot(&agent)
        .expect("publish agent");
    // An unchanged republish (terminal outbox delivery does this) emits nothing.
    store
        .publish_lifecycle_coordinator_snapshot(&agent)
        .expect("republish agent");
    store
        .update_agent_transcript(
            &agent.id,
            &crate::core::multi_agent_store::AgentTranscriptMetadata {
                path: Some("/tmp/helper.jsonl".into()),
                session_id: "helper-session".into(),
                host: None,
            },
        )
        .expect("update transcript");

    let events = lock(&events);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["type"], pi_js_compat::js_json!("agent_updated"));
    assert_eq!(events[0]["agent"]["displayName"], pi_js_compat::js_json!("helper"));
    assert_eq!(events[0]["agent"]["lifecycle"], pi_js_compat::js_json!("running"));
    assert!(events[0]["agent"].get("transcript").is_none());
    assert_eq!(
        events[1]["agent"]["transcript"]["path"],
        pi_js_compat::js_json!("/tmp/helper.jsonl")
    );
}

#[tokio::test]
async fn dialog_resolves_the_parsed_client_response() {
    let broker = DialogBroker::default();
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let emit = move |value: &JsValue| {
        let _ = sender.send(value.clone());
    };
    let promise = create_dialog_promise(&broker, emit, None, None, select_request(), |response| {
        response.get("value").and_then(JsValue::as_string).cloned()
    });
    let resolver = async {
        let request = receiver.recv().await.expect("request line");
        assert_eq!(request["type"], pi_js_compat::js_json!("extension_ui_request"));
        assert_eq!(request["method"], pi_js_compat::js_json!("select"));
        assert_eq!(request["title"], pi_js_compat::js_json!("Pick"));
        assert_eq!(request["options"], pi_js_compat::js_json!(["one", "two"]));
        let id = request["id"].as_string().expect("request id").to_utf8().unwrap();
        assert!(broker.resolve(value_response(&id, "two")));
    };
    let (result, ()) = tokio::join!(promise, resolver);
    assert_eq!(result.unwrap(), Some(JsString::from("two")));
}

#[tokio::test]
async fn dialog_times_out_to_the_default_value() {
    let broker = DialogBroker::default();
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let emit = move |value: &JsValue| {
        let _ = sender.send(value.clone());
    };
    let options = ExtensionUiDialogOptions {
        timeout: Some(10.0),
        ..ExtensionUiDialogOptions::default()
    };
    let started = Instant::now();
    let result = create_dialog_promise(
        &broker,
        emit,
        Some(options),
        Some("default".to_owned()),
        select_request(),
        |_response| Some("answered".to_owned()),
    )
    .await;
    assert_eq!(result.unwrap(), Some("default".to_owned()));
    assert!(started.elapsed() >= Duration::from_millis(10));
    let request = receiver.recv().await.expect("request line");
    let id = request["id"].as_string().expect("request id").to_utf8().unwrap();
    assert!(!broker.resolve(value_response(&id, "late")));
}

#[tokio::test]
async fn pre_cancelled_dialogs_resolve_without_emitting_a_request() {
    let broker = DialogBroker::default();
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let emit = move |value: &JsValue| {
        let _ = sender.send(value.clone());
    };
    let controller = pi_js_compat::abort::AbortController::new();
    let signal = controller.signal();
    controller.abort(None);
    let options = ExtensionUiDialogOptions {
        signal: Some(signal),
        ..ExtensionUiDialogOptions::default()
    };
    let result = create_dialog_promise(&broker, emit, Some(options), false, select_request(), |_response| true)
        .await
        .unwrap();
    assert!(!result);
    assert!(receiver.try_recv().is_err());
}

#[tokio::test]
async fn dialog_after_stdin_eof_returns_default_without_emitting_request() {
    const EOF_DIALOG_TIMEOUT: Duration = Duration::from_millis(100);

    let broker = DialogBroker::default();
    let (input_sender, _input_receiver) = tokio::sync::mpsc::unbounded_channel();
    let startup_input = input::StartupInput::new(broker.clone(), input_sender);
    startup_input.end();
    startup_input.start().unwrap();

    let (output_sender, mut output_receiver) = tokio::sync::mpsc::unbounded_channel();
    let emit = move |value: &JsValue| {
        let _ = output_sender.send(value.clone());
    };
    let result = tokio::time::timeout(
        EOF_DIALOG_TIMEOUT,
        create_dialog_promise(
            &broker,
            emit,
            None,
            Some("default".to_owned()),
            select_request(),
            |_response| Some("answered".to_owned()),
        ),
    )
    .await;
    broker.cancel_all();

    let result = result
        .expect("closed stdin must resolve the dialog without a client response")
        .unwrap();
    assert_eq!(result, Some("default".to_owned()));
    assert!(
        output_receiver.try_recv().is_err(),
        "closed stdin must not emit a dialog request"
    );
}

#[tokio::test]
async fn cancelled_dialogs_resolve_with_the_default_value() {
    let broker = DialogBroker::default();
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let emit = move |value: &JsValue| {
        let _ = sender.send(value.clone());
    };
    let controller = pi_js_compat::abort::AbortController::new();
    let signal = controller.signal();
    let options = ExtensionUiDialogOptions {
        signal: Some(signal.clone()),
        ..ExtensionUiDialogOptions::default()
    };
    let promise = create_dialog_promise(
        &broker,
        emit,
        Some(options),
        "default",
        select_request(),
        |_response| "answered",
    );
    let resolver = async {
        let _request = receiver.recv().await.expect("request line");
        controller.abort(None);
    };
    let (result, ()) = tokio::join!(promise, resolver);
    assert_eq!(result.unwrap(), "default");
}

#[tokio::test]
async fn dialog_settlement_follows_response_and_abort_notification_order() {
    for (order, expected) in [
        ("response-first", Some(JsString::from("answered"))),
        ("abort-first", None),
    ] {
        let mut results = Vec::new();
        for _ in 0..32 {
            let broker = DialogBroker::default();
            let controller = pi_js_compat::abort::AbortController::new();
            let options = ExtensionUiDialogOptions {
                signal: Some(controller.signal()),
                ..Default::default()
            };
            let emit = |request: &JsValue| {
                let id = request["id"].as_string().unwrap().to_utf8().unwrap();
                if order == "response-first" {
                    broker.resolve(value_response(&id, "answered"));
                    controller.abort(None);
                } else {
                    controller.abort(None);
                    broker.resolve(value_response(&id, "answered"));
                }
            };
            results.push(
                create_dialog_promise(&broker, emit, Some(options), None, select_request(), |response| {
                    response.get("value").and_then(JsValue::as_string).cloned()
                })
                .await
                .unwrap(),
            );
        }
        assert!(results.iter().all(|result| result == &expected), "{order}: {results:?}");
    }
}

#[test]
fn question_dialog_rejects_invalid_answer_images() {
    fn response(images: JsValue) -> JsValue {
        pi_js_compat::js_json!({"type":"extension_ui_response","id":"ui-1","answers":{"Describe?":"crash [image 1]"},"images":images})
    }
    let image = |mime_type: &str, data: &str| pi_js_compat::js_json!([{"question":"Describe?","mimeType":mime_type,"data":data}]);
    let accepted = parse_dialog_questions(&response(image("image/png", "iVBORw=="))).expect("valid image must parse");
    assert!(!accepted.cancelled);
    assert_eq!(accepted.images.len(), 1);
    assert_eq!(accepted.images[0].mime_type, "image/png");

    for (label, images) in [
        ("unsupported mime", image("image/bmp", "iVBORw==")),
        ("unpadded base64", image("image/png", "iVBORw")),
        ("excess padding", image("image/png", "iVBORw===")),
        ("non-canonical base64", image("image/png", "iVBORx==")),
        ("whitespace base64", image("image/png", "iVBO Rw==")),
        ("empty data", image("image/png", "")),
    ] {
        let error = parse_dialog_questions(&response(images)).expect_err(label);
        assert!(
            error.to_utf8().unwrap().contains("image"),
            "{label}: error must name the image failure, got {error:?}"
        );
    }

    let five = pi_js_compat::js_json!([
        {"question":"Describe?","mimeType":"image/png","data":"iVBORw=="},
        {"question":"Describe?","mimeType":"image/png","data":"iVBORw=="},
        {"question":"Describe?","mimeType":"image/png","data":"iVBORw=="},
        {"question":"Describe?","mimeType":"image/png","data":"iVBORw=="},
        {"question":"Describe?","mimeType":"image/png","data":"iVBORw=="}
    ]);
    assert!(
        parse_dialog_questions(&response(five)).is_err(),
        "five images must be rejected"
    );

    let oversized = "A".repeat(5_592_408);
    assert!(
        parse_dialog_questions(&response(image("image/png", &oversized))).is_err(),
        "more than 4 MiB decoded must be rejected"
    );
}

#[test]
fn raw_dialog_return_boundaries_reject_unrepresentable_values_explicitly() {
    for method in ["select", "input", "editor"] {
        for value in [JsValue::Null, JsValue::Bool(false), pi_js_compat::js_json!({"x":1})] {
            let response = pi_js_compat::js_json!({"value":value});
            let error = parse_dialog_value(&response, method).unwrap_err();
            assert!(
                error
                    .to_utf8()
                    .unwrap()
                    .contains(&format!("{method}.extension_ui_response.value"))
            );
        }
        assert_eq!(
            parse_dialog_value(&pi_js_compat::js_json!({"cancelled":{},"value":null}), method),
            Ok(None)
        );
    }
    for value in [JsValue::Null, pi_js_compat::js_json!(17), pi_js_compat::js_json!("yes")] {
        let error = parse_dialog_confirm(&pi_js_compat::js_json!({"confirmed":value})).unwrap_err();
        assert!(
            error
                .to_utf8()
                .unwrap()
                .contains("confirm.extension_ui_response.confirmed")
        );
    }
    assert_eq!(
        parse_dialog_confirm(&pi_js_compat::js_json!({"cancelled":[1],"confirmed":17})),
        Ok(false)
    );
}

#[test]
fn unknown_response_ids_are_ignored() {
    let broker = DialogBroker::default();
    assert!(!broker.resolve(value_response("missing", "value")));
}

#[test]
fn rpc_ui_context_theme_switching_is_rejected() {
    let context = RpcUiContext { state: Weak::new() };
    let result = context.set_theme(&"dark".into());
    assert!(!result.success);
    assert_eq!(
        result.error,
        Some(JsString::from("Theme switching not supported in RPC mode"))
    );
}
