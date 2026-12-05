use pi_agent_core::agent::AgentMessage;
use pi_ai::types::InputSource;
use pi_coding_agent::core::agent_session::QueuedMessagePreview;
use pi_coding_agent::modes::interactive::coordination_visibility::{
    compact_coordination_text, is_coordination_message, is_coordination_preview,
};
use pi_js_compat::js_json::{self, JsString};

#[test]
fn raw_envelope_units_match_without_projection() {
    let raw = JsString::from("From:\n- agent: ") + JsString::from_utf16(vec![0xd800]) + "\n\nMessage:\n";
    let preview = QueuedMessagePreview {
        text: raw.clone(),
        input_source: Some(InputSource::Extension),
        custom_type: None,
    };
    assert!(is_coordination_preview(&preview));
    let message = js_json::from_value(
        &pi_js_compat::js_json!({"role":"user","content":raw,"inputSource":"extension","timestamp":0}),
    )
    .unwrap();
    assert!(is_coordination_message(&message));
}

#[test]
fn compacts_question_replies_and_periodic_audit_messages() {
    let question_text = JsString::from(
        "From:\n- session: abc\n- agent: main\n\nMessage:\nUser answered questions (request request-123):\n- Preferred model? → Kimi",
    );
    let question_message: AgentMessage = js_json::from_value(&pi_js_compat::js_json!({
        "role":"user","content":question_text.clone(),"inputSource":"extension","timestamp":0
    }))
    .unwrap();
    let question_coordination = is_coordination_message(&question_message);
    assert!(!question_coordination);
    assert_eq!(
        compact_coordination_text(&question_text, question_coordination),
        JsString::from("User answered questions:\n- Preferred model? → Kimi")
    );

    let periodic_text =
        JsString::from("From:\n- agent: main\n\nMessage:\n[periodic-checks: complete]\nFull audit report follows");
    let periodic_message: AgentMessage = js_json::from_value(&pi_js_compat::js_json!({
        "role":"user","content":periodic_text.clone(),"inputSource":"extension","timestamp":0
    }))
    .unwrap();
    let periodic_coordination = is_coordination_message(&periodic_message);
    assert!(periodic_coordination);
    assert_eq!(
        compact_coordination_text(&periodic_text, periodic_coordination),
        JsString::from("[periodic-checks: complete]")
    );
    assert_eq!(compact_coordination_text(&periodic_text, false), periodic_text);
}
