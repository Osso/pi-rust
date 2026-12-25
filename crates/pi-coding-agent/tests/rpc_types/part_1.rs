use super::*;

#[test]
fn parses_every_prompting_command() {
    let prompt = parse(
        r#"{"id":"a","type":"prompt","message":"hi","images":[{"type":"image","data":"AA==","mimeType":"image/png"}],"streamingBehavior":"followUp"}"#,
    );
    assert_eq!(prompt.id.as_ref(), Some(&JsString::from("a")));
    assert_eq!(
        prompt.body,
        RpcCommandBody::Prompt {
            message: "hi".into(),
            images: Some(vec![ImageContent::new("AA==", "image/png")]),
            streaming_behavior: Some(StreamingBehavior::FollowUp),
        }
    );

    assert_eq!(
        parse(r#"{"type":"steer","message":"s"}"#).body,
        RpcCommandBody::Steer {
            message: "s".into(),
            images: None,
        }
    );
    assert_eq!(
        parse(r#"{"type":"follow_up","message":"f"}"#).body,
        RpcCommandBody::FollowUp {
            message: "f".into(),
            images: None,
        }
    );
    assert_eq!(parse(r#"{"type":"abort"}"#).body, RpcCommandBody::Abort);
    assert_eq!(parse(r#"{"type":"interrupt"}"#).body, RpcCommandBody::Interrupt);
    assert_eq!(
        parse(r#"{"type":"new_session","parentSession":"/tmp/parent.jsonl"}"#).body,
        RpcCommandBody::NewSession {
            parent_session: Some("/tmp/parent.jsonl".into()),
        }
    );
    assert_eq!(
        parse(r#"{"type":"new_session"}"#).body,
        RpcCommandBody::NewSession { parent_session: None }
    );
}

#[test]
fn parses_every_state_model_and_thinking_command() {
    assert_eq!(parse(r#"{"type":"get_state"}"#).body, RpcCommandBody::GetState);
    assert_eq!(
        parse(r#"{"type":"set_model","provider":"anthropic","modelId":"m"}"#).body,
        RpcCommandBody::SetModel {
            provider: "anthropic".into(),
            model_id: "m".into(),
        }
    );
    assert_eq!(
        parse(r#"{"type":"cycle_model"}"#).body,
        RpcCommandBody::CycleModel { direction: None }
    );
    assert_eq!(
        parse(r#"{"type":"get_available_models"}"#).body,
        RpcCommandBody::GetAvailableModels
    );
    assert_eq!(
        parse(r#"{"type":"set_thinking_level","level":"xhigh"}"#).body,
        RpcCommandBody::SetThinkingLevel {
            level: ThinkingLevel::XHigh,
        }
    );
    assert_eq!(
        parse(r#"{"type":"cycle_thinking_level"}"#).body,
        RpcCommandBody::CycleThinkingLevel
    );
    // Frozen rpc-types.ts:20-79 has no available-thinking-level command.
    assert!(serde_json::from_str::<RpcCommand>(r#"{"type":"get_available_thinking_levels"}"#).is_err());
}

#[test]
fn cycle_model_direction_wire_round_trip_and_validation() {
    for (line, direction) in [
        (r#"{"type":"cycle_model"}"#, None),
        (
            r#"{"type":"cycle_model","direction":"forward"}"#,
            Some(CycleDirection::Forward),
        ),
        (
            r#"{"type":"cycle_model","direction":"backward"}"#,
            Some(CycleDirection::Backward),
        ),
    ] {
        let body = parse(line).body;
        assert_eq!(body, RpcCommandBody::CycleModel { direction });
        assert_eq!(serialize_command(body, None), line);
    }
    for direction in [json!("sideways"), json!(17), Value::Null] {
        let line = json!({"type":"cycle_model","direction":direction}).to_string();
        let error = serde_json::from_str::<RpcCommand>(&line).unwrap_err();
        assert!(error.to_string().contains("direction"), "{error}");
    }
}

#[test]
fn parses_every_queue_compaction_retry_and_bash_command() {
    assert_eq!(
        parse(r#"{"type":"set_steering_mode","mode":"one-at-a-time"}"#).body,
        RpcCommandBody::SetSteeringMode {
            mode: QueueMode::OneAtATime,
        }
    );
    assert_eq!(
        parse(r#"{"type":"set_follow_up_mode","mode":"all"}"#).body,
        RpcCommandBody::SetFollowUpMode { mode: QueueMode::All }
    );
    assert_eq!(
        parse(r#"{"type":"compact","customInstructions":"focus"}"#).body,
        RpcCommandBody::Compact {
            custom_instructions: Some(JsString::from("focus")),
        }
    );
    assert_eq!(
        parse(r#"{"type":"compact"}"#).body,
        RpcCommandBody::Compact {
            custom_instructions: None,
        }
    );
    assert_eq!(
        parse(r#"{"type":"set_auto_compaction","enabled":false}"#).body,
        RpcCommandBody::SetAutoCompaction { enabled: false }
    );
    assert_eq!(
        parse(r#"{"type":"set_auto_retry","enabled":true}"#).body,
        RpcCommandBody::SetAutoRetry { enabled: true }
    );
    assert_eq!(parse(r#"{"type":"abort_retry"}"#).body, RpcCommandBody::AbortRetry);
    assert_eq!(
        parse(r#"{"type":"bash","command":"echo hi","excludeFromContext":true}"#).body,
        RpcCommandBody::Bash {
            command: JsString::from("echo hi"),
            exclude_from_context: Some(true),
        }
    );
    assert_eq!(parse(r#"{"type":"abort_bash"}"#).body, RpcCommandBody::AbortBash);
    assert_eq!(
        parse(r#"{"type":"detach_running_tool"}"#).body,
        RpcCommandBody::DetachRunningTool
    );
}

#[test]
fn parses_every_session_message_and_command_query() {
    assert_eq!(
        parse(r#"{"type":"get_session_stats"}"#).body,
        RpcCommandBody::GetSessionStats
    );
    assert_eq!(
        parse(r#"{"type":"export_html","outputPath":"/tmp/out.html"}"#).body,
        RpcCommandBody::ExportHtml {
            output_path: Some("/tmp/out.html".into()),
        }
    );
    assert_eq!(
        parse(r#"{"type":"switch_session","sessionPath":"/tmp/s.jsonl"}"#).body,
        RpcCommandBody::SwitchSession {
            session_path: "/tmp/s.jsonl".into(),
        }
    );
    assert_eq!(
        parse(r#"{"type":"fork","entryId":"e1"}"#).body,
        RpcCommandBody::Fork { entry_id: "e1".into() }
    );
    assert_eq!(parse(r#"{"type":"clone"}"#).body, RpcCommandBody::Clone);
    assert_eq!(
        parse(r#"{"type":"get_fork_messages"}"#).body,
        RpcCommandBody::GetForkMessages
    );
    assert_eq!(
        parse(r#"{"type":"get_entries","since":"e0"}"#).body,
        RpcCommandBody::GetEntries {
            since: Some("e0".into()),
            custom_type: None,
        }
    );
    assert_eq!(
        parse(r#"{"type":"get_entries"}"#).body,
        RpcCommandBody::GetEntries {
            since: None,
            custom_type: None,
        }
    );
    assert_eq!(parse(r#"{"type":"get_tree"}"#).body, RpcCommandBody::GetTree);
    assert_eq!(
        parse(r#"{"type":"get_last_assistant_text"}"#).body,
        RpcCommandBody::GetLastAssistantText
    );
    assert_eq!(
        parse(r#"{"type":"set_session_name","name":"Name"}"#).body,
        RpcCommandBody::SetSessionName {
            name: JsString::from("Name"),
        }
    );
    assert_eq!(parse(r#"{"type":"get_messages"}"#).body, RpcCommandBody::GetMessages);
    assert_eq!(parse(r#"{"type":"get_commands"}"#).body, RpcCommandBody::GetCommands);
}

#[test]
fn serializes_command_bodies_with_ts_field_order_and_omits_undefined_fields() {
    assert_eq!(
        serialize_command(
            RpcCommandBody::Prompt {
                message: "hi".into(),
                images: None,
                streaming_behavior: None,
            },
            Some("req_1"),
        ),
        r#"{"type":"prompt","message":"hi","id":"req_1"}"#
    );
    assert_eq!(serialize_command(RpcCommandBody::Abort, None), r#"{"type":"abort"}"#);
    assert_eq!(
        serialize_command(
            RpcCommandBody::SetModel {
                provider: "anthropic".into(),
                model_id: "m".into(),
            },
            None,
        ),
        r#"{"type":"set_model","provider":"anthropic","modelId":"m"}"#
    );
    assert_eq!(
        serialize_command(
            RpcCommandBody::SetThinkingLevel {
                level: ThinkingLevel::High,
            },
            None,
        ),
        r#"{"type":"set_thinking_level","level":"high"}"#
    );
    assert_eq!(
        serialize_command(
            RpcCommandBody::Bash {
                command: JsString::from("ls"),
                exclude_from_context: Some(false),
            },
            None,
        ),
        r#"{"type":"bash","command":"ls","excludeFromContext":false}"#
    );
    assert_eq!(
        serialize_command(
            RpcCommandBody::ExportHtml {
                output_path: Some("/tmp/a.html".into()),
            },
            None,
        ),
        r#"{"type":"export_html","outputPath":"/tmp/a.html"}"#
    );
}

#[test]
fn serializes_session_state_in_ts_field_order_and_omits_undefined_fields() {
    let full = RpcSessionState {
        model: Some(model()),
        model_error: None,
        thinking_level: ThinkingLevel::Medium,
        is_streaming: false,
        is_compacting: true,
        steering_mode: QueueMode::All,
        follow_up_mode: QueueMode::OneAtATime,
        session_file: Some("/tmp/session.jsonl".into()),
        session_id: "session-1".into(),
        session_name: Some(JsString::from("Name")),
        auto_compaction_enabled: true,
        message_count: 3.0,
        pending_message_count: 2.0,
        extension_statuses: Default::default(),
        goal: None,
    };
    let value: Value = serde_json::to_value(&full).expect("state must serialize");
    let keys: Vec<&str> = value
        .as_object()
        .expect("state must be an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        vec![
            "model",
            "thinkingLevel",
            "isStreaming",
            "isCompacting",
            "steeringMode",
            "followUpMode",
            "sessionFile",
            "sessionId",
            "sessionName",
            "autoCompactionEnabled",
            "messageCount",
            "pendingMessageCount",
            "extensionStatuses",
        ]
    );
    assert_eq!(value["thinkingLevel"], json!("medium"));
    assert_eq!(value["steeringMode"], json!("all"));
    assert_eq!(value["followUpMode"], json!("one-at-a-time"));
    assert_eq!(value["messageCount"], json!(3));
    assert_eq!(value["model"]["provider"], json!("anthropic"));

    let minimal = RpcSessionState {
        model: None,
        session_file: None,
        session_name: None,
        ..full
    };
    let value: Value = serde_json::to_value(&minimal).expect("state must serialize");
    assert_eq!(value.as_object().expect("state must be an object").keys().len(), 10);
    assert!(value.get("model").is_none());
    assert!(value.get("sessionFile").is_none());
    assert!(value.get("sessionName").is_none());

    let model_less = RpcSessionState {
        model: None,
        model_error: Some(JsString::from(
            "Could not restore model gone/missing-model: it is not in the model registry. Select a model.",
        )),
        ..minimal
    };
    let value: Value = serde_json::to_value(&model_less).expect("model-less state must serialize");
    let keys: Vec<&str> = value.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys.first(), Some(&"modelError"));
    assert_eq!(
        value["modelError"],
        json!("Could not restore model gone/missing-model: it is not in the model registry. Select a model.")
    );
    assert!(value.get("model").is_none());
    assert_eq!(serde_json::from_value::<RpcSessionState>(value).unwrap(), model_less);
}

#[test]
fn serializes_slash_commands_and_omits_absent_descriptions() {
    let command = RpcSlashCommand {
        name: JsString::from("skill:review"),
        description: Some(JsString::from("Review code")),
        source: RpcSlashCommandSource::Skill,
        source_info: source_info(),
    };
    assert_eq!(
        serde_json::to_string(&command).expect("command must serialize"),
        r#"{"name":"skill:review","description":"Review code","source":"skill","sourceInfo":{"path":"/tmp/command.ts","source":"test","scope":"project","origin":"top-level"}}"#
    );

    let command = RpcSlashCommand {
        description: None,
        source: RpcSlashCommandSource::Extension,
        ..command
    };
    assert_eq!(
        serde_json::to_string(&command).expect("command must serialize"),
        r#"{"name":"skill:review","source":"extension","sourceInfo":{"path":"/tmp/command.ts","source":"test","scope":"project","origin":"top-level"}}"#
    );
}

#[test]
fn serializes_response_envelopes_in_ts_field_order() {
    assert_eq!(
        serde_json::to_string(&RpcResponse::success(Some(JsString::from("req_1")), "prompt"))
            .expect("response must serialize"),
        r#"{"id":"req_1","type":"response","command":"prompt","success":true}"#
    );
    assert_eq!(
        serde_json::to_string(&RpcResponse::success(None, "abort")).expect("response must serialize"),
        r#"{"type":"response","command":"abort","success":true}"#
    );
    assert_eq!(
        serde_json::to_string(&RpcResponse::success_with_data(
            Some(JsString::from("req_2")),
            "cycle_model",
            JsValue::from(Value::Null),
        ))
        .expect("response must serialize"),
        r#"{"id":"req_2","type":"response","command":"cycle_model","success":true,"data":null}"#
    );
    assert_eq!(
        serde_json::to_string(&RpcResponse::error(Some(JsString::from("req_3")), "fork", "boom",))
            .expect("response must serialize"),
        r#"{"id":"req_3","type":"response","command":"fork","success":false,"error":"boom"}"#
    );
    assert_eq!(
        serde_json::to_string(&RpcResponse::error(None, "parse", "bad json")).expect("response must serialize"),
        r#"{"type":"response","command":"parse","success":false,"error":"bad json"}"#
    );
}
