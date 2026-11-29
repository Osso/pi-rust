//! Differential: supervisor response parsing against the pinned TypeScript module.

use crate::shared_oracle as oracle;
use pi_js_compat::js_json::{JsObject, JsString};

use pi_coding_agent::core::session_control_db::{
    SupervisorRequest, SupervisorRequestKind, SupervisorRequestStatus, SupervisorResponse,
};
use pi_coding_agent::supervisor::service::{
    SUPERVISOR_REQUEST_POLICY, build_supervisor_prompt, parse_supervisor_response,
    parse_supervisor_response_with_payload,
};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsValue as Value;

const SOURCE_MODULE: &str = "packages/coding-agent/src/supervisor/service.ts";

fn stringify_supervisor_response(response: &SupervisorResponse) -> String {
    json::stringify_lossless(&json::to_value(response).expect("Supervisor response serializes"))
}

#[test]
fn request_policy_and_prompts_match_the_pinned_typescript_module() {
    let prompt_cases = [
        (
            "approval",
            SupervisorRequestKind::ApprovalReview,
            json!({"toolName":"read","input":{"path":"README.md"}}),
        ),
        (
            "goal-set",
            SupervisorRequestKind::GoalSetReview,
            json!({"currentObjective":"ship","proposedObjective":"test"}),
        ),
        (
            "goal-idle",
            SupervisorRequestKind::GoalIdleReview,
            json!({"objective":"finish","openQuestions":[]}),
        ),
        (
            "goal-completion",
            SupervisorRequestKind::GoalCompletionReview,
            json!({"objective":"finish","userMessages":["ship"]}),
        ),
        (
            "question",
            SupervisorRequestKind::Question,
            json!({"questions":[{"question":"Which runner?"}]}),
        ),
        (
            "advisory",
            SupervisorRequestKind::SupervisorAdvisory,
            json!({"question":"Is this safe?"}),
        ),
    ];
    let mut cases = vec![json!({"kind":"policy","name":"policy"})];
    let mut actual = vec![json!({"name":"policy","value":SUPERVISOR_REQUEST_POLICY})];
    for (name, kind, payload) in prompt_cases {
        let payload = payload.as_object().expect("request payload object").clone();
        let request = SupervisorRequest {
            id: 7,
            sender_session_id: "session-7".into(),
            project_id: "pi".into(),
            kind,
            payload: payload.clone(),
            deadline_at: "2026-11-15T01:20:00.000Z".into(),
            status: SupervisorRequestStatus::Claimed,
            created_at: "2026-11-15T01:05:00.000Z".into(),
            claimed_at: Some("2026-11-15T01:05:01.000Z".into()),
            claim_token: Some("claim-7".into()),
            completed_at: None,
            response: None,
            reply_to: None,
        };
        cases.push(json!({
            "kind":"prompt",
            "name":name,
            "request":{
                "deadlineAt":request.deadline_at.clone(),
                "kind":kind.clone(),
                "payload":Value::Object(payload.clone()),
                "projectId":request.project_id.clone(),
                "senderSessionId":request.sender_session_id.clone(),
            }
        }));
        actual.push(json!({"name":name,"value":build_supervisor_prompt(&request)}));
    }
    let mut ts = oracle::TsOracle::spawn("coding-agent-supervisor-service-oracle.ts", SOURCE_MODULE);
    let expected = ts.request(&json!({"id": 1, "operation": "supervisor", "cases": cases}));
    assert_eq!(expected["ok"], Value::Bool(true), "{expected:?}");
    assert_eq!(
        actual,
        expected["output"]["results"]
            .as_array()
            .expect("source results")
            .clone()
    );
}

#[test]
fn parsed_responses_match_the_typescript_module() {
    let parse_cases = supervisor_response_cases();
    let parse_question_cases = question_response_cases();
    let mut cases = Vec::new();
    for (name, kind, response) in &parse_cases {
        cases.push(json!({"kind": "parse", "name": name, "requestKind": kind, "response": response}));
    }
    for (name, payload, response) in &parse_question_cases {
        cases.push(json!({"kind":"parse","name":name,"requestKind":"question","payload":payload,"response":response}));
    }
    let mut ts = oracle::TsOracle::spawn("coding-agent-supervisor-service-oracle.ts", SOURCE_MODULE);
    let response = ts.request(&json!({"id": 1, "operation": "supervisor", "cases": cases}));
    assert_eq!(
        response["ok"],
        pi_js_compat::js_json::JsValue::Bool(true),
        "{response:?}"
    );
    let ts_results = response["output"]["results"].as_array().expect("results");

    let mut index = 0;
    for (name, kind, raw) in &parse_cases {
        let request_kind = match *kind {
            "approval_review" => SupervisorRequestKind::ApprovalReview,
            "goal_set_review" => SupervisorRequestKind::GoalSetReview,
            "supervisor_advisory" => SupervisorRequestKind::SupervisorAdvisory,
            "question" => SupervisorRequestKind::Question,
            "goal_completion_review" => SupervisorRequestKind::GoalCompletionReview,
            _ => SupervisorRequestKind::GoalIdleReview,
        };
        let parsed = parse_supervisor_response(request_kind, raw)
            .map(|response| stringify_supervisor_response(&response))
            .unwrap_or_else(|| "null".into());
        assert_eq!(ts_results[index]["name"], json!(*name));
        assert_eq!(
            JsString::from(parsed),
            *ts_results[index]["value"].as_string().unwrap(),
            "parse {name}"
        );
        index += 1;
    }
    for (name, payload, raw) in &parse_question_cases {
        let payload = payload.as_object().expect("question payload is an object");
        let parsed = parse_supervisor_response_with_payload(SupervisorRequestKind::Question, raw, payload)
            .map(|response| stringify_supervisor_response(&response))
            .unwrap_or_else(|| "null".into());
        assert_eq!(ts_results[index]["name"], json!(*name));
        assert_eq!(
            JsString::from(parsed.clone()),
            *ts_results[index]["value"].as_string().unwrap(),
            "parse {name}"
        );
        if parsed != "null" {
            let rust_response = json::parse_lossless(&parsed).expect("Rust response JSON");
            let roundtrip = ts.request(&json!({
                "id": 2,
                "operation": "supervisor",
                "cases": [{
                    "kind":"parse",
                    "name":format!("roundtrip-{name}"),
                    "requestKind":"question",
                    "payload":Value::Object(payload.clone()),
                    "response":rust_response
                }]
            }));
            assert_eq!(
                roundtrip["output"]["results"][0]["value"],
                json!(parsed.clone()),
                "frozen parser accepts Rust response for {name}"
            );
        }
        index += 1;
    }
    assert_eq!(index, ts_results.len());
}

fn supervisor_response_cases() -> Vec<(&'static str, &'static str, Value)> {
    vec![
        (
            "approve-string",
            "approval_review",
            json!("{\"kind\":\"approve\",\"reason\":\"bounded\"}"),
        ),
        (
            "reject-object",
            "approval_review",
            json!({"kind": "reject", "reason": "unsafe"}),
        ),
        (
            "content-text",
            "goal_completion_review",
            json!({"content": [{"type": "text", "text": "{\"kind\":\"complete\",\"reason\":\"done\"}"}]}),
        ),
        (
            "empty-first-text-falls-through",
            "approval_review",
            json!({"kind":"approve","reason":"ok","content":[{"type":"text","text":""},{"type":"text","text":"invalid"}]}),
        ),
        (
            "nonempty-invalid-text-does-not-fall-through",
            "approval_review",
            json!({"kind":"approve","reason":"ok","content":[{"type":"text","text":"invalid"}]}),
        ),
        (
            "wrong-kind",
            "goal_set_review",
            json!({"kind": "continue", "reason": "wrong kind"}),
        ),
        (
            "approval-complete",
            "approval_review",
            json!({"kind": "complete", "reason": "done"}),
        ),
        (
            "continue-valid",
            "goal_idle_review",
            json!({"kind": "continue", "reason": "recovered", "instructions": "Continue the goal."}),
        ),
        (
            "continue-blank",
            "goal_idle_review",
            json!({"kind": "continue", "reason": "recovered", "instructions": "  "}),
        ),
        (
            "pause",
            "goal_idle_review",
            json!({"kind": "pause", "reason": "waiting for user input"}),
        ),
        (
            "error",
            "goal_idle_review",
            json!({"kind": "error", "reason": "service unavailable"}),
        ),
        (
            "advisory",
            "supervisor_advisory",
            json!({"kind": "advisory", "answer": "Nothing is missing."}),
        ),
        (
            "advisory-blank",
            "supervisor_advisory",
            json!({"kind": "advisory", "answer": "  "}),
        ),
        (
            "set",
            "goal_set_review",
            json!({"kind": "set", "reason": "additive", "objective": "add tests"}),
        ),
        (
            "set-blank",
            "goal_set_review",
            json!({"kind": "set", "reason": "x", "objective": " "}),
        ),
        ("not-json", "goal_idle_review", json!("not json")),
        ("null", "goal_idle_review", json!(null)),
        (
            "question-wrapper-without-payload",
            "question",
            json!({"kind":"answer","answers":{"Which runner?":{"answer":"vitest","reason":"The repo uses it."}}}),
        ),
    ]
}

fn question_response_cases() -> Vec<(&'static str, Value, Value)> {
    vec![
        (
            "question-answer",
            json!({"questions":[{"question":"Which runner?"},{"question":"Which format?"}]}),
            json!({"kind":"answer","answers":{"Which runner?":{"answer":"vitest","reason":"The repo uses it."},"Which format?":{"answer":"JSONL","reason":"The oracle consumes JSONL."}}}),
        ),
        (
            "question-answer-malformed-payload-entry",
            json!({"questions":[{"question":"Which runner?"},"malformed"]}),
            json!({"kind":"answer","answers":{"Which runner?":{"answer":"vitest","reason":"The repo uses it."}}}),
        ),
        (
            "question-answer-missing",
            json!({"questions":[{"question":"Which runner?"},{"question":"Which format?"}]}),
            json!({"kind":"answer","answers":{"Which runner?":{"answer":"vitest","reason":"The repo uses it."}}}),
        ),
        (
            "question-answer-extra",
            json!({"questions":[{"question":"Which runner?"}]}),
            json!({"kind":"answer","answers":{"Which runner?":{"answer":"vitest","reason":"The repo uses it."},"Unexpected?":{"answer":"no","reason":"extra"}}}),
        ),
        (
            "question-answer-blank",
            json!({"questions":[{"question":"Which runner?"}]}),
            json!({"kind":"answer","answers":{"Which runner?":{"answer":" ","reason":"The repo uses it."}}}),
        ),
        (
            "question-reason-blank",
            json!({"questions":[{"question":"Which runner?"}]}),
            json!({"kind":"answer","answers":{"Which runner?":{"answer":"vitest","reason":"  "}}}),
        ),
        (
            "question-escalate",
            json!({"questions":[{"question":"Which runner?"}]}),
            json!({"kind":"escalate","reason":"The user must choose."}),
        ),
        (
            "question-escalate-blank",
            json!({"questions":[{"question":"Which runner?"}]}),
            json!({"kind":"escalate","reason":"  "}),
        ),
        (
            "question-error",
            json!({"questions":[{"question":"Which runner?"}]}),
            json!({"kind":"error","reason":"Supervisor could not decide."}),
        ),
    ]
}

#[test]
fn question_response_preserves_lone_surrogate_keys_both_ways() {
    let mut question_units = JsString::from("Which runner?").units().to_vec();
    question_units.push(0xd800);
    let question = JsString::from_utf16(question_units);

    let mut question_item = JsObject::new();
    question_item.insert("question".into(), Value::String(question.clone()));
    let mut payload_object = JsObject::new();
    payload_object.insert("questions".into(), Value::Array(vec![Value::Object(question_item)]));
    let payload = Value::Object(payload_object);

    let mut answer_entry = JsObject::new();
    answer_entry.insert("answer".into(), Value::String("vitest".into()));
    answer_entry.insert("reason".into(), Value::String("The repo uses it.".into()));
    let mut answers = JsObject::new();
    answers.insert(question, Value::Object(answer_entry));
    let mut raw_response_object = JsObject::new();
    raw_response_object.insert("kind".into(), Value::String("answer".into()));
    raw_response_object.insert("answers".into(), Value::Object(answers));
    let raw_response = Value::Object(raw_response_object);

    let mut source = oracle::TsOracle::spawn("coding-agent-supervisor-service-oracle.ts", SOURCE_MODULE);
    let source_output = source.request(&json!({
        "id": 1,
        "operation": "supervisor",
        "cases": [{
            "kind":"parse",
            "name":"lone-surrogate",
            "requestKind":"question",
            "payload":payload.clone(),
            "response":raw_response.clone()
        }]
    }));
    assert_eq!(source_output["ok"], Value::Bool(true));
    let rust_response = parse_supervisor_response_with_payload(
        SupervisorRequestKind::Question,
        &raw_response,
        payload.as_object().unwrap(),
    )
    .expect("valid lossless question answer");
    let rust_wire = stringify_supervisor_response(&rust_response);
    assert_eq!(
        source_output["output"]["results"][0]["value"],
        Value::String(rust_wire.clone().into()),
        "Rust serialization matches frozen parsing"
    );

    let source_roundtrip = source.request(&json!({
        "id": 2,
        "operation": "supervisor",
        "cases": [{
            "kind":"parse",
            "name":"rust-lone-surrogate-roundtrip",
            "requestKind":"question",
            "payload":payload.clone(),
            "response":json::parse_lossless(&rust_wire).unwrap()
        }]
    }));
    assert_eq!(
        source_roundtrip["output"]["results"][0]["value"],
        Value::String(rust_wire.into()),
        "frozen parser accepts the Rust response"
    );
}

#[test]
fn instruction_review_exports_match_frozen_with_native_text() {
    use pi_coding_agent::supervisor::service::{
        SUPERVISOR_INSTRUCTION_REJECTION_REASONS, build_supervisor_instruction_review_context,
        parse_supervisor_instruction_review_decision, supervisor_instruction_rejection_feedback,
    };
    let inputs = [
        json!("ACCEPT"),
        json!("REJECT_TASK_ASSIGNMENT"),
        json!("REJECT_IMPLEMENTATION_PRESCRIPTION"),
        json!("REJECT_SEQUENCING_INSTRUCTION"),
        json!("REJECT_AGENT_OR_TOOL_DIRECTION"),
        json!("REJECT_PLAN_OVERRIDE"),
        json!("ACCEPT\n"),
        json!("accept"),
        json!(""),
        json!(null),
        json!(1),
        json!({"kind":"ACCEPT"}),
    ];
    let mut cases = Vec::new();
    let mut actual = Vec::new();
    for (index, input) in inputs.iter().enumerate() {
        let name = format!("decision-{index}");
        cases.push(json!({"kind":"instruction","name":name,"response":input}));
        actual.push(json!({"name":name,"value":parse_supervisor_instruction_review_decision(input)}));
    }
    for (index, reason) in SUPERVISOR_INSTRUCTION_REJECTION_REASONS.iter().enumerate() {
        let name = format!("feedback-{index}");
        cases.push(json!({"kind":"feedback","name":name,"reason":reason}));
        actual.push(json!({"name":name,"value":supervisor_instruction_rejection_feedback(*reason)}));
    }
    let instructions = JsString::from("Observe\n") + JsString::from_utf16(vec![0xd800]);
    cases.push(json!({"kind":"instructionContext","name":"context","instructions":instructions,"timestamp":1234.5}));
    actual.push(json!({"name":"context","value":build_supervisor_instruction_review_context(&instructions,1234.5)}));
    let mut ts = oracle::TsOracle::spawn("coding-agent-supervisor-service-oracle.ts", SOURCE_MODULE);
    let expected = ts.request(&json!({"id":2,"operation":"supervisor","cases":cases}));
    assert_eq!(expected["ok"], json!(true));
    assert_eq!(json!(actual), expected["output"]["results"]);
}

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
