use pi_ai::request::StreamOptions;
use pi_ai::types::{Context, Model};
use pi_js_compat::js_json::parse_lossless;

fn model() -> Model {
    serde_json::from_value(serde_json::json!({
        "id":"claude-test","name":"fixture","api":"anthropic-messages","provider":"anthropic",
        "baseUrl":"https://provider.invalid","reasoning":false,"input":["text"],
        "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":10000,"maxTokens":1000
    }))
    .unwrap()
}

const METADATA: &str = r#"{"user_id":"before\ud800after","\udfff":{"nested":[null,3,"\udc00"]}}"#;

#[test]
fn simple_options_keep_all_nested_metadata_code_units() {
    let options = StreamOptions {
        metadata: Some(serde_json::from_str(METADATA).expect("native metadata")),
        ..Default::default()
    };
    let expected = parse_lossless(METADATA).unwrap();
    let simple = pi_ai::request::SimpleStreamOptions {
        stream: options,
        ..Default::default()
    };
    let base = pi_ai::api::simple_options::build_base_options(
        &model(),
        &Context {
            system_prompt: None,
            messages: vec![],
            tools: None,
        },
        Some(&simple),
        Some(&"key".into()),
    );
    assert_eq!(pi_js_compat::js_json::JsValue::Object(base.metadata.unwrap()), expected);
}
