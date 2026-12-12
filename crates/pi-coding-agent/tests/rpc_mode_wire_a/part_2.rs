use super::*;

#[test]
fn rpc_external_non_string_command_types_are_rejected_at_ingress() {
    let (mut session, _root) = Session::start();
    for (index, tag) in [
        json!(false),
        json!(17),
        Value::Null,
        json!([1, 2]),
        json!({"label":"x"}),
        json!({"toString":0}),
    ]
    .into_iter()
    .enumerate()
    {
        session.send(&json!({"id":format!("unknown-{index}"),"type":tag}).to_string());

        let native = session.rust.wait_for(|line| line.contains("\"command\":\"parse\""));

        let parsed: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(parsed["command"], "parse");
        assert_eq!(parsed["success"], false);
        assert_eq!(
            parsed["error"],
            "Failed to parse command: expected JSON object with string type"
        );
    }
    session.finish("rpc_external_non_string_command_types_are_rejected_at_ingress");
}

#[test]
fn rpc_external_model_lookup_uses_strict_raw_value_equality() {
    let (mut session, _root) = Session::start();
    let native = session.command(json!({"id":"model-raw","type":"set_model","provider":false,"modelId":"faux-1"}));
    let decoded: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(decoded["error"], "Model not found: false/faux-1");
    session.finish("rpc_external_model_lookup_uses_strict_raw_value_equality");
}

#[test]
fn rpc_external_core_boundaries_reject_instead_of_coercing_or_dropping() {
    let (mut session, _root) = Session::start();
    let cases = [
        (json!({"type":"prompt","message":17}), "prompt.message"),
        (json!({"type":"prompt","message":"x","images":null}), "prompt.images"),
        (
            json!({"type":"prompt","message":"x","streamingBehavior":false}),
            "prompt.streamingBehavior",
        ),
        (json!({"type":"steer","message":17}), "steer.message"),
        (json!({"type":"steer","message":"x","images":17}), "steer.images"),
        (json!({"type":"follow_up","message":17}), "follow_up.message"),
        (
            json!({"type":"follow_up","message":"x","images":17}),
            "follow_up.images",
        ),
        (
            json!({"type":"new_session","parentSession":17}),
            "new_session.parentSession",
        ),
        (
            json!({"type":"set_thinking_level","level":17}),
            "set_thinking_level.level",
        ),
        (
            json!({"type":"set_steering_mode","mode":false}),
            "set_steering_mode.mode",
        ),
        (
            json!({"type":"set_follow_up_mode","mode":false}),
            "set_follow_up_mode.mode",
        ),
        (
            json!({"type":"compact","customInstructions":false}),
            "compact.customInstructions",
        ),
        (
            json!({"type":"set_auto_compaction","enabled":17}),
            "set_auto_compaction.enabled",
        ),
        (json!({"type":"set_auto_retry","enabled":17}), "set_auto_retry.enabled"),
        (json!({"type":"bash","command":false}), "bash.command"),
        (
            json!({"type":"bash","command":"printf x","excludeFromContext":17}),
            "bash.excludeFromContext",
        ),
        (json!({"type":"export_html","outputPath":17}), "export_html.outputPath"),
        (json!({"type":"fork","entryId":false}), "fork.entryId"),
    ];
    for (index, (mut command, field)) in cases.into_iter().enumerate() {
        let id = format!("boundary-{index}");
        command["id"] = json!(id);
        session.rust.send(&command.to_string());
        let response: Value = serde_json::from_str(&session.rust.wait_for_id(&id)).unwrap();
        assert_eq!(response["success"], false);
        let error = response["error"].as_str().unwrap();
        assert!(
            error.contains(field) && error.contains("typed core boundary"),
            "{error}"
        );
    }
    assert_rpc_invalid_choices(&mut session);
    let native = session.command(json!({"id":"image-extra","type":"prompt","message":"x","images":[{"type":"image","data":"YQ==","mimeType":"image/png","extra":1}]}));

    assert_eq!(serde_json::from_str::<Value>(&native).unwrap()["success"], true);

    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    let native = session.command(json!({"id":"image-extra-messages","type":"get_messages"}));

    let response: Value = serde_json::from_str(&native).unwrap();
    let image = response["data"]["messages"][0]["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["type"] == "image")
        .unwrap();
    assert_eq!(
        image,
        &json!({"type":"image","data":"YQ==","mimeType":"image/png","extra":1})
    );
    assert_rpc_image_scalar_errors(&mut session);
    assert_success(&session.command(json!({"id":"still-alive","type":"get_state"})));
    session.finish("rpc_external_core_boundaries_reject_instead_of_coercing_or_dropping");
}

#[test]
fn rpc_external_local_trim_and_since_use_js_operations() {
    let (mut session, _root) = Session::start();
    for (index, name) in [Value::Null, json!(17), json!({}), json!(" \u{a0} raw name \u{feff} ")]
        .into_iter()
        .enumerate()
    {
        let native = session.command(json!({"id":format!("trim-{index}"),"type":"set_session_name","name":name}));
        let response: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(response["success"], index == 3);
    }
    assert!(
        session
            .rust
            .collected
            .iter()
            .any(|line| line.contains(r#""type":"session_info_changed","name":"raw name""#))
    );
    for (index, (since, expected_error)) in [
        (Value::Null, "Entry not found: null"),
        (json!(false), "Entry not found: false"),
        (json!([1, 2]), "Entry not found: 1,2"),
        (json!({"toString":0}), "Cannot convert object to primitive value"),
    ]
    .into_iter()
    .enumerate()
    {
        let line = session.command(json!({"id":format!("since-{index}"),"type":"get_entries","since":since}));
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["success"], false);
        assert_eq!(response["error"], expected_error);
    }
    session.finish("rpc_external_local_trim_and_since_use_js_operations");
}

#[test]
fn rpc_external_falsey_follow_up_images_use_the_first_core_truthiness_test() {
    let (mut session, _root) = Session::start();
    for (index, images) in [Value::Null, json!(false), json!(0), json!("")].into_iter().enumerate() {
        assert_success(
            &session
                .command(json!({"id":format!("images-{index}"),"type":"follow_up","message":"queued","images":images})),
        );
    }
    let state = session.command(json!({"id":"queued-state","type":"get_state"}));
    let state: Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["data"]["pendingMessageCount"], 4);
    session.finish("rpc_external_falsey_follow_up_images_use_the_first_core_truthiness_test");
}

#[test]
fn rpc_external_steer_truthiness_and_export_html_nullish_paths() {
    let (mut session, root) = Session::start();
    assert_success(&session.command(json!({"id":"steer-images","type":"steer","message":"hello","images":false})));

    // Idle steer starts a turn; the next prompt must not race it on either side.

    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    // A new session persists after an assistant entry.
    assert_success(&session.command(json!({"id":"export-entry","type":"prompt","message":"seed export"})));

    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));

    let outputs = [
        (Value::Null, true),
        (json!(false), false),
        (json!(0), false),
        (json!(""), false),
        (json!("relative.html"), true),
    ];
    for (index, (output, expected_success)) in outputs.into_iter().enumerate() {
        let native = session.command(json!({"id":format!("export-{index}"),"type":"export_html","outputPath":output}));
        let native_response: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(native_response["success"], expected_success, "outputPath={output}");
        if !output.is_null() && !output.is_string() {
            assert_eq!(
                native_response["error"],
                "RPC field export_html.outputPath requires a string or null at the typed core boundary"
            );
        }
        if output == json!("relative.html") {
            let expected_path = root.path().join("cwd/relative.html");
            assert_eq!(
                native_response["data"]["path"],
                expected_path.display().to_string(),
                "relative export path uses the session cwd"
            );
        }
    }
    session.finish("rpc_external_steer_truthiness_and_export_html_nullish_paths");
}

#[test]
fn rpc_ui_responses_apply_cancellation_before_value_and_preserve_raw_text() {
    assert_rpc_ui_roundtrip(
        "rpc_ui_responses_apply_cancellation_before_value_and_preserve_raw_text",
        &[
            ("select", r#""cancelled":true,"value":"must-not-return""#),
            ("confirm", r#""cancelled":true,"confirmed":true"#),
            ("input", r#""value":"input-\udc00""#),
            ("editor", r#""cancelled":false,"value":"editor-\ud800""#),
        ],
        r#"{"values":[null,false,"input-\udc00","editor-\ud800"]}"#,
    );
}

#[test]
fn rpc_ui_empty_replies_resolve_missing_field_defaults() {
    assert_rpc_ui_roundtrip(
        "rpc_ui_empty_replies_resolve_missing_field_defaults",
        &[
            ("select", r#""ignored":true"#),
            ("confirm", r#""ignored":true"#),
            ("input", r#""ignored":true"#),
            ("editor", r#""ignored":true"#),
        ],
        r#"{"values":[null,false,null,null]}"#,
    );
}

#[test]
fn rpc_approval_selector_saves_preset_from_client_dialogs() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"selectorProbe":"approval"}"#)]);
    session.send(r#"{"id":"selectors","type":"prompt","message":"/rpc-selectors-fixture"}"#);
    respond_to_rpc_select(&mut session, "Save approval preset to", "global");
    let request = respond_to_rpc_select(&mut session, "Approval preset", "Never Ask/Deny");
    assert!(
        request["options"]
            .as_array()
            .unwrap()
            .contains(&json!("Auto Approve (current)"))
    );
    respond_to_rpc_notification(
        &mut session,
        "Saved approval preset Never Ask/Deny to global settings.",
        "info",
    );
    assert!(
        session
            .rust
            .collected
            .iter()
            .any(|line| line.contains("\"id\":\"selectors\""))
    );
    let native_settings = wait_for_json_field(
        &root.path().join("rust/agent/settings.json"),
        "approvalPreset",
        "never-ask-deny",
    );
    assert_eq!(native_settings["approvalPreset"], "never-ask-deny");
    session.finish("rpc_approval_selector_saves_preset_from_client_dialogs");
}

#[test]
fn rpc_sandbox_selector_saves_session_profile_from_client_dialogs() {
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"selectorProbe":"sandbox"}"#)]);
    session.send(r#"{"id":"seed","type":"prompt","message":"create a persisted session"}"#);
    assert_success(&session.response("seed"));

    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));

    session.send(r#"{"id":"selectors","type":"prompt","message":"/rpc-selectors-fixture"}"#);
    respond_to_rpc_select(&mut session, "Save sandbox profile to", "session");
    let profile_request = respond_to_rpc_select(&mut session, "Sandbox profile", "Workspace Write");
    assert_eq!(profile_request["options"][0], "Inherit global/project (current)");
    respond_to_rpc_notification(
        &mut session,
        "Saved sandbox profile workspace-write to session scope.",
        "info",
    );
    let status_lines = |collected: &[String]| {
        collected
            .iter()
            .filter(|line| line.contains("\"method\":\"setStatus\""))
            .map(|line| session.normalizer.normalize(line))
            .collect::<Vec<_>>()
    };
    let statuses = status_lines(&session.rust.collected);
    assert!(!statuses.is_empty(), "saved profile must update the sandbox status");
    assert!(
        session
            .rust
            .collected
            .iter()
            .any(|line| line.contains("\"id\":\"selectors\""))
    );
    session.finish("rpc_sandbox_selector_saves_session_profile_from_client_dialogs");
}

/// QA r147 EEG F8: choosing Inherit in session scope clears the session profile; the notification
/// says so instead of calling `inherit` a saved profile.
#[test]
fn rpc_sandbox_selector_inherit_reports_the_cleared_session_profile() {
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"selectorProbe":"sandbox"}"#)]);
    session.send(r#"{"id":"seed","type":"prompt","message":"create a persisted session"}"#);
    assert_success(&session.response("seed"));
    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    session.send(r#"{"id":"selectors","type":"prompt","message":"/rpc-selectors-fixture"}"#);
    respond_to_rpc_select(&mut session, "Save sandbox profile to", "session");
    respond_to_rpc_select(&mut session, "Sandbox profile", "Inherit global/project (current)");
    respond_to_rpc_notification(
        &mut session,
        "Cleared the session sandbox profile; the global/project profile applies.",
        "info",
    );
    session.finish("rpc_sandbox_selector_inherit_reports_the_cleared_session_profile");
}

#[test]
fn rpc_questions_dialog_round_trips_answers_and_request_options() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"questionsProbe":true}"#)]);
    session.send(r#"{"id":"questions","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let is_questions_request = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|request| request["type"] == "extension_ui_request" && request["method"] == "questions")
    };

    let native = session.rust.wait_for(is_questions_request);

    let native_request: Value = serde_json::from_str(&native).expect("native questions request");
    assert_eq!(native_request["blocking"], true);
    assert_eq!(native_request["toolCallId"], "tool-42");
    assert_eq!(native_request["questions"][0]["question"], "Favorite color?");
    assert_eq!(native_request["questions"][0]["options"][0]["preview"], "#0000ff");
    session.send(&format!(
        r#"{{"type":"extension_ui_response","id":{},"answers":{{"Favorite color?":"Blue"}}}}"#,
        native_request["id"]
    ));

    let expected = r#"{"answers":{"Favorite color?":"Blue"},"cancelled":false}"#;

    let report_path = root.path().join("rust/state/questions-report.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !report_path.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(report_path.exists(), "question response must settle the extension call");
    assert_eq!(std::fs::read_to_string(report_path).unwrap(), expected);

    assert_success(&session.response("questions"));
    session.finish("rpc_questions_dialog_round_trips_answers_and_request_options");
}

#[test]
fn rpc_queued_questions_preserve_request_and_result_bytes() {
    let (mut session, _root) = Session::start_with(&[
        ("PI_HARNESS_TOOLS_JSON", r#"["ask_questions"]"#),
        ("PI_HARNESS_TRANSCRIPT_MODEL", "faux-1"),
    ]);
    session.send(concat!(
        r#"{"id":"ordered-questions","type":"call_tool","toolName":"ask_questions","params":{"blocking":false,"questions":["#,
        r#"{"header":"Schedule","question":"Which day?"},"#,
        r#"{"question":"Which city?","header":"Place","options":[{"description":"North","label":"York"},{"label":"Bath"}]}"#,
        r#"],"metadata":{"z":1,"a":2}}}"#,
    ));
    let capture = |harness: &mut ModeHarness| {
        let is_dialog = |line: &str| line.contains(r#""method":"questions""#);
        let response = harness.wait_for_id("ordered-questions");
        let dialog = harness
            .collected
            .iter()
            .find(|line| is_dialog(line))
            .cloned()
            .unwrap_or_else(|| harness.wait_for(is_dialog));
        let request: Value = serde_json::from_str(&dialog).unwrap();
        assert_eq!(request["toolCallId"], "rpc-tool:ordered-questions");
        harness.send(
            &json!({"type":"extension_ui_response","id":request["id"],"answers":{"Which day?":"Monday","Which city?":"York"}})
                .to_string(),
        );
        [session.normalizer.normalize(&dialog), response]
    };
    let native = capture(&mut session.rust);
    let response: Value = serde_json::from_str(&native[1]).unwrap();
    assert_eq!(response["data"]["result"]["details"]["queued"], true);
    session.rust.wait_for(|line| line.contains(r#""type":"agent_settled""#));
    session.finish("rpc_queued_questions_preserve_request_and_result_bytes");
}

#[test]
fn rpc_supervisor_question_review_dialog_wire() {
    let (mut session, _root) = Session::start_with(&[(
        "PI_HARNESS_RPC_FIXTURE",
        r#"{"questionsProbe":true,"questionsReview":true}"#,
    )]);
    session.send(r#"{"id":"question","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let is_request = |line: &str| serde_json::from_str::<Value>(line).is_ok_and(|value| value["method"] == "questions");

    let native = session.rust.wait_for(is_request);

    let request: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(request["review"], "supervisor");
    session.send(
        &json!({"type":"extension_ui_response","id":request["id"],"answers":{"Favorite color?":"Blue"}}).to_string(),
    );
    assert_success(&session.response("question"));
    session.finish("rpc_supervisor_question_review_dialog_wire");
}

#[test]
fn rpc_supervisor_escalation_updates_the_open_dialog() {
    let (mut session, _root) = Session::start_with(&[(
        "PI_HARNESS_RPC_FIXTURE",
        r#"{"questionsProbe":true,"questionsReview":true,"questionsEscalate":true}"#,
    )]);
    session.send(r#"{"id":"question","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let is_request = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|value| value["type"] == "extension_ui_request" && value["method"] == "questions")
    };

    let native_request = session.rust.wait_for(is_request);

    let is_escalation = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|value| value["type"] == "extension_ui_update" && value["review"] == "escalated")
    };

    let native_update = session.rust.wait_for(is_escalation);

    let native_request: Value = serde_json::from_str(&native_request).expect("native questions request");
    let native_update: Value = serde_json::from_str(&native_update).expect("native escalation update");
    assert_eq!(native_update["id"], native_request["id"]);
    session.rust.send(
        &json!({"type":"extension_ui_response","id":native_request["id"],"answers":{"Favorite color?":"Blue"}})
            .to_string(),
    );
    assert_success(&session.response("question"));
    session.finish("rpc_supervisor_escalation_updates_the_open_dialog");
}
