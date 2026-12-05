//! Differential: supervisor response parsing against the pinned TypeScript module.

use pi_coding_agent::core::session_control_db::SupervisorResponse;
use pi_js_compat::js_json as json;

#[test]
fn response_serialization_is_stable() {
    assert_eq!(
        pi_js_compat::js_json::to_value(&SupervisorResponse::Continue {
            instructions: "Continue the goal.".to_owned().into(),
            reason: "recovered".to_owned().into(),
        })
        .unwrap(),
        json!({"kind": "continue", "reason": "recovered", "instructions": "Continue the goal."})
    );
    assert_eq!(
        serde_json::to_string(&SupervisorResponse::Continue {
            instructions: "Continue the goal.".to_owned().into(),
            reason: "recovered".to_owned().into(),
        })
        .unwrap(),
        r#"{"instructions":"Continue the goal.","kind":"continue","reason":"recovered"}"#
    );
    assert_eq!(
        serde_json::to_string(&SupervisorResponse::Advisory {
            answer: "Nothing is missing.".to_owned().into(),
        })
        .unwrap(),
        r#"{"answer":"Nothing is missing.","kind":"advisory"}"#
    );
}
