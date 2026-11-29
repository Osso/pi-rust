use crate::shared_oracle as oracle;
use pi_coding_agent::core::session_control_db::*;
use pi_js_compat::js_json::JsValue as Value;
use pi_js_compat::js_json::{JsObject, JsString};
use pi_js_compat::{js_json, js_json as json};
fn call(ts: &mut oracle::TsOracle, name: &str, args: Value) -> Value {
    let r = ts.request(&json!({"id":1,"steps":[{"op":"call","args":[name,args]}]}));
    assert_eq!(r["output"][0]["ok"], json!(true), "{r:?}");
    r["output"][0]["value"].clone()
}
fn response_error(ts: &mut oracle::TsOracle, name: &str, args: Value) -> JsString {
    let response = ts.request(&json!({"id":1,"steps":[{"op":"call","args":[name,args]}]}));
    assert_eq!(response["output"][0]["ok"], json!(false), "{response:?}");
    response["output"][0]["error"]["message"].as_string().unwrap().clone()
}

fn claimed_goal_request(source: &mut oracle::TsOracle, path: &str) -> i64 {
    let id = call(
        source,
        "postSupervisorRequest",
        json!([path, {"senderSessionId":"sender","projectId":"project","kind":"goal_idle_review",
            "payload":{"question":"next"},"deadlineAt":"2099-01-01T00:00:00.000Z"}]),
    )
    .as_f64()
    .unwrap() as i64;
    assert_eq!(
        call(source, "claimNextSupervisorRequest", json!([path, "claim"]))["id"],
        json!(id)
    );
    id
}

fn assert_supervisor_response_wire(source: &mut oracle::TsOracle, path: &str, id: i64, expected: &str) {
    let peer = source.request(&json!({"id":1,"steps":[
        {"op":"callWire","args":["readSupervisorRequest",js_json::stringify_lossless(&json!([path,id]))]},
        {"op":"fixtureSql","args":[path,"SELECT response_json FROM supervisor_requests WHERE id = ?",[id]]}
    ]}));
    assert_eq!(peer["output"][0]["ok"], json!(true), "{peer:?}");
    assert_eq!(peer["output"][1]["ok"], json!(true), "{peer:?}");
    assert_eq!(peer["output"][1]["value"][0]["response_json"], json!(expected));
    let peer_wire = peer["output"][0]["value"].as_string().unwrap().to_utf8().unwrap();
    let native = read_supervisor_request(path, id).unwrap().unwrap();
    let native_wire = js_json::stringify_lossless(&js_json::to_value(&native).unwrap());
    assert_eq!(native_wire, peer_wire);
    let native_response = js_json::to_value(&native.response.unwrap()).unwrap();
    assert_eq!(js_json::stringify_lossless(&native_response), expected);
}

#[test]
fn supervisor_ts_completion_preserves_response_wire_on_native_read() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("control.sqlite");
    let path = path.to_str().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    for expected in [
        r#"{"kind":"continue","reason":"more work","instructions":"run the next task"}"#,
        r#"{"kind":"continue","extra":{"z":"\ud800","a":2},"reason":"more work","instructions":"run the next task"}"#,
    ] {
        let id = claimed_goal_request(&mut source, path);
        let response = js_json::parse_lossless(expected).unwrap();
        call(
            &mut source,
            "completeSupervisorRequest",
            json!([path, id, "claim", response]),
        );
        assert_supervisor_response_wire(&mut source, path, id, expected);
    }
}

#[test]
fn supervisor_native_completion_preserves_ts_response_wire_in_sqlite_and_peer_read() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("control.sqlite");
    let path = path.to_str().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    for expected in [
        r#"{"kind":"continue","reason":"more work","instructions":"run the next task"}"#,
        r#"{"kind":"continue","extra":{"z":"\ud800","a":2},"reason":"more work","instructions":"run the next task"}"#,
    ] {
        let id = claimed_goal_request(&mut source, path);
        let response = js_json::parse_lossless(expected).unwrap();
        complete_supervisor_request(path, id, &JsString::from("claim"), &response).unwrap();
        assert_supervisor_response_wire(&mut source, path, id, expected);
    }
}

#[test]
fn supervisor_priority_exclusive_claim_requeue_and_response_kind_match_peer() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let future =
        pi_coding_agent::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + 3_600_000);
    let mut ids = Vec::new();
    for kind in ["supervisor_advisory", "goal_idle_review", "approval_review"] {
        ids.push(call(&mut source,"postSupervisorRequest",json!([path,{"senderSessionId":"sender","projectId":"project","kind":kind,"payload":{"concrete":"fixture"},"deadlineAt":future}])).as_f64().unwrap() as i64);
    }
    assert!(has_pending_supervisor_approval_request(&path).unwrap());
    let approval = claim_next_supervisor_request(&path, &JsString::from("native-first"))
        .unwrap()
        .unwrap();
    assert_eq!(approval.id, ids[2]);
    assert!(
        call(
            &mut source,
            "claimNextSupervisorRequest",
            json!([path, "peer-exclusive"])
        )
        .is_null()
    );
    assert!(!has_pending_supervisor_approval_request(&path).unwrap());
    let error = requeue_supervisor_request(&path, approval.id, &JsString::from("foreign")).unwrap_err();
    assert_eq!(
        *error.message(),
        response_error(
            &mut source,
            "requeueSupervisorRequest",
            json!([path, approval.id, "foreign"])
        )
    );
    let invalid = json!({"answer":"wrong response domain","kind":"advisory"});
    let error = complete_supervisor_request(&path, approval.id, &JsString::from("native-first"), &invalid).unwrap_err();
    assert_eq!(
        *error.message(),
        response_error(
            &mut source,
            "completeSupervisorRequest",
            json!([path, approval.id, "native-first", invalid])
        )
    );
    assert_eq!(
        call(&mut source, "readSupervisorRequest", json!([path, approval.id]))["status"],
        json!("claimed")
    );
    call(
        &mut source,
        "requeueSupervisorRequest",
        json!([path, approval.id, "native-first"]),
    );
    let peer = call(&mut source, "claimNextSupervisorRequest", json!([path, "peer-final"]));
    assert_eq!(peer["id"], json!(approval.id));
    complete_supervisor_request(
        &path,
        approval.id,
        &JsString::from("peer-final"),
        &json!({"kind":"approve","reason":"allowed"}),
    )
    .unwrap();
    assert_eq!(
        call(&mut source, "readSupervisorRequest", json!([path, approval.id]))["response"],
        json!({"kind":"approve","reason":"allowed"})
    );
    let goal = claim_next_supervisor_request(&path, &JsString::from("goal"))
        .unwrap()
        .unwrap();
    assert_eq!(goal.id, ids[1]);
    call(
        &mut source,
        "completeSupervisorRequest",
        json!([path,goal.id,"goal",{"kind":"continue","reason":"continue concrete goal","instructions":"next bounded task"}]),
    );
    assert_eq!(
        claim_next_supervisor_request(&path, &JsString::from("advisory"))
            .unwrap()
            .unwrap()
            .id,
        ids[0]
    );
}

#[test]
fn supervisor_question_priority_matches_frozen_request_order() {
    let temporary = tempfile::tempdir().unwrap();
    let source_path = temporary.path().join("source.sqlite").display().to_string();
    let native_path = temporary.path().join("native.sqlite").display().to_string();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let deadline = "2099-01-01T00:00:00.000Z";
    let requests = [
        ("question", SupervisorRequestKind::Question),
        ("question", SupervisorRequestKind::Question),
        ("question", SupervisorRequestKind::Question),
        ("supervisor_advisory", SupervisorRequestKind::SupervisorAdvisory),
        ("goal_completion_review", SupervisorRequestKind::GoalCompletionReview),
        ("goal_idle_review", SupervisorRequestKind::GoalIdleReview),
        ("approval_review", SupervisorRequestKind::ApprovalReview),
    ];
    for (source_kind, native_kind) in requests {
        let source_id = call(
            &mut source,
            "postSupervisorRequest",
            json!([source_path.clone(), {
                "senderSessionId": "sender",
                "projectId": "project",
                "kind": source_kind,
                "payload": {},
                "deadlineAt": deadline
            }]),
        );
        let native_id = post_supervisor_request(
            &native_path,
            &PostSupervisorRequestInput {
                sender_session_id: "sender".into(),
                project_id: "project".into(),
                kind: native_kind,
                payload: pi_js_compat::js_json::JsObject::new(),
                reply_to: None,
                deadline_at: deadline.into(),
            },
        )
        .unwrap();
        assert_eq!(source_id, json!(native_id));
    }

    let expected_claims = [
        (
            "approval_review",
            json!({"kind":"approve","reason":"approved"}),
            "completed",
        ),
        (
            "goal_completion_review",
            json!({"kind":"complete","reason":"complete"}),
            "completed",
        ),
        (
            "goal_idle_review",
            json!({"kind":"continue","reason":"continue","instructions":"next"}),
            "completed",
        ),
        (
            "supervisor_advisory",
            json!({"kind":"advisory","answer":"advice"}),
            "completed",
        ),
        ("question", json!({"kind":"answer","answers":{}}), "completed"),
        ("question", json!({"kind":"escalate","reason":"escalated"}), "escalated"),
        ("question", json!({"kind":"error","reason":"failed"}), "escalated"),
    ];
    for (index, (expected_kind, response, expected_status)) in expected_claims.iter().enumerate() {
        let token = JsString::from(format!("claim-{index}"));
        let source_claim = call(
            &mut source,
            "claimNextSupervisorRequest",
            json!([source_path.clone(), token.clone()]),
        );
        let native_claim = claim_next_supervisor_request(&native_path, &token).unwrap().unwrap();
        assert_eq!(source_claim["id"], json!(native_claim.id));
        assert_eq!(source_claim["kind"], json!(expected_kind));
        assert_eq!(js_json::to_value(&native_claim.kind).unwrap(), json!(expected_kind));
        assert_eq!(source_claim["claimToken"], json!(token));
        assert_eq!(native_claim.claim_token, Some(token.clone()));

        call(
            &mut source,
            "completeSupervisorRequest",
            json!([source_path.clone(), native_claim.id, token.clone(), response.clone()]),
        );
        complete_supervisor_request(&native_path, native_claim.id, &token, response).unwrap();
        assert_eq!(
            call(
                &mut source,
                "readSupervisorRequest",
                json!([source_path.clone(), native_claim.id])
            )["status"],
            json!(expected_status)
        );
        let native_row = read_supervisor_request(&native_path, native_claim.id).unwrap().unwrap();
        assert_eq!(js_json::to_value(&native_row.status).unwrap(), json!(expected_status));
    }
}

#[test]
fn supervisor_recovery_expires_deadlines_and_requeues_unexpired_peer_claims() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    // Native initializer first; source public producers and claims then mutate the same database.
    assert!(read_supervisor_request(&path, -1).unwrap().is_none());
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let now = pi_js_compat::date::js_now_millis() as i64;
    let past = pi_coding_agent::utils::iso_time::format_iso_millis(now - 3_600_000);
    let future = pi_coding_agent::utils::iso_time::format_iso_millis(now + 3_600_000);
    let expired = call(&mut source,"postSupervisorRequest",json!([path,{"senderSessionId":"sender","projectId":"project","kind":"supervisor_advisory","payload":{},"deadlineAt":past}])).as_f64().unwrap() as i64;
    let future_id = call(&mut source,"postSupervisorRequest",json!([path,{"senderSessionId":"sender","projectId":"project","kind":"approval_review","payload":{},"deadlineAt":future}])).as_f64().unwrap() as i64;
    assert_eq!(
        call(
            &mut source,
            "claimNextSupervisorRequest",
            json!([path, "dead-peer-claim"])
        )["id"],
        json!(future_id)
    );
    recover_supervisor_requests(&path).unwrap();
    let expired_row = call(&mut source, "readSupervisorRequest", json!([path, expired]));
    assert_eq!(expired_row["status"], json!("completed"));
    assert_eq!(
        expired_row["response"],
        json!({"kind":"error","reason":"Supervisor request deadline expired"})
    );
    let requeued = read_supervisor_request(&path, future_id).unwrap().unwrap();
    assert_eq!(requeued.status, SupervisorRequestStatus::Pending);
    assert_eq!(requeued.claim_token, None);
    assert_eq!(requeued.claimed_at, None);
    assert_eq!(
        call(&mut source, "readSupervisorRequest", json!([path, future_id]))["status"],
        json!("pending")
    );
    let old = json!({"kind":"approve","reason":"late owner"});
    assert!(complete_supervisor_request(&path, future_id, &JsString::from("dead-peer-claim"), &old).is_err());
    let claimed = claim_next_supervisor_request(&path, &JsString::from("replacement"))
        .unwrap()
        .unwrap();
    assert_eq!(claimed.id, future_id);
    call(
        &mut source,
        "completeSupervisorRequest",
        json!([path,future_id,"replacement",{"kind":"error","reason":"explicit failure"}]),
    );
    recover_supervisor_requests(&path).unwrap();
    assert_eq!(
        call(&mut source, "readSupervisorRequest", json!([path, future_id]))["response"],
        json!({"kind":"error","reason":"explicit failure"})
    );
}

#[test]
fn malformed_supervisor_request_json_errors_match_frozen_source() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("control.sqlite").display().to_string();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let id = post_supervisor_request(
        &path,
        &PostSupervisorRequestInput {
            sender_session_id: "sender".into(),
            project_id: "project".into(),
            kind: SupervisorRequestKind::SupervisorAdvisory,
            payload: pi_js_compat::js_json::JsObject::new(),
            reply_to: None,
            deadline_at: "2099-01-01T00:00:00.000Z".into(),
        },
    )
    .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "UPDATE supervisor_requests SET payload_json = ? WHERE id = ?",
        rusqlite::params!["{bad", id],
    )
    .unwrap();
    drop(db);

    let expected_payload_error = format!("Invalid persisted JSON at supervisor_requests:{id}.payload_json");
    let source_payload_error = response_error(&mut source, "readSupervisorRequest", json!([path, id]));
    let native_payload_error = read_supervisor_request(&path, id).unwrap_err();
    assert_eq!(source_payload_error.to_utf8().unwrap(), expected_payload_error);
    assert_eq!(*native_payload_error.message(), expected_payload_error);

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "UPDATE supervisor_requests SET payload_json = ?, response_json = ? WHERE id = ?",
        rusqlite::params!["{}", "{}", id],
    )
    .unwrap();
    drop(db);

    let expected_response_error =
        format!("Invalid persisted kind at supervisor_requests:{id}.response_json: expected a string");
    let source_response_error = response_error(&mut source, "readSupervisorRequest", json!([path, id]));
    let native_response_error = read_supervisor_request(&path, id).unwrap_err();
    assert_eq!(source_response_error.to_utf8().unwrap(), expected_response_error);
    assert_eq!(*native_response_error.message(), expected_response_error);

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "UPDATE supervisor_requests SET payload_json = ?, response_json = ?, reply_to_json = ? WHERE id = ?",
        rusqlite::params!["{}", "", "", id],
    )
    .unwrap();
    drop(db);
    let source_row = call(&mut source, "readSupervisorRequest", json!([path, id]));
    let native_row = read_supervisor_request(&path, id).unwrap().unwrap();
    assert!(source_row.get("response").is_none());
    assert!(source_row.get("replyTo").is_none());
    assert_eq!(js_json::to_value(&native_row).unwrap(), source_row);
}

#[test]
fn supervisor_question_routes_and_cancellation_match_frozen_storage_both_ways() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("control.sqlite");
    let path = path.to_str().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let deadline =
        pi_coding_agent::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + 3_600_000);
    assert_native_route_cancelled_by_source(&mut source, path, &deadline);
    let source_route_wire = r#"{"sessionId":"asker-source","agentId":null,"requestId":"route-source","host":"peer-host","future":{"marker":"keep"}}"#;
    let source_route = js_json::parse_lossless(source_route_wire).unwrap();
    let source_id = call(
        &mut source,
        "postSupervisorRequest",
        json!([path, {
            "senderSessionId":"asker-source",
            "projectId":"project",
            "kind":"question",
            "payload":{"questions":[{"question":"Which format?"}]},
            "replyTo":source_route.clone(),
            "deadlineAt":deadline
        }]),
    )
    .as_f64()
    .unwrap() as i64;
    let source_row = read_supervisor_request(path, source_id).unwrap().unwrap();
    assert_eq!(source_row.reply_to, Some(source_route.clone()));
    let source_public = js_json::stringify_lossless(&js_json::to_value(&source_row).unwrap());
    let peer_public = source.request(&json!({"id":9,"steps":[
        {"op":"callWire","args":["readSupervisorRequest",js_json::stringify_lossless(&json!([path,source_id]))]}
    ]}));
    assert_eq!(peer_public["output"][0]["value"].as_string().unwrap(), &source_public);
    assert_eq!(
        js_json::stringify_lossless(&js_json::to_value(source_row.reply_to.as_ref().unwrap()).unwrap()),
        source_route_wire
    );
    let raw_route = source.request(&json!({"id":10,"steps":[
        {"op":"fixtureSql","args":[path,"SELECT reply_to_json FROM supervisor_requests WHERE id = ?",[source_id]]}
    ]}));
    assert_eq!(
        raw_route["output"][0]["value"][0]["reply_to_json"],
        json!(source_route_wire)
    );

    let claim = claim_next_supervisor_request(path, &"question-claim".into())
        .unwrap()
        .unwrap();
    assert_eq!(claim.id, source_id);
    let response = js_json::parse_lossless(r#"{"kind":"escalate","reason":"The user must choose."}"#).unwrap();
    complete_supervisor_request(path, source_id, &"question-claim".into(), &response).unwrap();
    assert_eq!(
        read_supervisor_request(path, source_id).unwrap().unwrap().status,
        SupervisorRequestStatus::Escalated
    );
    let source_route: SupervisorReplyRoute = js_json::from_value(&source_route).unwrap();
    let local_answers = JsObject::from([("Which format?".into(), Value::String("JSONL".into()))]);
    assert!(
        cancel_supervisor_request_by_route(
            path,
            &source_route,
            &"withdrawn by local answer".into(),
            Some(&local_answers),
        )
        .unwrap()
    );
    let cancelled = read_supervisor_request(path, source_id).unwrap().unwrap();
    assert_eq!(cancelled.status, SupervisorRequestStatus::Cancelled);
    let local_answer = json!({
        "kind":"answer",
        "answers":{"Which format?":{"answer":"JSONL","reason":""}},
        "answeredBy":"local"
    });
    assert_eq!(cancelled.response, Some(local_answer.clone()));
    let source_cancelled = call(&mut source, "readSupervisorRequest", json!([path, source_id]));
    assert_eq!(source_cancelled["status"], json!("cancelled"));
    assert_eq!(source_cancelled["response"], local_answer);

    assert_completed_route_refuses_cancellation(&mut source, path, &deadline);
    for response in [
        r#"{"kind":"answer","answers":{"Which format?":{"answer":"JSONL","reason":"The protocol uses JSONL."}}}"#,
        r#"{"kind":"escalate","reason":"The user must choose."}"#,
    ] {
        let response = js_json::parse_lossless(response).unwrap();
        let typed: SupervisorResponse = js_json::from_value(&response).unwrap();
        assert_eq!(
            js_json::stringify_lossless(&js_json::to_value(&typed).unwrap()),
            js_json::stringify_lossless(&response)
        );
    }
}

fn assert_completed_route_refuses_cancellation(source: &mut oracle::TsOracle, path: &str, deadline: &str) {
    let completed_route = json!({"sessionId":"asker-completed","agentId":null,"requestId":"completed-question"});
    let completed_id = call(
        source,
        "postSupervisorRequest",
        json!([path, {
            "senderSessionId":"asker-completed",
            "projectId":"project",
            "kind":"question",
            "payload":{"questions":[{"question":"Which format?"}]},
            "replyTo":completed_route.clone(),
            "deadlineAt":deadline
        }]),
    )
    .as_f64()
    .unwrap() as i64;
    let completed_claim = claim_next_supervisor_request(path, &"completed-question-claim".into())
        .unwrap()
        .unwrap();
    assert_eq!(completed_claim.id, completed_id);
    let answer = js_json::parse_lossless(
        r#"{"kind":"answer","answers":{"Which format?":{"answer":"JSONL","reason":"The protocol uses JSONL."}}}"#,
    )
    .unwrap();
    complete_supervisor_request(path, completed_id, &"completed-question-claim".into(), &answer).unwrap();
    let typed: SupervisorResponse = js_json::from_value(&answer).unwrap();
    assert_eq!(typed.kind_name(), "answer");
    let completed_route: SupervisorReplyRoute = js_json::from_value(&completed_route).unwrap();
    assert!(
        !cancel_supervisor_request_by_route(path, &completed_route, &"withdrawn after completion".into(), None)
            .unwrap()
    );
    assert_eq!(
        read_supervisor_request(path, completed_id).unwrap().unwrap().status,
        SupervisorRequestStatus::Completed
    );
    let source_completed = call(source, "readSupervisorRequest", json!([path, completed_id]));
    assert_eq!(source_completed["status"], json!("completed"));
    assert_eq!(
        source_completed["response"].to_serde().unwrap(),
        answer.to_serde().unwrap()
    );
}

fn assert_native_route_cancelled_by_source(source: &mut oracle::TsOracle, path: &str, deadline: &str) {
    let route_wire = r#"{"sessionId":"asker-rust","agentId":null,"requestId":"route-rust","host":"asker-host","future":{"counter":3}}"#;
    let route_value = js_json::parse_lossless(route_wire).unwrap();
    let route: SupervisorReplyRoute = js_json::from_value(&route_value).unwrap();
    let native_id = post_supervisor_request(
        path,
        &PostSupervisorRequestInput {
            sender_session_id: route.session_id.clone(),
            project_id: "project".into(),
            kind: SupervisorRequestKind::Question,
            payload: js_json::parse_lossless(r#"{"questions":[{"question":"Which runner?"}]}"#)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
            reply_to: Some(route_value.clone()),
            deadline_at: deadline.to_owned(),
        },
    )
    .unwrap();
    let native_row = read_supervisor_request(path, native_id).unwrap().unwrap();
    assert_eq!(native_row.reply_to, Some(route_value.clone()));
    let peer_wire = call(source, "readSupervisorRequest", json!([path, native_id]));
    assert_eq!(peer_wire["replyTo"], js_json::parse_lossless(route_wire).unwrap());
    let native_public = js_json::stringify_lossless(&js_json::to_value(&native_row).unwrap());
    let peer_public = source.request(&json!({"id":7,"steps":[
        {"op":"callWire","args":["readSupervisorRequest",js_json::stringify_lossless(&json!([path,native_id]))]}
    ]}));
    assert_eq!(peer_public["output"][0]["value"].as_string().unwrap(), &native_public);
    let raw_route = source.request(&json!({"id":8,"steps":[
        {"op":"fixtureSql","args":[path,"SELECT reply_to_json FROM supervisor_requests WHERE id = ?",[native_id]]}
    ]}));
    assert_eq!(raw_route["output"][0]["value"][0]["reply_to_json"], json!(route_wire));
    assert_eq!(
        call(
            source,
            "cancelSupervisorRequest",
            json!([
                path,
                js_json::parse_lossless(route_wire).unwrap(),
                "cancelled by source"
            ]),
        ),
        json!(true)
    );
    assert_eq!(
        read_supervisor_request(path, native_id).unwrap().unwrap().status,
        SupervisorRequestStatus::Cancelled
    );
    assert_eq!(
        call(source, "readSupervisorRequest", json!([path, native_id]))["response"],
        json!({"kind":"error","reason":"cancelled by source"})
    );
}

#[test]
fn question_listing_and_user_answers_match_frozen_source_both_ways() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("control.sqlite").display().to_string();
    assert!(read_supervisor_request(&path, -1).unwrap().is_none());
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let (source_escalated_id, native_escalated_id, source_escalated_again_id, source_pending_id) =
        seed_question_listing(&mut source, &path);
    let source_answers = json!({"Which runner?":"vitest"});
    let source_answered = call(
        &mut source,
        "answerEscalatedQuestion",
        json!([path, source_escalated_id, source_answers]),
    );
    assert_eq!(source_answered["status"], json!("completed"));
    assert_eq!(source_answered["response"]["answeredBy"], json!("user"));
    let native_source_answer = read_supervisor_request(&path, source_escalated_id).unwrap().unwrap();
    assert_eq!(js_json::to_value(&native_source_answer).unwrap(), source_answered);

    let native_answers = JsObject::from([("Which runner?".into(), Value::String("jest".into()))]);
    let native_answered = answer_escalated_question(&path, native_escalated_id, &native_answers)
        .unwrap()
        .unwrap();
    let source_native_answer = call(&mut source, "readSupervisorRequest", json!([path, native_escalated_id]));
    assert_eq!(js_json::to_value(&native_answered).unwrap(), source_native_answer);

    let source_questions = call(&mut source, "listQuestionRequests", json!([path]));
    let native_questions = js_json::to_value(&list_question_requests(&path).unwrap()).unwrap();
    assert_eq!(native_questions, source_questions);
    let rows = native_questions.as_array().unwrap();
    assert_eq!(rows[0]["id"], json!(source_pending_id));
    assert_eq!(rows[0]["status"], json!("pending"));
    assert_eq!(rows[1]["id"], json!(source_escalated_again_id));
    assert_eq!(rows[1]["status"], json!("escalated"));
    assert_eq!(rows[2]["id"], json!(native_escalated_id));
    assert_eq!(rows[2]["status"], json!("completed"));
    assert_eq!(rows[3]["id"], json!(source_escalated_id));
    assert_eq!(rows[3]["status"], json!("completed"));
}

fn seed_question_listing(source: &mut oracle::TsOracle, path: &str) -> (i64, i64, i64, i64) {
    let deadline = "2099-01-01T00:00:00.000Z";
    let payload = json!({"questions":[{"question":"Which runner?"}]});

    let source_escalated_id = call(
        source,
        "postSupervisorRequest",
        json!([path, {
            "senderSessionId":"source-asker",
            "projectId":"project",
            "kind":"question",
            "payload":payload.clone(),
            "deadlineAt":deadline
        }]),
    )
    .as_f64()
    .unwrap() as i64;
    assert_eq!(
        call(
            source,
            "claimNextSupervisorRequest",
            json!([path, "source-escalated-claim"])
        )["id"],
        json!(source_escalated_id)
    );
    call(
        source,
        "completeSupervisorRequest",
        json!([path,source_escalated_id,"source-escalated-claim",{"kind":"escalate","reason":"The user must choose."}]),
    );

    let native_escalated_id = post_supervisor_request(
        path,
        &PostSupervisorRequestInput {
            sender_session_id: "native-asker".into(),
            project_id: "project".into(),
            kind: SupervisorRequestKind::Question,
            payload: payload.as_object().unwrap().clone(),
            reply_to: None,
            deadline_at: deadline.into(),
        },
    )
    .unwrap();
    let native_claim = claim_next_supervisor_request(path, &"native-escalated-claim".into())
        .unwrap()
        .unwrap();
    assert_eq!(native_claim.id, native_escalated_id);
    complete_supervisor_request(
        path,
        native_escalated_id,
        &"native-escalated-claim".into(),
        &json!({"kind":"escalate","reason":"The user must choose."}),
    )
    .unwrap();

    let source_escalated_again_id = call(
        source,
        "postSupervisorRequest",
        json!([path, {
            "senderSessionId":"source-asker-2",
            "projectId":"project",
            "kind":"question",
            "payload":payload.clone(),
            "deadlineAt":deadline
        }]),
    )
    .as_f64()
    .unwrap() as i64;
    assert_eq!(
        call(
            source,
            "claimNextSupervisorRequest",
            json!([path, "source-escalated-claim-2"])
        )["id"],
        json!(source_escalated_again_id)
    );
    call(
        source,
        "completeSupervisorRequest",
        json!([path,source_escalated_again_id,"source-escalated-claim-2",{"kind":"escalate","reason":"The user must choose."}]),
    );
    let source_pending_id = call(
        source,
        "postSupervisorRequest",
        json!([path, {
            "senderSessionId":"source-asker-3",
            "projectId":"project",
            "kind":"question",
            "payload":payload,
            "deadlineAt":deadline
        }]),
    )
    .as_f64()
    .unwrap() as i64;
    (
        source_escalated_id,
        native_escalated_id,
        source_escalated_again_id,
        source_pending_id,
    )
}

#[test]
fn cancelled_peer_request_stays_cancelled_and_rejects_completion() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let deadline =
        pi_coding_agent::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + 3_600_000);
    let route = json!({"sessionId":"sender","agentId":null,"requestId":"peer-request"});
    call(
        &mut ts,
        "postSupervisorRequest",
        json!([db.clone(), {"senderSessionId":"sender","projectId":"p","kind":"supervisor_advisory","payload":{},"replyTo":route.clone(),"deadlineAt":deadline}]),
    );
    let id = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT id FROM supervisor_requests", [], |row| row.get::<_, i64>(0))
        .unwrap();
    let claim = claim_next_supervisor_request(&db, &JsString::from("claim"))
        .unwrap()
        .unwrap();
    assert_eq!(claim.id, id);
    assert_eq!(
        call(
            &mut ts,
            "cancelSupervisorRequest",
            json!([db.clone(), route, "cancel reason"])
        ),
        json!(true)
    );
    let row = read_supervisor_request(&db, id).unwrap().unwrap();
    assert_eq!(js_json::to_value(&row.status).unwrap(), json!("cancelled"));
    assert!(
        complete_supervisor_request(
            &db,
            id,
            &JsString::from("claim"),
            &json!({"answer":"late","kind":"advisory"})
        )
        .is_err()
    );
    assert_eq!(
        call(&mut ts, "readSupervisorRequest", json!([db, id]))["response"],
        json!({"kind":"error","reason":"cancel reason"})
    );
    let input:PostSupervisorRequestInput=js_json::from_value(&json!({"senderSessionId":"rust","projectId":"p","kind":"supervisor_advisory","payload":{},"deadlineAt":deadline})).unwrap();
    let rust = post_supervisor_request(&db, &input).unwrap();
    assert!(!cancel_supervisor_request(&db, rust, &JsString::from("wrong"), "no").unwrap());
    assert!(cancel_supervisor_request(&db, rust, &JsString::from("rust"), "Rust cancelled").unwrap());
    assert!(!cancel_supervisor_request(&db, rust, &JsString::from("rust"), "retry").unwrap());
    assert_eq!(
        call(&mut ts, "readSupervisorRequest", json!([db, rust]))["status"],
        json!("cancelled")
    );
}
