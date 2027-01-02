use super::*;

#[test]
fn parses_response_lines() {
    let response: RpcResponse = serde_json::from_str(
        r#"{"id":"req_1","type":"response","command":"get_state","success":false,"error":"nope"}"#,
    )
    .expect("response must parse");
    assert_eq!(response.id.as_ref(), Some(&JsString::from("req_1")));
    assert_eq!(response.command.as_ref(), Some(&JsString::from("get_state")));
    assert!(!response.success);
    assert_eq!(response.error.as_ref(), Some(&JsString::from("nope")));
    assert_eq!(response.kind, pi_coding_agent::modes::rpc::RpcResponseTag::Response);
}

#[test]
fn serializes_every_extension_ui_request_in_ts_field_order() {
    let request = |payload| RpcExtensionUiRequest {
        kind: ExtensionUiRequestTag::ExtensionUiRequest,
        id: "ui-1".into(),
        payload,
    };

    assert_eq!(
        serde_json::to_string(&request(RpcExtensionUiRequestPayload::Select {
            title: "Pick".into(),
            options: vec!["a".into(), "b".into()],
            timeout: Some(100.0),
        }))
        .expect("request must serialize"),
        r#"{"type":"extension_ui_request","id":"ui-1","method":"select","title":"Pick","options":["a","b"],"timeout":100}"#
    );
    assert_eq!(
        serde_json::to_string(&request(RpcExtensionUiRequestPayload::Confirm {
            title: "Sure?".into(),
            message: "Continue".into(),
            timeout: None,
        }))
        .expect("request must serialize"),
        r#"{"type":"extension_ui_request","id":"ui-1","method":"confirm","title":"Sure?","message":"Continue"}"#
    );
    assert_eq!(
        serde_json::to_string(&request(RpcExtensionUiRequestPayload::Input {
            title: "Name".into(),
            placeholder: Some("type".into()),
            timeout: None,
            secret: None,
        }))
        .expect("request must serialize"),
        r#"{"type":"extension_ui_request","id":"ui-1","method":"input","title":"Name","placeholder":"type"}"#
    );
    assert_eq!(
        serde_json::to_string(&request(RpcExtensionUiRequestPayload::Editor {
            title: "Edit".into(),
            prefill: Some("text".into()),
        }))
        .expect("request must serialize"),
        r#"{"type":"extension_ui_request","id":"ui-1","method":"editor","title":"Edit","prefill":"text"}"#
    );
    assert_eq!(
        serde_json::to_string(&request(RpcExtensionUiRequestPayload::Notify {
            message: "Done".into(),
            notify_type: Some(NotifyType::Warning),
        }))
        .expect("request must serialize"),
        r#"{"type":"extension_ui_request","id":"ui-1","method":"notify","message":"Done","notifyType":"warning"}"#
    );
    assert_eq!(
        serde_json::to_string(&request(RpcExtensionUiRequestPayload::SetStatus {
            status_key: "k".into(),
            status_text: None,
        }))
        .expect("request must serialize"),
        r#"{"type":"extension_ui_request","id":"ui-1","method":"setStatus","statusKey":"k"}"#
    );
    assert_eq!(
        serde_json::to_string(&request(RpcExtensionUiRequestPayload::SetWidget {
            widget_key: "w".into(),
            widget_lines: Some(vec!["line".into()]),
            widget_placement: Some(WidgetPlacement::AboveEditor),
        }))
        .expect("request must serialize"),
        r#"{"type":"extension_ui_request","id":"ui-1","method":"setWidget","widgetKey":"w","widgetLines":["line"],"widgetPlacement":"aboveEditor"}"#
    );
    assert_eq!(
        serde_json::to_string(&request(RpcExtensionUiRequestPayload::SetTitle {
            title: "Title".into(),
        }))
        .expect("request must serialize"),
        r#"{"type":"extension_ui_request","id":"ui-1","method":"setTitle","title":"Title"}"#
    );
    assert_eq!(
        serde_json::to_string(&request(RpcExtensionUiRequestPayload::SetEditorText {
            text: "text".into(),
        }))
        .expect("request must serialize"),
        r#"{"type":"extension_ui_request","id":"ui-1","method":"set_editor_text","text":"text"}"#
    );
}

#[test]
fn set_model_command_keeps_raw_string_fields_on_the_wire() {
    // Frozen rpc-types.ts:31 and client :263 only forward these strings.
    let wire =
        pi_js_compat::js_json::parse_lossless(r#"{"type":"set_model","provider":"p\ud800","modelId":"i\udfff"}"#)
            .unwrap();
    let command: RpcCommand = pi_js_compat::js_json::from_value(&wire).unwrap();
    assert_eq!(pi_js_compat::js_json::to_value(&command).unwrap(), wire);
}

#[test]
fn ui_cancellation_requires_the_declared_true_literal() {
    // Frozen rpc-types.ts:276 permits cancelled:true, not an arbitrary boolean.
    assert!(
        serde_json::from_str::<RpcExtensionUiResponse>(
            r#"{"type":"extension_ui_response","id":"ui","cancelled":false}"#
        )
        .is_err()
    );
    let invalid = RpcExtensionUiResponse {
        kind: ExtensionUiResponseTag::ExtensionUiResponse,
        id: "ui".into(),
        payload: RpcExtensionUiResponsePayload::Cancelled { cancelled: false },
    };
    assert!(serde_json::to_string(&invalid).is_err());
}

#[test]
fn declared_ui_strings_preserve_every_utf16_unit_when_decoded() {
    // Frozen rpc-types.ts:231-266 declares strings for every UI text/id field.
    for line in [
        r#"{"type":"extension_ui_request","id":"ui-\ud800","method":"select","title":"\udfff","options":["\ud800"],"timeout":1.5}"#,
        r#"{"type":"extension_ui_request","id":"ui","method":"confirm","title":"\ud800","message":"\udfff"}"#,
        r#"{"type":"extension_ui_request","id":"ui","method":"input","title":"\ud800","placeholder":"\udfff"}"#,
        r#"{"type":"extension_ui_request","id":"ui","method":"input","title":"\ud800","placeholder":"\udfff","secret":true}"#,
        r#"{"type":"extension_ui_request","id":"ui","method":"editor","title":"\ud800","prefill":"\udfff"}"#,
        r#"{"type":"extension_ui_request","id":"ui","method":"notify","message":"\ud800","notifyType":"error"}"#,
        r#"{"type":"extension_ui_request","id":"ui","method":"setStatus","statusKey":"\ud800","statusText":"\udfff"}"#,
        r#"{"type":"extension_ui_request","id":"ui","method":"setWidget","widgetKey":"\ud800","widgetLines":["\udfff"],"widgetPlacement":"belowEditor"}"#,
        r#"{"type":"extension_ui_request","id":"ui","method":"setTitle","title":"\ud800"}"#,
        r#"{"type":"extension_ui_request","id":"ui","method":"set_editor_text","text":"\udfff"}"#,
    ] {
        let wire = pi_js_compat::js_json::parse_lossless(line).unwrap();
        let request: RpcExtensionUiRequest = pi_js_compat::js_json::from_value(&wire).unwrap();
        assert_eq!(pi_js_compat::js_json::to_value(&request).unwrap(), wire);
    }
    let wire =
        pi_js_compat::js_json::parse_lossless(r#"{"type":"extension_ui_response","id":"\udfff","value":"\ud800"}"#)
            .unwrap();
    let response: RpcExtensionUiResponse = pi_js_compat::js_json::from_value(&wire).unwrap();
    assert_eq!(pi_js_compat::js_json::to_value(&response).unwrap(), wire);
}

#[test]
fn session_count_numbers_follow_the_declared_number_type() {
    // Frozen rpc-types.ts:115-116 declares number, not integer counts.
    let wire = pi_js_compat::js_json::parse_lossless(r#"{"thinkingLevel":"off","isStreaming":false,"isCompacting":false,"steeringMode":"all","followUpMode":"all","sessionId":"s","autoCompactionEnabled":true,"messageCount":1.5,"pendingMessageCount":-2,"extensionStatuses":{}}"#).unwrap();
    let state: RpcSessionState = pi_js_compat::js_json::from_value(&wire).unwrap();
    assert_eq!(pi_js_compat::js_json::to_value(&state).unwrap(), wire);
}

#[test]
fn parses_every_extension_ui_response_shape() {
    let value: RpcExtensionUiResponse =
        serde_json::from_str(r#"{"type":"extension_ui_response","id":"ui-1","value":"chosen"}"#)
            .expect("response must parse");
    assert_eq!(value.kind, ExtensionUiResponseTag::ExtensionUiResponse);
    assert_eq!(value.id, "ui-1");
    assert_eq!(
        value.payload,
        RpcExtensionUiResponsePayload::Value { value: "chosen".into() }
    );

    let confirmed: RpcExtensionUiResponse =
        serde_json::from_str(r#"{"type":"extension_ui_response","id":"ui-2","confirmed":true}"#)
            .expect("response must parse");
    assert_eq!(
        confirmed.payload,
        RpcExtensionUiResponsePayload::Confirmed { confirmed: true }
    );

    let cancelled: RpcExtensionUiResponse =
        serde_json::from_str(r#"{"type":"extension_ui_response","id":"ui-3","cancelled":true}"#)
            .expect("response must parse");
    assert_eq!(
        cancelled.payload,
        RpcExtensionUiResponsePayload::Cancelled { cancelled: true }
    );
}

#[test]
fn parses_new_rpc_commands_and_serializes_questions_ui_frames() {
    assert_eq!(
        parse(r#"{"type":"call_tool","toolName":"bash","params":{"command":"printf hello"}}"#).body,
        RpcCommandBody::CallTool {
            tool_name: "bash".into(),
            params: pi_js_compat::js_json!({"command":"printf hello"}),
        }
    );
    assert_eq!(parse(r#"{"type":"get_tools"}"#).body, RpcCommandBody::GetTools);
    assert_eq!(
        parse(r#"{"type":"clear_session_name"}"#).body,
        RpcCommandBody::ClearSessionName
    );
    assert_eq!(
        parse(r#"{"type":"list_sessions","scope":"all"}"#).body,
        RpcCommandBody::ListSessions {
            scope: Some(pi_coding_agent::modes::rpc::RpcSessionScope::All),
        }
    );
    assert_eq!(
        parse(r#"{"type":"get_entries","customType":"supervisor-status"}"#).body,
        RpcCommandBody::GetEntries {
            since: None,
            custom_type: Some("supervisor-status".into()),
        }
    );
    assert_eq!(
        parse(r#"{"type":"navigate_tree","entryId":"entry-1","summarize":true,"customInstructions":"focus"}"#).body,
        RpcCommandBody::NavigateTree {
            entry_id: "entry-1".into(),
            summarize: Some(true),
            custom_instructions: Some("focus".into()),
        }
    );
    assert_eq!(
        parse(r#"{"type":"steer_agent","agentId":"agent-1","message":"hello"}"#).body,
        RpcCommandBody::SteerAgent {
            agent_id: "agent-1".into(),
            message: "hello".into(),
        }
    );

    let question = pi_js_compat::js_json!({
        "question":"Pick one?",
        "header":"Choice",
        "options":[{"label":"yes","description":"Do it"}],
        "multiSelect":false
    });
    let request = RpcExtensionUiRequest {
        kind: ExtensionUiRequestTag::ExtensionUiRequest,
        id: "dialog-1".into(),
        payload: RpcExtensionUiRequestPayload::Questions {
            questions: vec![question],
            blocking: Some(true),
            tool_call_id: Some("call-1".into()),
            review: None,
        },
    };
    assert_eq!(
        serde_json::to_string(&request).expect("question request must serialize"),
        r#"{"type":"extension_ui_request","id":"dialog-1","method":"questions","questions":[{"question":"Pick one?","header":"Choice","options":[{"label":"yes","description":"Do it"}],"multiSelect":false}],"blocking":true,"toolCallId":"call-1"}"#
    );

    let reviewed_wire = r#"{"type":"extension_ui_request","id":"dialog-2","method":"questions","questions":[{"question":"Review this?"}],"blocking":true,"toolCallId":"call-2","review":"supervisor"}"#;
    let reviewed: RpcExtensionUiRequest = serde_json::from_str(reviewed_wire).unwrap();
    assert_eq!(serde_json::to_string(&reviewed).unwrap(), reviewed_wire);

    let mut answers = pi_js_compat::js_json::JsObject::new();
    answers.insert("Pick one?".into(), JsValue::String("yes".into()));
    let response = RpcExtensionUiResponse {
        kind: ExtensionUiResponseTag::ExtensionUiResponse,
        id: "dialog-1".into(),
        payload: RpcExtensionUiResponsePayload::Answers {
            answers,
            images: Vec::new(),
        },
    };
    assert_eq!(
        serde_json::to_string(&response).expect("question response must serialize"),
        r#"{"type":"extension_ui_response","id":"dialog-1","answers":{"Pick one?":"yes"}}"#
    );
}

#[test]
fn question_response_with_other_image_round_trips() {
    let wire = r#"{"type":"extension_ui_response","id":"dialog-9","answers":{"Describe the issue?":"crash [image 1]"},"images":[{"question":"Describe the issue?","mimeType":"image/png","data":"iVBORw=="}]}"#;
    let response: RpcExtensionUiResponse = serde_json::from_str(wire).expect("question response with image must parse");
    match &response.payload {
        RpcExtensionUiResponsePayload::Answers { answers, images } => {
            assert_eq!(
                answers["Describe the issue?"],
                JsValue::String("crash [image 1]".into())
            );
            assert_eq!(images.len(), 1);
            assert_eq!(images[0].question, JsString::from("Describe the issue?"));
            assert_eq!(images[0].mime_type, "image/png");
            assert_eq!(&*images[0].data, "iVBORw==");
        }
        payload => panic!("expected Answers payload, got {payload:?}"),
    }
    assert_eq!(
        serde_json::to_string(&response).expect("question response with image must serialize"),
        wire
    );
    // Ordinary flow without images stays byte-identical.
    let plain = r#"{"type":"extension_ui_response","id":"dialog-9","answers":{"Describe the issue?":"crash"}}"#;
    let response: RpcExtensionUiResponse = serde_json::from_str(plain).expect("plain question response must parse");
    assert_eq!(
        serde_json::to_string(&response).expect("plain question response must serialize"),
        plain
    );
}

#[test]
fn compaction_summary_commands_round_trip() {
    for (wire, body) in [
        (
            r#"{"type":"update_compaction_summary","entryId":"compact","summary":"new summary"}"#,
            RpcCommandBody::UpdateCompactionSummary {
                entry_id: "compact".into(),
                summary: "new summary".into(),
            },
        ),
        (
            r#"{"type":"materialize_compaction_summary","entryId":"compact"}"#,
            RpcCommandBody::MaterializeCompactionSummary {
                entry_id: "compact".into(),
            },
        ),
        (
            r#"{"type":"abort_compaction_summary_materialization"}"#,
            RpcCommandBody::AbortCompactionSummaryMaterialization,
        ),
    ] {
        let parsed = parse(wire);
        assert_eq!(parsed.body, body);
        assert_eq!(
            serde_json::to_value(parsed).unwrap(),
            serde_json::from_str::<serde_json::Value>(wire).unwrap()
        );
    }
}

#[test]
fn compaction_summary_materialization_results_round_trip() {
    use pi_coding_agent::modes::rpc::MaterializedSummary;
    for line in [
        r#"{"summary":"first line\nsecond line"}"#,
        r#"{"summary":"raw\ud800"}"#,
        r#"{"aborted":true}"#,
    ] {
        let wire = pi_js_compat::js_json::parse_lossless(line).unwrap();
        let result: MaterializedSummary = pi_js_compat::js_json::from_value(&wire).unwrap();
        assert_eq!(pi_js_compat::js_json::to_value(&result).unwrap(), wire);
    }
}
