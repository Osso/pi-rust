#[path = "support/extension_forms.rs"]
mod harness;
#[path = "../examples/extensions/question.rs"]
mod question;
#[path = "../examples/extensions/questionnaire.rs"]
mod questionnaire;

use pi_js_compat::js_json::{JsString, JsValue};
use serde_json::json;

#[tokio::test]
async fn empty_questionnaire_options_do_not_select_and_escape_cancels() {
    let actual = harness::run_form(
        "questionnaire",
        questionnaire::questionnaire_extension,
        json!({
            "params":{"questions":[{"id":"none","prompt":"No choices","options":[],"allowOther":false}]},
            "widths":[24,40],
            "steps":[{"input":"\x1b[B"},{"input":"\r"},{"input":"\x1b"}]
        }),
    )
    .await;
    assert_eq!(
        actual["result"]["details"],
        pi_js_compat::js_json!({"questions":[{"id":"none","prompt":"No choices","options":[],"allowOther":false,"label":"Q1"}],"answers":[],"cancelled":true})
    );
    assert_eq!(
        actual["result"]["content"],
        pi_js_compat::js_json!([{"type":"text","text":"User cancelled the questionnaire"}])
    );
    let frames = actual["renders"].as_array().unwrap();
    assert_eq!(frames.len(), 4, "Down and Enter must not finish the form");
    assert!(frames.iter().all(|frame| frame == &frames[0]));
}

fn assert_raw_unit_in_frame(frame: &JsValue) {
    let lines = frame[0].as_array().unwrap();
    assert!(
        lines
            .iter()
            .any(|line| line.as_string().unwrap().units().contains(&0xd800)),
        "raw input unit missing from frame {frame:?}"
    );
}

#[tokio::test]
async fn question_preserves_unmatched_utf16_in_custom_answer_and_frame() {
    let actual = harness::run_form("question", question::question_extension, json!({
        "params":{"question":"Pick a database","options":[{"label":"SQLite"},{"label":"Postgres"}]},
        "widths":[30],
        "steps":[{"input":"\x1b[B"},{"input":"\x1b[B"},{"input":"\r"},{"inputUnits":[55296]},{"invalidate":true},{"input":"\r"}]
    })).await;
    let expected = JsString::from_utf16(vec![0xd800]);
    assert_eq!(actual["result"]["details"]["answer"], JsValue::String(expected));
    assert_raw_unit_in_frame(&actual["renders"][4]);
    assert_raw_unit_in_frame(&actual["renders"][5]);
}

#[tokio::test]
async fn questionnaire_preserves_unmatched_utf16_in_custom_answer_and_frame() {
    let actual = harness::run_form("questionnaire", questionnaire::questionnaire_extension, json!({
        "params":{"questions":[{"id":"storage","prompt":"Pick storage","options":[{"value":"sqlite","label":"SQLite"}]}]},
        "widths":[30],
        "steps":[{"input":"\x1b[B"},{"input":"\r"},{"inputUnits":[55296]},{"invalidate":true},{"input":"\r"}]
    })).await;
    let expected = JsString::from_utf16(vec![0xd800]);
    assert_eq!(
        actual["result"]["details"]["answers"][0]["label"],
        JsValue::String(expected)
    );
    assert_raw_unit_in_frame(&actual["renders"][3]);
    assert_raw_unit_in_frame(&actual["renders"][4]);
}
