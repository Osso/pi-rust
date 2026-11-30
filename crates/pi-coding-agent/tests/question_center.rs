//! Reciprocal service proofs for stored question listing, answers, revisions, and user asks.

use crate::shared_oracle as oracle;
use pi_coding_agent::core::session_control_db::{
    PostSupervisorRequestInput, PostUserQuestionInput, RuntimeMailboxMessage, SupervisorReplyRoute,
    SupervisorRequestKind, UserQuestionStatus, claim_next_supervisor_request, complete_supervisor_request,
    list_runtime_mailbox_messages, list_user_questions, post_supervisor_request, post_user_question,
    read_user_question, record_user_question_answer,
};
use pi_coding_agent::questions::question_center::{
    AgentQuestionState, AnswerOutcome, QuestionCenter, QuestionEntry, SessionAddress, answer_agent_question, ask_agent,
    list_question_entries, list_session_names, panel_questions, read_question_entry,
};
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

const QUESTION: &str = "Which test runner should this project use?";
const DEADLINE: &str = "9999-12-31T23:59:59.999Z";
const ANSWER: &str = "Use vitest.";

fn database() -> (tempfile::TempDir, String) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("UTF-8 fixture path")
        .to_owned();
    (directory, path)
}

fn center(path: &str) -> QuestionCenter {
    QuestionCenter {
        control_db_path: path.into(),
        supervisor_session_id: Some("supervisor-local".into()),
    }
}

fn source_call(ts: &mut oracle::TsOracle, request: Value) -> Value {
    let response = ts.request(&request);
    assert!(response.get("error").is_none(), "{response}");
    response["value"].clone()
}

fn source_wire(ts: &mut oracle::TsOracle, request: Value) -> String {
    source_call(ts, request).as_str().expect("source JSON wire").to_owned()
}

fn start_source() -> oracle::TsOracle {
    oracle::TsOracle::spawn(
        "question-center-oracle.mts",
        "packages/coding-agent/src/questions/question-center.ts",
    )
}

fn question_payload() -> JsObject {
    js_json::parse_lossless(
        json!({
            "questions":[{"question":QUESTION,"header":"Tests","options":[{"label":"vitest"},{"label":"jest"}]}]
        })
        .to_string(),
    )
    .unwrap()
    .as_object()
    .unwrap()
    .clone()
}

fn route(session_id: &str, request_id: &str, host: Option<&str>) -> SupervisorReplyRoute {
    SupervisorReplyRoute {
        session_id: session_id.into(),
        agent_id: None,
        request_id: request_id.into(),
        host: host.map(JsString::from),
    }
}

fn post_native_agent_question(
    path: &str,
    sender_session_id: &str,
    route_request_id: &str,
    host: Option<&str>,
    response: Option<Value>,
) -> i64 {
    let route = route(sender_session_id, route_request_id, host);
    let id = post_supervisor_request(
        path,
        &PostSupervisorRequestInput {
            sender_session_id: sender_session_id.into(),
            project_id: "question-center-test".into(),
            kind: SupervisorRequestKind::Question,
            payload: question_payload(),
            reply_to: Some(js_json::to_value(&route).unwrap()),
            deadline_at: DEADLINE.to_owned(),
        },
    )
    .unwrap();
    if let Some(response) = response {
        let token = JsString::from(format!("claim-{route_request_id}"));
        let claimed = claim_next_supervisor_request(path, &token).unwrap().unwrap();
        assert_eq!(claimed.id, id);
        complete_supervisor_request(
            path,
            id,
            &token,
            &js_json::parse_lossless(response.to_string()).unwrap(),
        )
        .unwrap();
    }
    id
}

fn set_created_at(path: &str, table: &str, id: i64, created_at: &str) {
    assert!(matches!(table, "supervisor_requests" | "user_questions"));
    let connection = Connection::open(path).unwrap();
    connection
        .execute(
            &format!("UPDATE {table} SET created_at = ? WHERE id = ?"),
            params![created_at, id],
        )
        .unwrap();
}

fn object_wire(value: &JsValue) -> String {
    js_json::stringify_lossless(value)
}

fn entries_wire(entries: &[QuestionEntry]) -> String {
    object_wire(&JsValue::Array(
        entries.iter().map(QuestionEntry::to_js_value).collect(),
    ))
}

fn message_for<'a>(messages: &'a [RuntimeMailboxMessage], id: &str) -> &'a RuntimeMailboxMessage {
    messages
        .iter()
        .find(|message| message.store_ref.message_id == id)
        .unwrap_or_else(|| panic!("mailbox message {id} is missing"))
}

fn question_answers(answer: &str) -> JsObject {
    JsObject::from([(QUESTION.into(), JsValue::String(answer.into()))])
}

fn answer_response(answer: &str) -> Value {
    json!({
        "kind":"answer",
        "answers":{(QUESTION):{"answer":answer,"reason":"Existing project evidence."}},
        "answeredBy":"supervisor"
    })
}

#[test]
fn agent_question_entries_keep_blocking_and_fall_back_to_the_entry_reference() {
    let (_directory, path) = database();
    let mut ts = start_source();
    let source_id = source_call(
        &mut ts,
        json!({
            "id": 1,
            "op": "seedAgent",
            "path": path,
            "senderSessionId": "source-agent",
            "blocking": true,
            "noReplyTo": true,
        }),
    )
    .as_i64()
    .expect("source question ID");
    let mut payload = question_payload();
    payload.insert("blocking".into(), JsValue::Bool(true));
    let native_id = post_supervisor_request(
        &path,
        &PostSupervisorRequestInput {
            sender_session_id: "native-agent".into(),
            project_id: "question-center-test".into(),
            kind: SupervisorRequestKind::Question,
            payload,
            reply_to: None,
            deadline_at: DEADLINE.to_owned(),
        },
    )
    .unwrap();
    let token = JsString::from("claim-native-no-route");
    claim_next_supervisor_request(&path, &token)
        .unwrap()
        .expect("claim request");
    let response = js_json::parse_lossless(r#"{"kind":"escalate","reason":"The user must decide."}"#)
        .expect("escalation response is valid JSON");
    complete_supervisor_request(&path, native_id, &token, &response).unwrap();

    let native_entries = list_question_entries(&center(&path)).unwrap();
    let source_entries = source_wire(&mut ts, json!({"id": 2, "op": "list", "path": path, "wire": true}));
    assert_eq!(entries_wire(&native_entries), source_entries);
    let native_reference = JsString::from(format!("a{native_id}"));
    let QuestionEntry::Agent(native_entry) = native_entries
        .iter()
        .find(|entry| entry.ref_id() == &native_reference)
        .expect("native question is listed")
    else {
        panic!("native reference resolves to an agent question")
    };
    assert_eq!(native_entry.tool_call_id, native_reference);
    assert!(native_entry.blocking);
    assert_eq!(source_id, 1);
}

fn assert_question_entry_reads_match_source(
    path: &str,
    ts: &mut oracle::TsOracle,
    source_agent_id: i64,
    native_agent_id: i64,
    source_user_id: i64,
    native_user_id: i64,
) {
    for reference in [
        format!("a{source_agent_id}"),
        format!("a{native_agent_id}"),
        format!("u{source_user_id}"),
        format!("u{native_user_id}"),
    ] {
        let native = read_question_entry(&center(path), &JsString::from(reference.as_str()))
            .unwrap()
            .to_js_value();
        let source = source_wire(
            ts,
            json!({"id":4,"op":"read","path":path,"ref":reference,"supervisorSessionId":"supervisor-local","wire":true}),
        );
        assert_eq!(object_wire(&native), source, "reference {reference}");
    }

    let native_error = read_question_entry(&center(path), &"bad".into()).unwrap_err();
    let source_error = ts.request(&json!({"id":5,"op":"read","path":path,"ref":"bad"}));
    assert_eq!(
        native_error.message().to_utf8_lossy(),
        source_error["error"].as_str().unwrap()
    );
}

#[test]
fn question_entry_listing_and_reference_reads_match_frozen_source() {
    let (_directory, path) = database();
    let mut ts = start_source();
    let source_agent_id = source_call(
        &mut ts,
        json!({"id":1,"op":"seedAgent","path":path,"senderSessionId":"remote-agent","routeRequestId":"source-question","host":"build-host"}),
    )
    .as_i64()
    .expect("source question ID");
    let native_agent_id = post_native_agent_question(
        &path,
        "local-agent",
        "native-question",
        None,
        Some(answer_response("Use jest.")),
    );
    let mut tui_payload = question_payload();
    tui_payload.insert("inbox".into(), JsValue::Bool(true));
    let tui_agent_id = post_supervisor_request(
        &path,
        &PostSupervisorRequestInput {
            sender_session_id: "tui-agent".into(),
            project_id: "question-center-test".into(),
            kind: SupervisorRequestKind::Question,
            payload: tui_payload,
            reply_to: Some(js_json::to_value(&route("tui-agent", "tui-question", None)).unwrap()),
            deadline_at: DEADLINE.to_owned(),
        },
    )
    .unwrap();
    let source_user_id = source_call(
        &mut ts,
        json!({"id":2,"op":"seedUser","path":path,"target":{"sessionId":"remote-user","host":"build-host"},"question":"Which deployment target?"}),
    )
    .as_i64()
    .expect("source user question ID");
    record_user_question_answer(&path, source_user_id, &"Use staging.".into()).unwrap();
    let native_user_id = post_user_question(
        &path,
        &PostUserQuestionInput {
            target_host: None,
            target_session_id: "local-user".into(),
            question: "Which monitoring system?".into(),
            parent_id: None,
        },
    )
    .unwrap();

    let now_ms = pi_js_compat::date::js_now_millis() as i64;
    for (table, id, hours_ago) in [
        ("supervisor_requests", source_agent_id, 3),
        ("supervisor_requests", native_agent_id, 1),
        ("supervisor_requests", tui_agent_id, 5),
        ("user_questions", source_user_id, 2),
        ("user_questions", native_user_id, 4),
    ] {
        let created_at = pi_coding_agent::utils::iso_time::format_iso_millis(now_ms - hours_ago * 60 * 60 * 1_000);
        set_created_at(&path, table, id, &created_at);
    }

    let native_entries = list_question_entries(&center(&path)).unwrap();
    let source_list = source_wire(
        &mut ts,
        json!({"id":3,"op":"list","path":path,"supervisorSessionId":"supervisor-local","wire":true}),
    );
    assert_eq!(entries_wire(&native_entries), source_list);
    assert_eq!(
        native_entries[0].ref_id(),
        &JsString::from(format!("a{native_agent_id}"))
    );
    assert!(matches!(
        &native_entries[0],
        QuestionEntry::Agent(agent) if agent.state == AgentQuestionState::Answered
    ));
    let tui_entry = native_entries
        .iter()
        .find(|entry| entry.ref_id() == &JsString::from(format!("a{tui_agent_id}")))
        .expect("TUI request remains in the complete question-center listing")
        .to_js_value();
    assert_eq!(tui_entry.get("inbox"), Some(&JsValue::Bool(true)));
    let QuestionEntry::Agent(panel_entry) = &native_entries[0] else {
        panic!("latest entry is an agent question")
    };
    assert_eq!(panel_questions(panel_entry).unwrap().len(), 1);
    let mut invalid_panel_entry = panel_entry.clone();
    invalid_panel_entry.questions = Some(JsValue::Array(Vec::new()));
    assert!(panel_questions(&invalid_panel_entry).is_err());

    assert_question_entry_reads_match_source(
        &path,
        &mut ts,
        source_agent_id,
        native_agent_id,
        source_user_id,
        native_user_id,
    );

    assert_eq!(
        read_user_question(&path, source_user_id).unwrap().unwrap().status,
        UserQuestionStatus::Answered
    );
    assert_eq!(list_user_questions(&path).unwrap().len(), 2);
}

#[test]
fn answers_and_revisions_match_source_and_queue_mail() {
    let (_directory, path) = database();
    let mut ts = start_source();
    let source_open_id = source_call(
        &mut ts,
        json!({"id":1,"op":"seedAgent","path":path,"senderSessionId":"source-asker","routeRequestId":"source-open","host":"remote-host"}),
    )
    .as_i64()
    .unwrap();
    let native_open_id = post_native_agent_question(
        &path,
        "native-asker",
        "native-open",
        Some("remote-host"),
        Some(json!({"kind":"escalate","reason":"Need user input."})),
    );
    let center = center(&path);
    let answers = question_answers(ANSWER);
    assert_eq!(
        source_call(
            &mut ts,
            json!({"id":2,"op":"answer","path":path,"ref":format!("a{source_open_id}"),"supervisorSessionId":"supervisor-local","answers":{(QUESTION):ANSWER}}),
        ),
        json!("answered")
    );
    let QuestionEntry::Agent(native_open) = read_question_entry(&center, &format!("a{native_open_id}").into()).unwrap()
    else {
        panic!("native open question entry")
    };
    assert_eq!(
        answer_agent_question(&center, &native_open, &answers).unwrap(),
        AnswerOutcome::Answered
    );

    let source_answered_id = source_call(
        &mut ts,
        json!({"id":3,"op":"seedAgent","path":path,"senderSessionId":"source-reviser","routeRequestId":"source-revision","response":answer_response("Use jest.")}),
    )
    .as_i64()
    .unwrap();
    let native_answered_id = post_native_agent_question(
        &path,
        "native-reviser",
        "native-revision",
        None,
        Some(answer_response("Use npm test.")),
    );
    assert_eq!(
        source_call(
            &mut ts,
            json!({"id":4,"op":"answer","path":path,"ref":format!("a{source_answered_id}"),"supervisorSessionId":"supervisor-local","answers":{(QUESTION):ANSWER}}),
        ),
        json!("revised")
    );
    let QuestionEntry::Agent(native_answered) =
        read_question_entry(&center, &format!("a{native_answered_id}").into()).unwrap()
    else {
        panic!("native answered question entry")
    };
    assert_eq!(
        answer_agent_question(&center, &native_answered, &answers).unwrap(),
        AnswerOutcome::Revised
    );

    let native_entries = list_question_entries(&center).unwrap();
    let source_list = source_wire(
        &mut ts,
        json!({"id":5,"op":"list","path":path,"supervisorSessionId":"supervisor-local","wire":true}),
    );
    assert_eq!(entries_wire(&native_entries), source_list);

    let native_messages = list_runtime_mailbox_messages(&path).unwrap();
    let source_messages = source_wire(&mut ts, json!({"id":6,"op":"mail","path":path,"wire":true}));
    assert_eq!(
        object_wire(&js_json::to_value(&native_messages).unwrap()),
        source_messages
    );
    assert_answer_and_revision_mail(&native_messages);
}

fn assert_answer_and_revision_mail(
    native_messages: &[pi_coding_agent::core::session_control_db::RuntimeMailboxMessage],
) {
    for request_id in ["source-open", "native-open"] {
        let route = route(
            if request_id.starts_with("source") {
                "source-asker"
            } else {
                "native-asker"
            },
            request_id,
            Some("remote-host"),
        );
        let message_id = format!(
            "supervisor_response:{}:answer",
            pi_coding_agent::core::supervisor_mail::supervisor_route_key(&route).to_utf8_lossy()
        );
        assert_eq!(
            message_for(native_messages, &message_id).kind,
            pi_coding_agent::core::session_control_db::RuntimeMailboxMessageKind::Reply
        );
    }
    for (sender, request_id) in [
        ("source-reviser", "source-revision"),
        ("native-reviser", "native-revision"),
    ] {
        let correction_route = route(sender, request_id, None);
        let correction_prefix = JsString::from(format!(
            "supervisor_correction:{}:",
            pi_coding_agent::core::supervisor_mail::supervisor_route_key(&correction_route).to_utf8_lossy()
        ));
        assert!(native_messages.iter().any(|message| {
            message.store_ref.message_id.starts_with(correction_prefix.clone())
                && message.body.to_utf8_lossy().contains("User revised answers (request")
                && message
                    .body
                    .to_utf8_lossy()
                    .contains("- Which test runner should this project use? → Use vitest.")
        }));
    }
}

#[test]
fn asking_and_following_up_preserves_the_stored_target() {
    let (_directory, path) = database();
    let mut ts = start_source();
    let center = center(&path);
    let source_entry = source_call(
        &mut ts,
        json!({"id":1,"op":"ask","path":path,"target":{"sessionId":"source-target","host":"remote-host"},"question":"  Which branch should I use?  ","supervisorSessionId":"supervisor-local"}),
    );
    let native_entry = ask_agent(
        &center,
        &SessionAddress {
            session_id: "native-target".into(),
            host: Some("remote-host".into()),
        },
        &"  Which branch should I use?  ".into(),
        None,
    )
    .unwrap();
    assert_eq!(native_entry.session.session_id, "native-target");
    assert_eq!(native_entry.session.host.as_ref(), Some(&JsString::from("remote-host")));
    let source_list = source_wire(
        &mut ts,
        json!({"id":2,"op":"list","path":path,"supervisorSessionId":"supervisor-local","wire":true}),
    );
    assert_eq!(entries_wire(&list_question_entries(&center).unwrap()), source_list);
    assert_eq!(source_entry["question"], "Which branch should I use?");

    let parent_id = post_user_question(
        &path,
        &PostUserQuestionInput {
            target_host: Some("farm-host".into()),
            target_session_id: "parent-target".into(),
            question: "Parent question".into(),
            parent_id: None,
        },
    )
    .unwrap();
    record_user_question_answer(&path, parent_id, &"Parent answer".into()).unwrap();
    let QuestionEntry::User(parent) = read_question_entry(&center, &format!("u{parent_id}").into()).unwrap() else {
        panic!("stored parent should be a user question")
    };

    let source_follow_up = source_call(
        &mut ts,
        json!({"id":3,"op":"ask","path":path,"parentRef":format!("u{parent_id}"),"target":{"sessionId":"ignored-target","host":"ignored-host"},"question":"  Follow-up?  "}),
    );
    let native_follow_up = ask_agent(
        &center,
        &SessionAddress {
            session_id: "ignored-target".into(),
            host: Some("ignored-host".into()),
        },
        &"  Follow-up?  ".into(),
        Some(&parent),
    )
    .unwrap();
    assert_eq!(native_follow_up.session.session_id, "parent-target");
    assert_eq!(
        native_follow_up.session.host.as_ref(),
        Some(&JsString::from("farm-host"))
    );
    assert_eq!(native_follow_up.parent_id, Some(parent_id));
    let source_follow_ref = format!("u{}", source_follow_up["id"].as_i64().unwrap());
    let native_follow_ref = native_follow_up.ref_id.to_utf8().unwrap();
    assert_eq!(
        object_wire(
            &read_question_entry(&center, &JsString::from(source_follow_ref.as_str()))
                .unwrap()
                .to_js_value()
        ),
        source_wire(
            &mut ts,
            json!({"id":4,"op":"read","path":path,"ref":source_follow_ref,"wire":true})
        )
    );
    assert_eq!(
        object_wire(
            &read_question_entry(&center, &JsString::from(native_follow_ref.as_str()))
                .unwrap()
                .to_js_value()
        ),
        source_wire(
            &mut ts,
            json!({"id":5,"op":"read","path":path,"ref":native_follow_ref,"wire":true})
        )
    );

    let messages = list_runtime_mailbox_messages(&path).unwrap();
    let followup_message = message_for(&messages, &format!("user_question:{}", native_follow_up.id));
    assert_eq!(followup_message.recipient.session_id, "parent-target");
    assert_eq!(
        read_user_question(&path, native_follow_up.id)
            .unwrap()
            .unwrap()
            .target_host,
        Some(JsString::from("farm-host"))
    );
    assert!(
        followup_message
            .body
            .to_utf8_lossy()
            .contains("User follow-up question")
    );
}

#[test]
fn session_names_use_host_and_session_identity() {
    let (_directory, path) = database();
    let mut ts = start_source();
    let center = center(&path);
    let local = list_session_names(&center).unwrap();
    let source = source_call(
        &mut ts,
        json!({"id":1,"op":"sessionNames","path":path,"supervisorSessionId":"supervisor-local"}),
    );
    assert_eq!(serde_json::to_value(local).unwrap(), source);
    assert_eq!(
        pi_coding_agent::questions::question_center::session_name_key(Some(&"farm".into()), &"session".into()),
        "[\"farm\",\"session\"]"
    );
}
