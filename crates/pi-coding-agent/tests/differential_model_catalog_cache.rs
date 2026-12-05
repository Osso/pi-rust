use serde_json::{Value, json};

fn cached_model() -> Value {
    json!({"id":"q15-cache-probe", "name":"Probe", "provider":"openrouter", "api":"openai-completions", "baseUrl":"https://openrouter.ai/api/v1", "reasoning":false,"input":["text"],"cost":{"input":1,"output":2,"cacheRead":3,"cacheWrite":4},"contextWindow":4096.5,"maxTokens":512.25,"custom":{"preserved":true}})
}

#[tokio::test]
async fn typed_cached_model_keeps_native_human_name_and_rejects_opaque_unpaired_id() {
    let mut model = cached_model();
    model["name"] = json!("raw-name-marker");
    let wire = serde_json::to_string(&model)
        .unwrap()
        .replace("raw-name-marker", "\\ud800");
    let native: pi_ai::types::Model = serde_json::from_str(&wire).expect("model name is native human text");
    let serialized = pi_js_compat::js_json::parse_lossless(serde_json::to_string(&native).unwrap()).unwrap();
    assert_eq!(serialized.get("name").unwrap().as_string().unwrap().units(), &[0xd800]);
    let opaque = serde_json::to_string(&cached_model())
        .unwrap()
        .replace("q15-cache-probe", "\\ud800");
    let error = serde_json::from_str::<pi_ai::types::Model>(&opaque).unwrap_err();
    assert!(error.to_string().contains("surrogate"), "{error}");
}

#[test]
fn typed_cached_optional_null_rejects_known_fields_and_preserves_unknown_fields() {
    for field in ["headers", "compat", "thinkingLevelMap", "autoCompactionThreshold"] {
        let mut model = cached_model();
        model[field] = Value::Null;
        assert!(
            serde_json::from_value::<pi_ai::types::Model>(model).is_err(),
            "null {field} must fail explicitly"
        );
    }
    // The frozen Model no longer has samplingParams; unknown root properties remain lossless.
    let mut model = cached_model();
    model["samplingParams"] = Value::Null;
    let native: pi_ai::types::Model = serde_json::from_value(model).expect("unknown null remains representable");
    let serialized = serde_json::to_value(native).unwrap();
    assert_eq!(serialized.get("samplingParams"), Some(&Value::Null));
}
