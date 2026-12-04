use serde_json::{Value, json};

use super::{Scenario, TsOracle, gemini_model, run_scenario, sse_events_response, text_events, vertex_model};

const SENTINEL: &str = "skip_thought_signature_validator";

const SIGNATURE_CASES: &[(Option<&str>, bool)] = &[
    (Some("-_8A"), true),
    (Some("Az09+/ab"), true),
    (
        Some("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/_-AA"),
        true,
    ),
    (Some("+/_-"), true),
    (Some("-_8="), true),
    (Some("_w=="), true),
    (Some("+/=="), true), // Lexically valid, regardless of unused bits.
    (Some("AAAA-_8A"), true),
    (Some("skip_thought_signature_validatoR"), true),
    (None, false),
    (Some(""), false),
    (Some("-"), false),
    (Some("-_"), false),
    (Some("-_8"), false),
    (Some("_-="), false),
    (Some("A==="), false),
    (Some("===="), false),
    (Some("A=BC"), false),
    (Some("AA==AAAA"), false),
    (Some("A.8A"), false),
    (Some(" A_A"), false),
    (Some("ABC\n"), false),
    (Some("éABC"), false),
    (Some(SENTINEL), false),
];

fn replay_context(model: &Value, signature: Option<&str>) -> Value {
    let mut blocks = json!([
        {"type": "text", "text": "visible"},
        {"type": "text", "text": ""},
        {"type": "thinking", "thinking": "analysis"},
        {"type": "thinking", "thinking": " \t"},
        {"type": "toolCall", "id": "call_1", "name": "lookup", "arguments": {"key": "value"}}
    ]);
    if let Some(signature) = signature {
        let fields = [
            "textSignature",
            "textSignature",
            "thinkingSignature",
            "thinkingSignature",
            "thoughtSignature",
        ];
        for (block, field) in blocks.as_array_mut().unwrap().iter_mut().zip(fields) {
            block[field] = json!(signature);
        }
    }
    json!({"messages": [
        {"role": "user", "content": "look up the value", "timestamp": 1},
        {"role": "assistant", "api": model["api"], "provider": model["provider"], "model": model["id"],
         "content": blocks, "stopReason": "toolUse", "timestamp": 2,
         "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
                   "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}}},
        {"role": "toolResult", "toolName": "lookup", "toolCallId": "call_1", "timestamp": 3,
         "content": [{"type": "text", "text": "found"}], "isError": false}
    ]})
}

async fn replay_parts(oracle: &mut TsOracle, scenario: Scenario) -> Vec<Value> {
    // run_scenario compares the full request body string with the frozen SDK.
    let capture = run_scenario(
        oracle,
        scenario.responses(vec![sse_events_response(&text_events("ok"))]),
    )
    .await;
    let requests = capture["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1, "one synthetic GenerateContent request");
    assert_eq!(capture["result"]["stopReason"], "stop");
    let body: Value = serde_json::from_str(requests[0]["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["contents"][1]["role"], "model");
    body["contents"][1]["parts"].as_array().unwrap().clone()
}

fn assert_call_signature(call: &Value, expected: Option<&str>) {
    assert_eq!(call["functionCall"]["name"], "lookup");
    assert_eq!(call.get("thoughtSignature"), expected.map(Value::from).as_ref());
}

fn assert_same_model_parts(parts: &[Value], replayed: Option<&str>, fallback: Option<&str>) {
    let (call, text_and_thinking) = parts.split_last().unwrap();
    let expected = if let Some(signature) = replayed {
        json!([
            {"text": "visible", "thoughtSignature": signature},
            {"text": "", "thoughtSignature": signature},
            {"thought": true, "text": "analysis", "thoughtSignature": signature},
            {"thought": true, "text": " \t", "thoughtSignature": signature}
        ])
    } else {
        json!([{"text": "visible"}, {"thought": true, "text": "analysis"}])
    };
    assert_eq!(text_and_thinking, expected.as_array().unwrap());
    assert_call_signature(call, replayed.or(fallback));
}

async fn compare_signature_replay(api: &'static str, model: Value, fallback: Option<&str>) {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    for (index, &(signature, accepted)) in SIGNATURE_CASES.iter().enumerate() {
        let scenario = Scenario::new(index as u32, api, model.clone()).context(replay_context(&model, signature));
        let parts = replay_parts(&mut oracle, scenario).await;
        assert_same_model_parts(&parts, signature.filter(|_| accepted), fallback);
    }
    // Either a different provider or a different model makes real signatures unusable.
    for (index, (field, value)) in [("provider", "other-provider"), ("model", "other-model")]
        .into_iter()
        .enumerate()
    {
        let mut context = replay_context(&model, Some("-_8A"));
        context["messages"][1][field] = json!(value);
        let scenario = Scenario::new((SIGNATURE_CASES.len() + index) as u32, api, model.clone()).context(context);
        let parts = replay_parts(&mut oracle, scenario).await;
        let (call, text) = parts.split_last().unwrap();
        assert_eq!(text, [json!({"text": "visible"})]);
        assert_call_signature(call, fallback);
    }
}

#[tokio::test]
async fn google_studio_signature_replay_matches_frozen() {
    let mut model = gemini_model("gemini-3-flash-preview");
    model["reasoning"] = json!(false);
    compare_signature_replay("google-generative-ai", model, Some(SENTINEL)).await;
}

#[tokio::test]
async fn google_vertex_signature_replay_matches_frozen() {
    compare_signature_replay("google-vertex", vertex_model("gemini-3-flash-preview"), None).await;
}

#[tokio::test]
async fn google_studio_non_thinking_signature_replay_matches_frozen() {
    let mut model = gemini_model("gemini-2.0-flash");
    model["reasoning"] = json!(false);
    compare_signature_replay("google-generative-ai", model, None).await;
}

#[tokio::test]
async fn google_reasoning_signature_fallback_matches_frozen() {
    let mut oracle = TsOracle::spawn("google-api-oracle.ts", "packages/ai/src/api");
    let model_id = "gemini-2.0-flash";
    let cases = [
        ("google-generative-ai", gemini_model(model_id), Some(SENTINEL)),
        ("google-vertex", vertex_model(model_id), None),
    ];
    for (index, (api, mut model, fallback)) in cases.into_iter().enumerate() {
        model["reasoning"] = json!(true);
        let context = replay_context(&model, None);
        let scenario = Scenario::new(index as u32, api, model).context(context);
        let parts = replay_parts(&mut oracle, scenario).await;
        assert_same_model_parts(&parts, None, fallback);
    }
}
