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

fn plain_frame(value: &JsValue) -> JsString {
    JsString::join(
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|line| pi_tui::utils::strip_terminal_sequences(line.as_string().unwrap())),
        "\n",
    )
}

#[tokio::test]
async fn gap_interactive_question_bounds_blank_back_custom_and_cancel() {
    let params = json!({"question":"Pick a database for the new project","options":[{"label":"SQLite","description":"Embedded database"},{"label":"Postgres"}]});
    let actual = harness::run_form("question", question::question_extension, json!({
        "params":params,"widths":[30,80],"steps":[{"input":"\x1b[A"},{"input":"\x1b[B"},{"input":"\x1b[B"},{"input":"\x1b[B"},{"input":"\r"},{"input":"\r"},{"input":"\r"},{"input":"discard"},{"input":"\x1b"},{"input":"\r"},{"input":"  DuckDB  "},{"invalidate":true},{"input":"\r"}]
    })).await;
    let frames = actual["renders"].as_array().unwrap();
    assert_eq!(frames[0], frames[1]);
    assert_eq!(frames[3], frames[4]);
    assert_eq!(frames[3], frames[6]);
    assert_eq!(frames[3], frames[9]);
    assert_eq!(frames[11], frames[12]);
    assert_eq!(
        frames[0][0], frames[0][1],
        "source cache retains the first rendered width"
    );
    assert!(plain_frame(&frames[0][0]).contains("Embedded database"));
    assert_eq!(
        actual["result"]["details"],
        pi_js_compat::js_json!({"question":"Pick a database for the new project","options":["SQLite","Postgres"],"answer":"DuckDB","wasCustom":true})
    );
    assert_eq!(
        actual["result"]["content"],
        pi_js_compat::js_json!([{"type":"text","text":"User wrote: DuckDB"}])
    );
    assert_eq!(plain_frame(&actual["renderResult"]).trim(), "✓ (wrote) DuckDB");
    assert!(plain_frame(&actual["renderCall"]).contains("1. SQLite, 2. Postgres, 3. Type something."));
    let cancelled = harness::run_form(
        "question",
        question::question_extension,
        json!({"params":params,"widths":[30],"steps":[{"input":"\x1b"}]}),
    )
    .await;
    assert_eq!(cancelled["result"]["details"]["answer"], JsValue::Null);
    assert_eq!(plain_frame(&cancelled["renderResult"]).trim(), "Cancelled");
}

#[tokio::test]
async fn gap_interactive_questionnaire_answer_order_and_summary() {
    let params = json!({"questions":[{"id":"storage","prompt":"Pick storage","options":[{"value":"sqlite","label":"SQLite"}]},{"id":"priority","label":"Priority","prompt":"Pick urgency","allowOther":false,"options":[{"value":"now","label":"Now"},{"value":"later","label":"Later"}]}]});
    let actual = harness::run_form("questionnaire", questionnaire::questionnaire_extension, json!({"params":params,"widths":[80],"steps":[{"input":"\t"},{"input":"\r"},{"input":"\t"},{"input":"\r"},{"input":"\x1b[B"},{"input":"\r"},{"input":"\t"},{"input":"\x1b[B"},{"input":"\r"},{"input":"\r"},{"input":"\t"},{"input":"\r"}]})).await;
    // Answer priority first, then storage, then replace both: insertion order is unchanged.
    assert_eq!(
        actual["result"]["details"]["answers"],
        pi_js_compat::js_json!([
            {"id":"priority","value":"later","label":"Later","wasCustom":false,"index":2},
            {"id":"storage","value":"(no response)","label":"(no response)","wasCustom":true}
        ])
    );
    assert_eq!(actual["result"]["details"]["cancelled"], pi_js_compat::js_json!(false));
    assert_eq!(
        actual["result"]["details"]["questions"][0]["label"],
        pi_js_compat::js_json!("Q1")
    );
    assert_eq!(
        actual["result"]["details"]["questions"][0]["allowOther"],
        pi_js_compat::js_json!(true)
    );
    assert_eq!(
        actual["result"]["content"],
        pi_js_compat::js_json!([{"type":"text","text":"Priority: user selected: 2. Later\nQ1: user wrote: (no response)"}])
    );
    let summary = plain_frame(&actual["renderResult"]);
    assert!(
        summary.contains("Later") && summary.contains("(no response)"),
        "{summary:?}"
    );
    let partial = harness::run_form(
        "questionnaire",
        questionnaire::questionnaire_extension,
        json!({"params":params,"widths":[80],"steps":[{"input":"\r"},{"input":"\x1b"}]}),
    )
    .await;
    assert_eq!(partial["result"]["details"]["cancelled"], pi_js_compat::js_json!(true));
    assert_eq!(
        partial["result"]["details"]["answers"],
        pi_js_compat::js_json!([{"id":"storage","value":"sqlite","label":"SQLite","wasCustom":false,"index":1}])
    );
}
