//! Reciprocal frozen-source proofs for escalated Supervisor-question storage.

use pi_coding_agent::core::session_control_db::QuestionAnswerSource;
use pi_js_compat::js_json::{self};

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
