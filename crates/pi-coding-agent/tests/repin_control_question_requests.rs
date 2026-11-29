//! Reciprocal frozen-source proofs for escalated Supervisor-question storage.

use crate::shared_oracle as oracle;
use pi_coding_agent::core::session_control_db::{
    PostSupervisorRequestInput, QuestionAnswerSource, SupervisorReplyRoute, SupervisorRequestKind,
    SupervisorRequestStatus, answer_escalated_question, cancel_supervisor_request_by_route,
    claim_next_supervisor_request, complete_supervisor_request, list_question_requests, post_supervisor_request,
    read_supervisor_request, revise_question_answer,
};
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use serde::Serialize;
use serde_json::{Value, json};

const DEADLINE: &str = "9999-12-31T23:59:59.999Z";
const QUESTION: &str = "Which test runner should this project use?";

fn database() -> (tempfile::TempDir, String) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("UTF-8 test path")
        .to_owned();
    (directory, path)
}

fn route(request_id: &str) -> SupervisorReplyRoute {
    SupervisorReplyRoute {
        session_id: "asker".into(),
        agent_id: None,
        request_id: request_id.into(),
        host: None,
    }
}

fn source_call(ts: &mut oracle::TsOracle, name: &str, args: Value) -> Value {
    let response = ts.request(&json!({"id":1,"steps":[{"op":"call","args":[name,args]}]}));
    assert_eq!(response["output"][0]["ok"], Value::Bool(true), "{response}");
    response["output"][0]["value"].clone()
}

fn source_wire(ts: &mut oracle::TsOracle, name: &str, args: Value) -> String {
    let wire = serde_json::to_string(&args).unwrap();
    let response = ts.request(&json!({
        "id":2,
        "steps":[{"op":"callWire","args":[name,wire]}]
    }));
    assert_eq!(response["output"][0]["ok"], Value::Bool(true), "{response}");
    response["output"][0]["value"]
        .as_str()
        .expect("source wire result")
        .to_owned()
}

fn native_wire<T: Serialize>(value: &T) -> String {
    js_json::stringify_lossless(&js_json::to_value(value).unwrap())
}

fn js_object(value: &Value) -> JsObject {
    js_json::from_value(&JsValue::from(value)).unwrap()
}

fn payload() -> JsObject {
    js_object(&json!({"questions":[{"question":QUESTION}]}))
}

fn post_native_question(path: &str, request_id: &str) -> i64 {
    post_supervisor_request(
        path,
        &PostSupervisorRequestInput {
            sender_session_id: "asker".into(),
            project_id: "pi".into(),
            kind: SupervisorRequestKind::Question,
            payload: payload(),
            reply_to: Some(js_json::to_value(&route(request_id)).unwrap()),
            deadline_at: DEADLINE.to_owned(),
        },
    )
    .unwrap()
}

fn post_source_question(ts: &mut oracle::TsOracle, path: &str, request_id: &str) -> i64 {
    source_call(
        ts,
        "postSupervisorRequest",
        json!([path, {
            "senderSessionId":"asker",
            "projectId":"pi",
            "kind":"question",
            "payload":{"questions":[{"question":QUESTION}]},
            "replyTo":{"sessionId":"asker","agentId":null,"requestId":request_id},
            "deadlineAt":DEADLINE
        }]),
    )
    .as_i64()
    .expect("source request ID")
}

fn complete_native_question(path: &str, id: i64, token: &str, response: Value) {
    let claimed = claim_next_supervisor_request(path, &JsString::from(token))
        .unwrap()
        .expect("question request should be claimable");
    assert_eq!(claimed.id, id);
    let response = JsValue::from(&response);
    complete_supervisor_request(path, id, &JsString::from(token), &response).unwrap();
}

fn complete_source_question(ts: &mut oracle::TsOracle, path: &str, id: i64, token: &str, response: Value) {
    let claimed = source_call(ts, "claimNextSupervisorRequest", json!([path, token]));
    assert_eq!(claimed["id"].as_i64(), Some(id));
    source_call(ts, "completeSupervisorRequest", json!([path, id, token, response]));
}

#[test]
fn question_escalation_answers_and_listing_are_reciprocal() {
    let (_directory, path) = database();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    let source_id = post_source_question(&mut ts, &path, "source-question");
    complete_source_question(
        &mut ts,
        &path,
        source_id,
        "source-claim",
        json!({"kind":"escalate","reason":"The user must choose."}),
    );
    let source_row = source_call(&mut ts, "readSupervisorRequest", json!([path, source_id]));
    assert_eq!(source_row["status"], json!("escalated"));
    assert!(source_row.get("completedAt").is_none());
    let native_row = read_supervisor_request(&path, source_id).unwrap().unwrap();
    assert_eq!(native_row.status, SupervisorRequestStatus::Escalated);
    assert_eq!(
        native_wire(&native_row),
        source_wire(&mut ts, "readSupervisorRequest", json!([path, source_id]))
    );

    let native_id = post_native_question(&path, "native-question");
    complete_native_question(
        &path,
        native_id,
        "native-claim",
        json!({"kind":"error","reason":"The Supervisor could not answer."}),
    );
    let native_row = read_supervisor_request(&path, native_id).unwrap().unwrap();
    assert_eq!(native_row.status, SupervisorRequestStatus::Escalated);
    assert_eq!(
        native_wire(&native_row),
        source_wire(&mut ts, "readSupervisorRequest", json!([path, native_id]))
    );

    let answers = js_object(&json!({"Which test runner should this project use?":"vitest"}));
    let answered = answer_escalated_question(&path, source_id, &answers).unwrap().unwrap();
    assert_eq!(answered.status, SupervisorRequestStatus::Completed);
    assert_eq!(
        answered.response.as_ref().unwrap()["answeredBy"],
        JsValue::String("user".into())
    );
    assert_eq!(
        native_wire(&answered),
        source_wire(&mut ts, "readSupervisorRequest", json!([path, source_id]))
    );
    assert!(answer_escalated_question(&path, source_id, &answers).unwrap().is_none());

    let source_answer = source_call(
        &mut ts,
        "answerEscalatedQuestion",
        json!([path, native_id, {"Which test runner should this project use?":"jest"}]),
    );
    assert_eq!(source_answer["status"], json!("completed"));
    assert_eq!(source_answer["response"]["answeredBy"], json!("user"));
    let native_row = read_supervisor_request(&path, native_id).unwrap().unwrap();
    assert_eq!(
        native_wire(&native_row),
        source_wire(&mut ts, "readSupervisorRequest", json!([path, native_id]))
    );
    assert_eq!(
        source_call(
            &mut ts,
            "answerEscalatedQuestion",
            json!([path, native_id, {"Which test runner should this project use?":"late"}]),
        ),
        Value::Null
    );

    source_call(
        &mut ts,
        "postSupervisorRequest",
        json!([path, {
            "senderSessionId":"goal-session",
            "projectId":"pi",
            "kind":"goal_idle_review",
            "payload":{"objective":"ship"},
            "deadlineAt":DEADLINE
        }]),
    );
    let native_list = list_question_requests(&path).unwrap();
    assert_eq!(
        native_list.iter().map(|request| request.id).collect::<Vec<_>>(),
        [native_id, source_id]
    );
    assert_eq!(
        native_wire(&native_list),
        source_wire(&mut ts, "listQuestionRequests", json!([path]))
    );
    assert!(
        !cancel_supervisor_request_by_route(&path, &route("source-question"), &"late withdrawal".into(), None).unwrap()
    );
}

#[test]
fn question_revisions_replace_only_answered_or_cancelled_rows() {
    let (_directory, path) = database();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    let source_id = post_source_question(&mut ts, &path, "source-revision");
    complete_source_question(
        &mut ts,
        &path,
        source_id,
        "source-revision-claim",
        json!({
            "kind":"answer",
            "answers":{"Which test runner should this project use?":{"answer":"npm","reason":"Project conventions."}},
            "answeredBy":"supervisor"
        }),
    );
    let source_revision = source_call(
        &mut ts,
        "reviseQuestionAnswer",
        json!([path, source_id, {"Which test runner should this project use?":"vitest"}]),
    );
    assert_eq!(source_revision["response"]["answeredBy"], json!("user"));
    assert!(
        source_revision["response"]["revisedAt"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    let native_row = read_supervisor_request(&path, source_id).unwrap().unwrap();
    assert_eq!(
        native_wire(&native_row),
        source_wire(&mut ts, "readSupervisorRequest", json!([path, source_id]))
    );

    let native_id = post_native_question(&path, "native-revision");
    complete_native_question(
        &path,
        native_id,
        "native-revision-claim",
        json!({
            "kind":"answer",
            "answers":{"Which test runner should this project use?":{"answer":"jest","reason":"Existing tests."}},
            "answeredBy":"supervisor"
        }),
    );
    let native_revision = revise_question_answer(
        &path,
        native_id,
        &js_object(&json!({"Which test runner should this project use?":"vitest"})),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        native_revision.response.as_ref().unwrap()["answeredBy"],
        JsValue::String("user".into())
    );
    assert!(
        native_revision.response.as_ref().unwrap()["revisedAt"]
            .as_string()
            .is_some()
    );
    assert_eq!(
        native_wire(&native_revision),
        source_wire(&mut ts, "readSupervisorRequest", json!([path, native_id]))
    );

    assert_cancelled_and_pending_revision_cases(&mut ts, &path);
}

fn assert_cancelled_and_pending_revision_cases(ts: &mut oracle::TsOracle, path: &str) {
    let cancelled_id = post_native_question(path, "cancelled-revision");
    complete_native_question(
        path,
        cancelled_id,
        "cancelled-revision-claim",
        json!({"kind":"escalate","reason":"Choose later."}),
    );
    assert!(cancel_supervisor_request_by_route(path, &route("cancelled-revision"), &"withdrawn".into(), None).unwrap());
    let cancelled_revision = revise_question_answer(
        path,
        cancelled_id,
        &js_object(&json!({"Which test runner should this project use?":"vitest"})),
    )
    .unwrap()
    .unwrap();
    assert_eq!(cancelled_revision.status, SupervisorRequestStatus::Cancelled);
    assert_eq!(
        native_wire(&cancelled_revision),
        source_wire(ts, "readSupervisorRequest", json!([path, cancelled_id]))
    );

    let source_cancelled_id = post_source_question(ts, path, "source-cancelled-revision");
    complete_source_question(
        ts,
        path,
        source_cancelled_id,
        "source-cancelled-claim",
        json!({"kind":"escalate","reason":"Choose later."}),
    );
    assert_eq!(
        source_call(
            ts,
            "cancelSupervisorRequest",
            json!([path, {
                "sessionId":"asker",
                "agentId":null,
                "requestId":"source-cancelled-revision"
            }, "withdrawn"]),
        ),
        json!(true)
    );
    let source_cancelled = read_supervisor_request(path, source_cancelled_id).unwrap().unwrap();
    assert_eq!(source_cancelled.status, SupervisorRequestStatus::Cancelled);
    assert_eq!(
        native_wire(&source_cancelled),
        source_wire(ts, "readSupervisorRequest", json!([path, source_cancelled_id]))
    );

    let pending_id = post_native_question(path, "pending-revision");
    assert!(
        revise_question_answer(
            path,
            pending_id,
            &js_object(&json!({"Which test runner should this project use?":"vitest"})),
        )
        .unwrap()
        .is_none()
    );
    assert_eq!(
        source_call(
            ts,
            "reviseQuestionAnswer",
            json!([path, pending_id, {"Which test runner should this project use?":"vitest"}])
        ),
        Value::Null
    );
}

#[test]
fn question_answer_source_and_revision_fields_round_trip() {
    let source = js_json::parse_lossless(
        r#"{"kind":"answer","answers":{"Which test runner should this project use?":{"answer":"vitest","reason":""}},"answeredBy":"local","revisedAt":"2026-11-26T12:34:56.789Z"}"#,
    )
    .unwrap();
    let typed: pi_coding_agent::core::session_control_db::SupervisorResponse = js_json::from_value(&source).unwrap();
    assert!(matches!(
        &typed,
        pi_coding_agent::core::session_control_db::SupervisorResponse::Answer {
            answered_by: Some(QuestionAnswerSource::Local),
            revised_at: Some(_),
            ..
        }
    ));
    assert_eq!(
        js_json::stringify_lossless(&js_json::to_value(&typed).unwrap()),
        js_json::stringify_lossless(&source)
    );
}
