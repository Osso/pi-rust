//! Reciprocal frozen-source proofs for user-question schema, storage, and retention.

use crate::shared_oracle as oracle;
use pi_coding_agent::core::session_control_db::{
    PostSupervisorRequestInput, PostUserQuestionInput, QUESTION_RETENTION_MS, SupervisorRequestKind,
    UserQuestionStatus, claim_next_supervisor_request, complete_supervisor_request, list_user_questions,
    post_supervisor_request, post_user_question, read_supervisor_request, read_user_question,
    record_user_question_answer,
};
use pi_js_compat::js_json::{self, JsObject, JsString};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;
const HOUR_MS: i64 = 60 * 60 * 1_000;
const SECOND_MS: i64 = 1_000;
const VALID_CREATED_AT: &str = "2026-01-01T00:00:00.000Z";

fn temp_db() -> (tempfile::TempDir, String) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("UTF-8 test path")
        .to_owned();
    (directory, path)
}

fn source_call(ts: &mut oracle::TsOracle, name: &str, args: Value) -> Value {
    let response = ts.request(&json!({"id":1,"steps":[{"op":"call","args":[name,args]}]}));
    assert_eq!(response["output"][0]["ok"], Value::Bool(true), "{response}");
    response["output"][0]["value"].clone()
}

fn source_wire(ts: &mut oracle::TsOracle, name: &str, args: Value) -> String {
    let wire = serde_json::to_string(&args).unwrap();
    let response = ts.request(&json!({"id":2,"steps":[{"op":"callWire","args":[name,wire]}]}));
    assert_eq!(response["output"][0]["ok"], Value::Bool(true), "{response}");
    response["output"][0]["value"]
        .as_str()
        .expect("TypeScript wire result")
        .to_owned()
}

fn native_wire<T: serde::Serialize>(value: &T) -> String {
    js_json::stringify_lossless(&js_json::to_value(value).unwrap())
}

fn native_schema(path: &str) -> Vec<(String, String)> {
    let db = Connection::open(path).unwrap();
    db.prepare(
        "SELECT name, sql FROM sqlite_master
         WHERE name IN ('user_questions', 'user_questions_created_at_idx') ORDER BY name",
    )
    .unwrap()
    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
    .unwrap()
    .collect::<Result<Vec<_>, _>>()
    .unwrap()
}

fn source_schema(ts: &mut oracle::TsOracle, path: &str) -> Vec<(String, String)> {
    let response = ts.request(&json!({
        "id": 3,
        "steps": [{
            "op": "fixtureSql",
            "args": [path, "SELECT name, sql FROM sqlite_master WHERE name IN ('user_questions', 'user_questions_created_at_idx') ORDER BY name", []]
        }]
    }));
    assert_eq!(response["output"][0]["ok"], Value::Bool(true), "{response}");
    response["output"][0]["value"]
        .as_array()
        .expect("schema rows")
        .iter()
        .map(|row| {
            (
                row["name"].as_str().expect("schema object name").to_owned(),
                row["sql"].as_str().expect("schema SQL").to_owned(),
            )
        })
        .collect()
}

fn insert_question(path: &str, question: &str) -> i64 {
    post_user_question(
        path,
        &PostUserQuestionInput {
            target_host: None,
            target_session_id: "target-session".into(),
            question: question.into(),
            parent_id: None,
        },
    )
    .unwrap()
}

fn set_created_at(path: &str, rows: &[(i64, &str)]) {
    let db = Connection::open(path).unwrap();
    for (id, created_at) in rows {
        db.execute(
            "UPDATE user_questions SET created_at = ? WHERE id = ?",
            params![created_at, id],
        )
        .unwrap();
    }
}

fn source_exec(ts: &mut oracle::TsOracle, path: &str, sql: &str) {
    let response = ts.request(&json!({
        "id": 4,
        "steps": [{"op": "fixtureExec", "args": [path, sql]}]
    }));
    assert_eq!(response["output"][0]["ok"], Value::Bool(true), "{response}");
}

fn sql_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn stored_ids(db: &Connection, query: &str) -> Vec<i64> {
    db.prepare(query)
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn post_native_supervisor_request(path: &str, kind: SupervisorRequestKind, sender: &str) -> i64 {
    let deadline =
        pi_coding_agent::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + HOUR_MS);
    post_supervisor_request(
        path,
        &PostSupervisorRequestInput {
            sender_session_id: sender.into(),
            project_id: "project".into(),
            kind,
            payload: JsObject::new(),
            reply_to: None,
            deadline_at: deadline,
        },
    )
    .unwrap()
}

fn complete_native_request(path: &str, id: i64, token: &str, response: &str) {
    let claimed = claim_next_supervisor_request(path, &JsString::from(token))
        .unwrap()
        .expect("request should be claimable");
    assert_eq!(claimed.id, id);
    let response = js_json::parse_lossless(response).unwrap();
    complete_supervisor_request(path, id, &JsString::from(token), &response).unwrap();
}

fn post_source_supervisor_request(ts: &mut oracle::TsOracle, path: &str, kind: &str, sender: &str) -> i64 {
    let deadline =
        pi_coding_agent::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + HOUR_MS);
    source_call(
        ts,
        "postSupervisorRequest",
        json!([path, {
            "senderSessionId": sender,
            "projectId": "project",
            "kind": kind,
            "payload": {},
            "deadlineAt": deadline
        }]),
    )
    .as_i64()
    .expect("source request ID")
}

fn complete_source_request(ts: &mut oracle::TsOracle, path: &str, id: i64, token: &str, response: Value) {
    let claimed = source_call(ts, "claimNextSupervisorRequest", json!([path, token]));
    assert_eq!(claimed["id"].as_i64(), Some(id));
    source_call(ts, "completeSupervisorRequest", json!([path, id, token, response]));
}

#[test]
fn user_question_schema_matches_frozen_source_in_both_initialization_orders() {
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    let (_native_dir, native_first_path) = temp_db();
    assert!(list_user_questions(&native_first_path).unwrap().is_empty());
    assert!(
        source_call(&mut ts, "listUserQuestions", json!([native_first_path]))
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        native_schema(&native_first_path),
        source_schema(&mut ts, &native_first_path)
    );

    let (_source_dir, source_first_path) = temp_db();
    assert!(
        source_call(&mut ts, "listUserQuestions", json!([source_first_path]))
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(list_user_questions(&source_first_path).unwrap().is_empty());
    assert_eq!(
        native_schema(&source_first_path),
        source_schema(&mut ts, &source_first_path)
    );

    for (path, initialize_with_source) in [(&native_first_path, false), (&source_first_path, true)] {
        if initialize_with_source {
            let sql = format!(
                "INSERT INTO user_questions (target_session_id, question, status, created_at) VALUES ('s', 'q', 'invalid', '{VALID_CREATED_AT}')"
            );
            let error = ts.request(&json!({"id":5,"steps":[{"op":"fixtureExec","args":[path,sql]}]}));
            assert_eq!(error["output"][0]["ok"], Value::Bool(false), "{error}");
        } else {
            let db = Connection::open(path).unwrap();
            let sql = format!(
                "INSERT INTO user_questions (target_session_id, question, status, created_at) VALUES ('s', 'q', 'invalid', '{VALID_CREATED_AT}')"
            );
            assert!(db.execute(&sql, []).is_err());
        }
    }
}

#[test]
fn user_question_writes_and_reads_are_reciprocal_and_keep_ordering_and_nulls() {
    let (_directory, path) = temp_db();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let source_id = source_call(
        &mut ts,
        "postUserQuestion",
        json!([path, {"targetSessionId":"source-session","question":"Which runner?"}]),
    )
    .as_i64()
    .expect("source row ID");
    let source_row_wire = source_wire(&mut ts, "readUserQuestion", json!([path, source_id]));
    let native_row = read_user_question(&path, source_id).unwrap().unwrap();
    assert_eq!(native_row.target_host, None);
    assert_eq!(native_row.answer, None);
    assert_eq!(native_row.answered_at, None);
    assert_eq!(native_row.parent_id, None);
    assert_eq!(native_row.status, UserQuestionStatus::Open);
    assert_eq!(native_wire(&native_row), source_row_wire);

    let native_id = insert_question(&path, "Which database?");
    let source_row = source_call(&mut ts, "readUserQuestion", json!([path, native_id]));
    assert_eq!(
        native_wire(&read_user_question(&path, native_id).unwrap()),
        serde_json::to_string(&source_row).unwrap()
    );

    let now = pi_js_compat::date::js_now_millis() as i64;
    let created_at = pi_coding_agent::utils::iso_time::format_iso_millis(now);
    let db = Connection::open(&path).unwrap();
    db.execute("UPDATE user_questions SET created_at = ?", params![created_at])
        .unwrap();
    drop(db);

    let native_rows = list_user_questions(&path).unwrap();
    assert_eq!(
        native_rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![native_id, source_id]
    );
    assert_eq!(
        native_wire(&native_rows),
        source_wire(&mut ts, "listUserQuestions", json!([path]))
    );

    assert!(record_user_question_answer(&path, source_id, &"Rust answer".into()).unwrap());
    assert_eq!(
        native_wire(&read_user_question(&path, source_id).unwrap()),
        source_wire(&mut ts, "readUserQuestion", json!([path, source_id])),
    );
    assert!(
        source_call(
            &mut ts,
            "recordUserQuestionAnswer",
            json!([path, native_id, "Source answer"]),
        )
        .as_bool()
        .unwrap()
    );
    assert_eq!(
        native_wire(&read_user_question(&path, native_id).unwrap()),
        source_wire(&mut ts, "readUserQuestion", json!([path, native_id])),
    );
    assert!(!record_user_question_answer(&path, i64::MAX, &"missing".into()).unwrap());
    assert!(read_user_question(&path, i64::MAX).unwrap().is_none());
}

#[test]
fn supervisor_question_retention_is_three_days_and_keeps_recent_completed_questions() {
    let now = pi_js_compat::date::js_now_millis() as i64;
    let expired_created = pi_coding_agent::utils::iso_time::format_iso_millis(now - 4 * DAY_MS);
    let recent_created = pi_coding_agent::utils::iso_time::format_iso_millis(now - 2 * DAY_MS);
    let old_completion = recent_created.clone();
    let answer = r#"{"kind":"answer","answers":{}}"#;

    let (_native_dir, native_path) = temp_db();
    let expired_id = post_native_supervisor_request(&native_path, SupervisorRequestKind::Question, "expired");
    complete_native_request(&native_path, expired_id, "expired-claim", answer);
    let recent_id = post_native_supervisor_request(&native_path, SupervisorRequestKind::Question, "recent");
    complete_native_request(&native_path, recent_id, "recent-claim", answer);
    let review_id = post_native_supervisor_request(&native_path, SupervisorRequestKind::GoalIdleReview, "review");
    complete_native_request(
        &native_path,
        review_id,
        "review-claim",
        r#"{"kind":"pause","reason":"done"}"#,
    );
    let native_db = Connection::open(&native_path).unwrap();
    native_db
        .execute(
            "UPDATE supervisor_requests SET created_at = ? WHERE id = ?",
            params![expired_created, expired_id],
        )
        .unwrap();
    native_db
        .execute(
            "UPDATE supervisor_requests SET created_at = ?, completed_at = ? WHERE id = ?",
            params![recent_created, old_completion, recent_id],
        )
        .unwrap();
    native_db
        .execute(
            "UPDATE supervisor_requests SET completed_at = ? WHERE id = ?",
            params![old_completion, review_id],
        )
        .unwrap();
    drop(native_db);

    assert!(read_supervisor_request(&native_path, expired_id).unwrap().is_none());
    assert!(read_supervisor_request(&native_path, recent_id).unwrap().is_some());
    assert!(read_supervisor_request(&native_path, review_id).unwrap().is_none());

    let (_source_dir, source_path) = temp_db();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let expired_id = post_source_supervisor_request(&mut ts, &source_path, "question", "expired");
    complete_source_request(
        &mut ts,
        &source_path,
        expired_id,
        "expired-claim",
        json!({"kind":"answer","answers":{}}),
    );
    let recent_id = post_source_supervisor_request(&mut ts, &source_path, "question", "recent");
    complete_source_request(
        &mut ts,
        &source_path,
        recent_id,
        "recent-claim",
        json!({"kind":"answer","answers":{}}),
    );
    let review_id = post_source_supervisor_request(&mut ts, &source_path, "goal_idle_review", "review");
    complete_source_request(
        &mut ts,
        &source_path,
        review_id,
        "review-claim",
        json!({"kind":"pause","reason":"done"}),
    );
    let update_sql = format!(
        "UPDATE supervisor_requests SET created_at = {} WHERE id = {expired_id}; UPDATE supervisor_requests SET created_at = {}, completed_at = {} WHERE id = {recent_id}; UPDATE supervisor_requests SET completed_at = {} WHERE id = {review_id}",
        sql_literal(&expired_created),
        sql_literal(&recent_created),
        sql_literal(&old_completion),
        sql_literal(&old_completion),
    );
    source_exec(&mut ts, &source_path, &update_sql);

    assert!(source_call(&mut ts, "readSupervisorRequest", json!([source_path, expired_id])).is_null());
    assert!(!source_call(&mut ts, "readSupervisorRequest", json!([source_path, recent_id])).is_null());
    assert!(source_call(&mut ts, "readSupervisorRequest", json!([source_path, review_id])).is_null());
    assert!(read_supervisor_request(&source_path, recent_id).unwrap().is_some());
}

#[test]
fn frozen_question_retention_deletes_at_the_exact_three_day_cutoff() {
    let now_ms = pi_js_compat::date::js_now_millis() as i64;
    let cutoff = pi_coding_agent::utils::iso_time::format_iso_millis(now_ms - QUESTION_RETENTION_MS);
    let newer = pi_coding_agent::utils::iso_time::format_iso_millis(now_ms - QUESTION_RETENTION_MS + 1);
    let (_directory, path) = temp_db();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    let expired_user_id = source_call(
        &mut ts,
        "postUserQuestion",
        json!([path, {"targetSessionId":"s","question":"At cutoff?"}]),
    )
    .as_i64()
    .unwrap();
    let retained_user_id = source_call(
        &mut ts,
        "postUserQuestion",
        json!([path, {"targetSessionId":"s","question":"One millisecond newer?"}]),
    )
    .as_i64()
    .unwrap();
    let expired_request_id = post_source_supervisor_request(&mut ts, &path, "question", "expired");
    let retained_request_id = post_source_supervisor_request(&mut ts, &path, "question", "retained");
    let update_sql = format!(
        "UPDATE user_questions SET created_at = CASE id WHEN {expired_user_id} THEN {} WHEN {retained_user_id} THEN {} END; UPDATE supervisor_requests SET created_at = CASE id WHEN {expired_request_id} THEN {} WHEN {retained_request_id} THEN {} END WHERE kind = 'question'",
        sql_literal(&cutoff),
        sql_literal(&newer),
        sql_literal(&cutoff),
        sql_literal(&newer),
    );
    source_exec(&mut ts, &path, &update_sql);

    let cleanup = ts.request(&json!({
        "id": 7,
        "steps": [{"op": "retentionAt", "args": [path, now_ms]}]
    }));
    assert_eq!(cleanup["output"][0]["ok"], Value::Bool(true), "{cleanup}");
    let db = Connection::open(&path).unwrap();
    assert_eq!(
        stored_ids(&db, "SELECT id FROM user_questions ORDER BY id"),
        vec![retained_user_id]
    );
    assert_eq!(
        stored_ids(
            &db,
            "SELECT id FROM supervisor_requests WHERE kind = 'question' ORDER BY id"
        ),
        vec![retained_request_id],
    );
}

#[test]
fn user_question_retention_is_three_days_from_creation_for_open_and_answered_rows() {
    let now = pi_js_compat::date::js_now_millis() as i64;
    let expired_at = pi_coding_agent::utils::iso_time::format_iso_millis(now - QUESTION_RETENTION_MS - SECOND_MS);
    let retained_at = pi_coding_agent::utils::iso_time::format_iso_millis(now - 2 * DAY_MS);

    let (_native_dir, native_path) = temp_db();
    let expired_open = insert_question(&native_path, "Old open question?");
    let expired_answered = insert_question(&native_path, "Old answered question?");
    let retained_answered = insert_question(&native_path, "Recent answered question?");
    assert!(record_user_question_answer(&native_path, expired_answered, &"old answer".into()).unwrap());
    assert!(record_user_question_answer(&native_path, retained_answered, &"recent answer".into()).unwrap());
    set_created_at(
        &native_path,
        &[
            (expired_open, &expired_at),
            (expired_answered, &expired_at),
            (retained_answered, &retained_at),
        ],
    );
    let native_rows = list_user_questions(&native_path).unwrap();
    assert_eq!(
        native_rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![retained_answered]
    );
    assert_eq!(native_rows[0].status, UserQuestionStatus::Answered);

    let (_source_dir, source_path) = temp_db();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let expired_open = source_call(
        &mut ts,
        "postUserQuestion",
        json!([source_path, {"targetSessionId":"s","question":"Old open question?"}]),
    )
    .as_i64()
    .unwrap();
    let expired_answered = source_call(
        &mut ts,
        "postUserQuestion",
        json!([source_path, {"targetSessionId":"s","question":"Old answered question?"}]),
    )
    .as_i64()
    .unwrap();
    let retained_answered = source_call(
        &mut ts,
        "postUserQuestion",
        json!([source_path, {"targetSessionId":"s","question":"Recent answered question?"}]),
    )
    .as_i64()
    .unwrap();
    assert!(
        source_call(
            &mut ts,
            "recordUserQuestionAnswer",
            json!([source_path, expired_answered, "old answer"])
        )
        .as_bool()
        .unwrap()
    );
    assert!(
        source_call(
            &mut ts,
            "recordUserQuestionAnswer",
            json!([source_path, retained_answered, "recent answer"])
        )
        .as_bool()
        .unwrap()
    );
    let update_sql = format!(
        "UPDATE user_questions SET created_at = CASE id WHEN {expired_open} THEN {} WHEN {expired_answered} THEN {} WHEN {retained_answered} THEN {} END",
        sql_literal(&expired_at),
        sql_literal(&expired_at),
        sql_literal(&retained_at),
    );
    source_exec(&mut ts, &source_path, &update_sql);
    let source_rows = source_call(&mut ts, "listUserQuestions", json!([source_path]));
    assert_eq!(
        source_rows
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![retained_answered],
    );
    assert_eq!(list_user_questions(&source_path).unwrap().len(), 1);
}
