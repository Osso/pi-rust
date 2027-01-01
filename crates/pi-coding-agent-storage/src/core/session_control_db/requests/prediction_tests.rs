use super::*;
use crate::core::session_control_db::retain_control_db_connection;
use crate::utils::iso_time::format_iso_millis;
use pi_js_compat::js_json;
use std::sync::Barrier;

fn question_db() -> (tempfile::TempDir, JsString) {
    let directory = tempfile::tempdir().unwrap();
    let path = JsString::from(directory.path().join("control.sqlite").to_str().unwrap());
    (directory, path)
}

fn post_question(path: &JsString) -> i64 {
    post_supervisor_request(
        path,
        &PostSupervisorRequestInput {
            sender_session_id: "sender".into(),
            project_id: "project".into(),
            kind: SupervisorRequestKind::Question,
            payload: JsObject::new(),
            reply_to: None,
            deadline_at: format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + 60_000),
        },
    )
    .unwrap()
}

fn claim_question(path: &JsString, id: i64) -> JsString {
    let token = JsString::from("claim");
    assert_eq!(claim_next_supervisor_request(path, &token).unwrap().unwrap().id, id);
    token
}

fn post_reference_question(path: &JsString, created_at: &str) -> SupervisorRequest {
    let id = post_question(path);
    with_control_db(path, |db| {
        db.execute(
            "UPDATE supervisor_requests SET created_at = ? WHERE id = ?",
            params![created_at, id],
        )?;
        Ok(())
    })
    .unwrap();
    read_supervisor_request(path, id).unwrap().unwrap()
}

fn reference_after_now(path: &JsString) -> SupervisorRequest {
    post_reference_question(
        path,
        &format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + 1_000),
    )
}

fn user_answers() -> JsObject {
    [("Question".into(), JsValue::String("Custom answer".into()))]
        .into_iter()
        .collect()
}

fn supervisor_answer(answer: u8) -> JsValue {
    js_json!({"kind": "answer", "answeredBy": "supervisor", "answers": {
        "Question": {"answer": answer.to_string(), "reason": ""}
    }})
}

#[test]
fn question_prediction_migrates_existing_answers_without_inventing_predictions() {
    let (_directory, path) = question_db();
    let id = post_question(&path);
    let token = claim_question(&path, id);
    complete_supervisor_request(&path, id, &token, &js_json!({"kind": "escalate", "reason": "Ask user"})).unwrap();
    let answered = answer_escalated_question(&path, id, &user_answers(), &[])
        .unwrap()
        .unwrap();
    let current = reference_after_now(&path);
    with_control_db(&path, |db| {
        db.execute_batch("ALTER TABLE supervisor_requests DROP COLUMN question_prediction_json")?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        recent_question_predictions(&path, &current).unwrap(),
        [(answered, None)]
    );
}

#[test]
fn question_prediction_race_stores_only_the_winning_response_and_choices() {
    let (_directory, path) = question_db();
    let id = post_question(&path);
    let token = claim_question(&path, id);
    let start = Barrier::new(2);
    let results = std::thread::scope(|scope| {
        [0, 2]
            .map(|choice| {
                let (path, token, start) = (&path, &token, &start);
                scope.spawn(move || {
                    let response = supervisor_answer(choice);
                    start.wait();
                    complete_predicted_question(path, id, token, &response, &[Some(choice), None])
                })
            })
            .map(|thread| thread.join().unwrap())
    });
    let winner = match results {
        [Ok(()), Err(error)] => {
            assert_eq!(error, supervisor_claim_lost(id));
            0
        }
        [Err(error), Ok(())] => {
            assert_eq!(error, supervisor_claim_lost(id));
            2
        }
        results => panic!("expected exactly one winning completion, got {results:?}"),
    };
    let stored = read_supervisor_request(&path, id).unwrap().unwrap();
    assert_eq!(stored.response, Some(supervisor_answer(winner)));
    assert!(
        js_json::to_value(&stored)
            .unwrap()
            .get("questionPredictionJson")
            .is_none()
    );
    let stored_prediction: String = with_control_db(&path, |db| {
        Ok(db.query_row(
            "SELECT question_prediction_json FROM supervisor_requests WHERE id = ?",
            [id],
            |row| row.get(0),
        )?)
    })
    .unwrap();
    assert_eq!(stored_prediction, format!("[{winner},null]"));
}

#[test]
fn question_prediction_survives_user_correction_and_history_omits_images() {
    let (_directory, path) = question_db();
    let id = post_question(&path);
    let token = claim_question(&path, id);
    let prediction = [Some(0), Some(4), None];
    complete_predicted_question(&path, id, &token, &supervisor_answer(4), &prediction).unwrap();
    let current = reference_after_now(&path);
    assert!(recent_question_predictions(&path, &current).unwrap().is_empty());
    let images = [QuestionAnswerImage {
        question: "Question".into(),
        mime_type: "image/png".into(),
        data: "aW1hZ2U=".into(),
    }];
    let revised = revise_question_answer(&path, id, &user_answers(), &images)
        .unwrap()
        .unwrap();
    let current = reference_after_now(&path);
    let history = recent_question_predictions(&path, &current).unwrap();
    let [(entry, choices)] = history.as_slice() else {
        panic!("expected one corrected question");
    };
    assert_eq!(entry.id, id);
    assert_eq!(choices.as_deref(), Some(prediction.as_slice()));
    let answer = entry
        .response
        .as_ref()
        .unwrap()
        .get("answers")
        .unwrap()
        .get("Question")
        .unwrap();
    assert_eq!(
        answer.get("answer").and_then(JsValue::as_string),
        Some(&JsString::from("Custom answer"))
    );
    assert!(answer.get("images").is_none());
    assert_eq!(read_supervisor_request(&path, id).unwrap(), Some(revised));
}

#[test]
fn question_prediction_history_checks_scope_retention_and_latest_answer_time() {
    let (_directory, path) = question_db();
    let _retained = retain_control_db_connection(&path).unwrap();
    let now = pi_js_compat::date::js_now_millis() as i64;
    let current = post_reference_question(&path, &format_iso_millis(now - 10_000));
    let cases = [
        ("sender", "project", "user", now - 30_000, now - 12_000, None),
        ("sender", "project", "local", now - 25_000, now - 15_000, None),
        (
            "sender",
            "project",
            "user",
            now - 25_000,
            now - 14_000,
            Some(now - 11_000),
        ),
        (
            "sender",
            "project",
            "user",
            now - 25_000,
            now - 14_000,
            Some(now - 8_000),
        ),
        ("sender", "project", "user", now - 25_000, now - 10_000, None),
        ("sender", "project", "user", now - 9_000, now - 8_000, None),
        ("sender", "other", "user", now - 25_000, now - 15_000, None),
        ("other", "project", "user", now - 25_000, now - 15_000, None),
        (
            "sender",
            "project",
            "user",
            now - super::super::QUESTION_RETENTION_MS,
            now - 15_000,
            None,
        ),
    ];
    let ids = cases.map(|(sender, project, source, created, completed, revised)| {
        let mut response = js_json!({"kind": "answer", "answeredBy": source, "answers": {}});
        if let Some(revised) = revised {
            response
                .as_object_mut()
                .unwrap()
                .insert("revisedAt".into(), JsValue::String(format_iso_millis(revised).into()));
        }
        let status = if source == "local" { "cancelled" } else { "completed" };
        with_control_db(&path, |db| {
            db.execute(
                "INSERT INTO supervisor_requests (sender_session_id, project_id, kind, payload_json, deadline_at,
                 status, created_at, completed_at, response_json) VALUES (?, ?, 'question', '{}', ?, ?, ?, ?, ?)",
                params![
                    sender,
                    project,
                    current.deadline_at,
                    status,
                    format_iso_millis(created),
                    format_iso_millis(completed),
                    js_json::stringify_lossless(&response)
                ],
            )?;
            Ok(db.last_insert_rowid())
        })
        .unwrap()
    });
    let history = recent_question_predictions(&path, &current).unwrap();
    let found: Vec<_> = history
        .into_iter()
        .map(|(request, prediction)| (request.id, prediction))
        .collect();
    assert_eq!(found, [(ids[2], None), (ids[0], None), (ids[1], None)]);
}
