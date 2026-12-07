//! The surviving embedded-artifact contract; old manifests/modes/rollback are retired.
use pi_ai::model_catalog_generator::{Generator, HttpResponse, apply_model_metadata};
use pi_ai::providers::models_data;
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsValue, parse_lossless, to_value};
use std::path::PathBuf;

#[test]
fn native_include_move_preserves_every_embedded_catalog_value() {
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/providers");
    let mut expected_ids = Vec::new();
    for entry in std::fs::read_dir(data).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if !name.ends_with(".json") || name == ".manifest.json" {
            continue;
        }
        let provider = name.strip_suffix(".json").unwrap();
        expected_ids.push(provider.to_owned());
        let json = std::fs::read_to_string(&path).unwrap();
        let expected = parse_lossless(&json).unwrap();
        let models = models_data::provider_models(provider).unwrap();
        assert_eq!(models.len(), expected.as_object().unwrap().len());
        for model in models {
            assert_eq!(
                to_value(&model).unwrap(),
                expected[model.id.as_str()],
                "{provider}/{}",
                model.id
            );
            assert_eq!(models_data::builtin_model(provider, &model.id), Some(model));
        }
    }
    expected_ids.sort();
    assert_eq!(models_data::builtin_provider_ids(), expected_ids);
    assert_eq!(models_data::provider_models("absent-provider"), None);
    assert_eq!(models_data::builtin_model("anthropic", "absent-model"), None);
}

#[test]
fn gap_openrouter_gemini_reasoning_metadata() {
    let cases = [
        ("google/gemini-2.5-pro-preview", "openrouter", true, true),
        ("google/gemini-3-pro", "openrouter", true, true),
        ("GOOGLE/GEMINI-3.12-PRO", "openrouter", true, true),
        ("google/gemini-3.5-flash", "openrouter", true, true),
        ("google/gemini-3.6-flash", "openrouter", true, true),
        ("google/gemini-3.7-flash", "openrouter", true, true),
        ("google/gemini-3.8-flash", "openrouter", true, true),
        ("google/gemini-3.9-flash-lite", "openrouter", true, true),
        ("google/gemini-4-flash", "openrouter", true, true),
        ("google/gemini-2x5-pro", "openrouter", true, false),
        ("google/gemini-2.5-flash", "openrouter", true, false),
        ("google/gemini-3.4-flash", "openrouter", true, false),
        ("google/gemini-3.10-flash", "openrouter", true, false),
        ("other/gemini-3.5-flash", "openrouter", true, false),
        ("google/gemini-3.5-flash", "openrouter", false, false),
        ("google/gemini-3.5-flash", "opencode", true, false),
    ];
    for (id, provider, reasoning, mandatory) in cases {
        let mut model = js_json!({
            "id": id, "provider": provider, "api": "openai-completions",
            "baseUrl": "https://example.invalid", "reasoning": reasoning,
            "thinkingLevelMap": {"off":"none", "low":"LOW", "high":"HIGH", "medium":null}
        });
        apply_model_metadata(&mut model).unwrap();
        let off = if mandatory { JsValue::Null } else { js_json!("none") };
        assert_eq!(
            model["thinkingLevelMap"],
            js_json!({"off":off,"low":"LOW","high":"HIGH","medium":null}),
            "{id}, {provider}, reasoning={reasoning}"
        );
    }
    let mut model = js_json!({
        "id":"google/gemini-4-pro", "provider":"openrouter", "api":"openai-completions",
        "baseUrl":"https://openrouter.ai/api/v1", "reasoning":true
    });
    apply_model_metadata(&mut model).unwrap();
    assert_eq!(model["thinkingLevelMap"], js_json!({"off":null}));
}

#[test]
fn gap_codex_terra_supplement() {
    let mut fetch = |url: &str| {
        Ok(HttpResponse {
            status: 200,
            body: match url {
                "https://models.dev/api.json" => "{}",
                "https://openrouter.ai/api/v1/models" | "https://ai-gateway.vercel.sh/v1/models" => r#"{"data":[]}"#,
                _ => panic!("unexpected fetch {url}"),
            }
            .into(),
        })
    };
    let catalog = Generator::new(&mut fetch).generate_catalog().unwrap();
    let terra = &catalog["openai-codex"]["gpt-6.1-terra"];
    assert_eq!(terra["id"], js_json!("gpt-6.1-terra"));
    assert_eq!(terra["api"], js_json!("openai-codex-responses"));
    assert_eq!(terra["provider"], js_json!("openai-codex"));
    assert_eq!(terra["baseUrl"], js_json!("https://chatgpt.com/backend-api"));
    assert_eq!(terra["reasoning"], js_json!(true));
    assert_eq!(terra["input"], js_json!(["text", "image"]));
    assert_eq!(
        terra["cost"],
        js_json!({"input":1,"output":5,"cacheRead":0.05,"cacheWrite":1.25})
    );
    assert_eq!(terra["contextWindow"], js_json!(922000));
    assert_eq!(terra["maxTokens"], js_json!(128000));
    assert_eq!(
        terra["thinkingLevelMap"],
        js_json!({"max":"max","xhigh":"xhigh","minimal":"low"}),
        "the supplement max mapping plus the Codex xhigh and minimal metadata"
    );
}
