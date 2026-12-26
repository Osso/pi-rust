//! The surviving embedded-artifact contract; old manifests/modes/rollback are retired.
use pi_ai::model_catalog_generator::{Generator, HttpResponse, apply_model_metadata};
use pi_ai::providers::models_data;
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless, stringify_lossless, to_value};
use std::path::PathBuf;

#[test]
fn native_include_move_preserves_every_embedded_catalog_value() {
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory");
    let data = PathBuf::from(manifest).join("data/providers");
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

const MODELS_DEV_URL: &str = "https://models.dev/api.json";
const NVIDIA_URL: &str = "https://integrate.api.nvidia.com/v1/models";
const ROUTER_URL: &str = "https://openrouter.ai/api/v1/models";
const VERCEL_URL: &str = "https://ai-gateway.vercel.sh/v1/models";
const EMPTY_HTTP_CATALOG: &str = r#"{"data":[]}"#;
const RESPONSES: &str = "openai-responses";
const COMPLETIONS: &str = "openai-completions";
const MESSAGES: &str = "anthropic-messages";
const GOOGLE: &str = "google-generative-ai";

fn with_catalog_fixture<T>(
    responses: &[(&str, &str)],
    status: u16,
    observe: impl FnOnce(&mut Generator<'_>) -> T,
) -> T {
    let mut pending = responses.iter();
    let mut fetch = |url: &str| {
        let (expected, body) = pending.next().expect("unexpected extra catalog request");
        assert_eq!(url, *expected);
        Ok(HttpResponse {
            status,
            body: (*body).into(),
        })
    };
    let result = observe(&mut Generator::new(&mut fetch));
    assert!(pending.next().is_none(), "expected another catalog request");
    result
}

fn models_dev_fixture(body: &str) -> JsValue {
    with_catalog_fixture(&[(MODELS_DEV_URL, body)], 200, |generator| {
        generator.load_models_dev_data().unwrap()
    })
}

fn generated_catalog(models_dev: &str, openrouter: &str) -> JsValue {
    let responses = [
        (MODELS_DEV_URL, models_dev),
        (ROUTER_URL, openrouter),
        (VERCEL_URL, EMPTY_HTTP_CATALOG),
    ];
    with_catalog_fixture(&responses, 200, |generator| generator.generate_catalog().unwrap())
}

fn expected_entry(provider: &str, api: &str, url: &str, id: &str) -> JsValue {
    js_json!({
        "id": id, "name": id, "api": api, "provider": provider, "baseUrl": url,
        "reasoning": false, "input": ["text"],
        "cost": {"input":0,"output":0,"cacheRead":0,"cacheWrite":0},
        "contextWindow": 4096, "maxTokens": 4096
    })
}

fn with_fields(mut entry: JsValue, fields: JsValue) -> JsValue {
    entry
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    entry
}

fn assert_entries(actual: JsValue, expected: Vec<JsValue>) {
    let actual = actual.as_array().unwrap();
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (record, expected) in actual.iter().zip(expected) {
        assert_eq!(record, &expected, "{:?}/{:?}", expected["provider"], expected["id"]);
    }
}

const PRIMARY_MODELS_DEV: &str = r#"{
        "xai":{"models":[false,{"tool_call":true}]},
        "deepseek":{"models":{"retired-source":{"tool_call":true}}},
        "anthropic":{"models":{
            "模型😀":{"tool_call":true,"name":"Épreuve","reasoning":true,"modalities":{"input":["image","audio"]},
                      "cost":{"input":1.25,"output":4,"cache_read":0.2,"cache_write":0.3},"limit":{"context":16000,"output":2048}},
            "10":{"tool_call":true},"2":{"tool_call":true,"reasoning":"true","limit":{"context":0,"output":false}},
            "no-tools":{"tool_call":"true"}
        }},
        "google":{"models":{
            "gemini-flash-latest":{"tool_call":true,"name":"Alias","limit":{"context":1}},
            "gemini-flash-lite-latest":{"tool_call":true,"name":"Unresolved alias","limit":{"output":73}},
            "gemini-3.5-flash":{"tool_call":false,"name":"Backing model","reasoning":true,"modalities":{"input":"text+image"},"limit":{"context":7000,"output":21}},
            "Gemini-3.7-Flash":{"tool_call":true}
        }},
        "google-vertex":{"models":{
            "claude":{"tool_call":true},"gemini-3.1-flash-lite-preview":{"tool_call":true},
            "gemini-flash-lite-latest":{"tool_call":true,"name":"Vertex alias"},
            "gemini-3.1-flash-lite":{"tool_call":false,"cost":{"cache_read":7,"cache_write":8}},
            "gemini-2.5-flash":{"tool_call":true,"cost":{"input":1,"cache_read":7,"cache_write":8}},
            "gemini-3.7-flash":{"tool_call":true}
        }},
        "openai":{"models":{"o":{"tool_call":true}}},
        "groq":{"models":{"g":{"tool_call":true}}},
        "cerebras":{"models":{"c":{"tool_call":true}}},
        "cloudflare-workers-ai":{"models":{"@cf/模型":{"tool_call":true}}},
        "cloudflare-ai-gateway":{"models":{
            "unsupported/foo":{"tool_call":true}, "no-slash":{"tool_call":true},
            "openai/模型/一":{"tool_call":true}, "anthropic/claude":{"tool_call":true},
            "workers-ai/@cf/模型":{"tool_call":true}
        }}
    }"#;

fn expected_kimi(name: &str, reasoning: bool) -> JsValue {
    with_fields(
        expected_entry(
            "kimi-coding",
            MESSAGES,
            "https://api.kimi.com/coding",
            "kimi-for-coding",
        ),
        js_json!({"name":name,"reasoning":reasoning,"headers":{"User-Agent":"KimiCLI/1.5"}}),
    )
}

fn expected_together(id: &str, format: &str, effort: bool, map: JsValue) -> JsValue {
    let mut compat = js_json!({"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":effort,
        "maxTokensField":"max_tokens","supportsStrictMode":false,"supportsLongCacheRetention":false});
    if !format.is_empty() {
        compat = with_fields(compat, js_json!({"thinkingFormat":format}));
    }
    let entry = expected_entry("together", COMPLETIONS, "https://api.together.ai/v1", id);
    if map == JsValue::Null {
        with_fields(entry, js_json!({"compat":compat}))
    } else {
        with_fields(
            entry,
            js_json!({"compat":compat,"reasoning":true,"thinkingLevelMap":map}),
        )
    }
}

#[test]
fn catalog_matrix_http_transforms() {
    let router = r#"{"data":[
        {"id":"skip","supported_parameters":["reasoning"]},
        {"id":"org/模型","name":"Élan","supported_parameters":["tools","reasoning"],"architecture":{"modality":"text+image->text"},
         "pricing":{"prompt":"0.0000012345678 USD","completion":"2e-6","input_cache_read":"0.0000003","input_cache_write":"0.000004"},
         "context_length":8192,"top_provider":{"max_completion_tokens":2048}},
        {"id":"plain","name":"","supported_parameters":"tools","context_length":0}
    ]}"#;
    let vercel = r#"{"data":[
        {"id":"skip","tags":"tool-use vision"},
        {"id":"忽略","tags":["vision"]},
        {"id":"模型😀","name":"","tags":["tool-use","vision","reasoning"],"context_window":12000,"max_tokens":900,
         "pricing":{"input":0.000003,"output":"0.0000071234567 USD","input_cache_read":"NaN","input_cache_write":"Infinity"}},
        {"id":"plain","name":"Named","tags":["tool-use"],"max_tokens":0}
    ]}"#;
    let router_entry = |id| expected_entry("openrouter", COMPLETIONS, "https://openrouter.ai/api/v1", id);
    let vercel_entry = |id| expected_entry("vercel-ai-gateway", MESSAGES, "https://ai-gateway.vercel.sh", id);
    with_catalog_fixture(&[(ROUTER_URL, router), (VERCEL_URL, vercel)], 503, |g| {
        assert_entries(
            g.fetch_open_router_models().unwrap(),
            vec![
                with_fields(
                    router_entry("org/模型"),
                    js_json!({"name":"Élan","reasoning":true,"input":["text","image"],
                "cost":{"input":1.234568,"output":2,"cacheRead":0.3,"cacheWrite":4},"contextWindow":8192,"maxTokens":2048}),
                ),
                with_fields(router_entry("plain"), js_json!({"name":""})),
            ],
        );
        assert_entries(
            g.fetch_ai_gateway_models().unwrap(),
            vec![
                with_fields(
                    vercel_entry("模型😀"),
                    js_json!({"reasoning":true,"input":["text","image"],
                "cost":{"input":3,"output":7.123457,"cacheRead":0,"cacheWrite":0},"contextWindow":12000,"maxTokens":900}),
                ),
                with_fields(vercel_entry("plain"), js_json!({"name":"Named"})),
            ],
        );
    });
}

#[test]
fn catalog_matrix_fetch_failures_continue() {
    let models_dev = r#"{"nvidia":{"models":{}},"anthropic":{"models":{"unaffected":{"tool_call":true}}}}"#;
    with_catalog_fixture(
        &[
            (MODELS_DEV_URL, models_dev),
            (NVIDIA_URL, r#"{"data":[{"id":12}]}"#),
            (ROUTER_URL, r#"{"data":[{"supported_parameters":true}]}"#),
            (VERCEL_URL, "null"),
        ],
        200,
        |g| {
            let catalog = g.generate_catalog().unwrap();
            assert_eq!(
                catalog["anthropic"]["unaffected"],
                expected_entry("anthropic", MESSAGES, "https://api.anthropic.com", "unaffected")
            );
            let errors: Vec<_> = g
                .logs
                .iter()
                .filter(|line| line[0] == js_json!("error"))
                .map(|line| [line[1].clone(), line[2]["name"].clone(), line[2]["message"].clone()])
                .collect();
            assert_eq!(
                errors,
                [
                    [
                        js_json!("Failed to fetch NVIDIA NIM models:"),
                        js_json!("TypeError"),
                        js_json!("modelId.toLowerCase is not a function")
                    ],
                    [
                        js_json!("Failed to fetch OpenRouter models:"),
                        js_json!("TypeError"),
                        js_json!("model.supported_parameters?.includes is not a function")
                    ],
                    [
                        js_json!("Failed to fetch Vercel AI Gateway models:"),
                        js_json!("TypeError"),
                        js_json!("Cannot read properties of null (reading 'data')")
                    ],
                ]
            );
        },
    );
    with_catalog_fixture(
        &[(
            MODELS_DEV_URL,
            r#"{"anthropic":{"models":{"m":{"tool_call":true,"modalities":{"input":0}}}}}"#,
        )],
        200,
        |g| {
            assert_eq!(g.load_models_dev_data().unwrap(), js_json!([]));
            assert_eq!(g.logs[1][1], js_json!("Failed to load models.dev data:"));
            assert_eq!(
                g.logs[1][2]["message"],
                js_json!("m.modalities?.input?.includes is not a function")
            );
        },
    );
}

fn apply_thinking_cases(cases: &[(&str, &str, &str, bool, &str)]) {
    for &(provider, api, id, reasoning, expected) in cases {
        let mut model = js_json!({"provider":provider,"api":api,"id":id,"baseUrl":"https://example.invalid",
            "reasoning":reasoning,"thinkingLevelMap":{"既存😀":"維持","xhigh":"original"}});
        apply_model_metadata(&mut model).unwrap();
        let expected = with_fields(
            js_json!({"既存😀":"維持","xhigh":"original"}),
            parse_lossless(expected).unwrap(),
        );
        assert_eq!(model["thinkingLevelMap"], expected, "{provider}/{id} ({api})");
    }
}

const OVERRIDE_MODELS_DEV: &str = r#"{
        "anthropic":{"models":{
            "claude-haiku-5-5":{"tool_call":true},"claude-sonnet-5-5":{"tool_call":true},"claude-opus-5-5":{"tool_call":true},
            "claude-opus-4-6":{"tool_call":true},"claude-sonnet-4.6":{"tool_call":true},"claude-sonnet-4-5":{"tool_call":true}
        }},
        "opencode":{"models":{
            "claude-sonnet-4-6":{"tool_call":true,"provider":{"npm":"@ai-sdk/anthropic"}},
            "claude-sonnet-4-5":{"tool_call":true,"provider":{"npm":"@ai-sdk/anthropic"}},
            "gpt-5.4":{"tool_call":true,"provider":{"npm":"@ai-sdk/openai"}},
            "gpt-5.3-codex-spark":{"tool_call":true}
        }},
        "opencode-go":{"models":{
            "claude-opus-4.6":{"tool_call":true,"provider":{"npm":"@ai-sdk/anthropic"}},
            "claude-sonnet-4":{"tool_call":true,"provider":{"npm":"@ai-sdk/anthropic"}},
            "gpt-5.4":{"tool_call":true,"provider":{"npm":"@ai-sdk/openai"}},
            "gpt-5.3-codex-spark":{"tool_call":true}
        }},
        "openai":{"models":{
            "gpt-5.4":{"tool_call":true},"gpt-5.5":{"tool_call":true},"gpt-5-pro":{"tool_call":true,"limit":{"context":7000,"output":5}}
        }}
    }"#;

fn assert_claude_thinking_overrides(catalog: &JsValue) {
    let thinking = js_json!({"minimal":null,"low":"low","medium":"medium","high":"high","xhigh":"xhigh","max":"max"});
    for (id, map) in [
        ("claude-haiku-5-5", thinking.clone()),
        (
            "claude-sonnet-5-5",
            with_fields(thinking.clone(), js_json!({"off":null})),
        ),
        ("claude-opus-5-5", with_fields(thinking, js_json!({"off":null}))),
    ] {
        let expected = with_fields(
            expected_entry("anthropic", MESSAGES, "https://api.anthropic.com", id),
            js_json!({"thinkingLevelMap":map,"compat":{"forceAdaptiveThinking":true,"supportsTemperature":false,"supportsPerMessageEffort":true}}),
        );
        assert_eq!(catalog["anthropic"][id], expected, "{id}");
    }
}

fn assert_catalog_deepseek_host_overrides(catalog: &JsValue) {
    let rows = [
        (
            "opencode",
            "https://opencode.ai/zen/v1",
            r#"{"supportsStore":false,"supportsDeveloperRole":false,
            "maxTokensField":"max_tokens","supportsLongCacheRetention":false,"requiresReasoningContentOnAssistantMessages":true}"#,
        ),
        (
            "opencode-go",
            "https://opencode.ai/zen/go/v1",
            r#"{"supportsStore":false,"supportsDeveloperRole":false,
            "maxTokensField":"max_tokens","requiresReasoningContentOnAssistantMessages":true,"thinkingFormat":"deepseek"}"#,
        ),
    ];
    let id = "deepseek-v4-pro";
    for (provider, url, compat) in rows {
        let expected = with_fields(
            expected_entry(provider, COMPLETIONS, url, id),
            js_json!({
                "compat":parse_lossless(compat).unwrap(),
                "thinkingLevelMap":{"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"max"}
            }),
        );
        assert_eq!(catalog[provider][id], expected, "{provider}/{id}");
    }
}

fn expected_cost([input, output, cache_read, cache_write]: [f64; 4]) -> JsValue {
    js_json!({"input":input,"output":output,"cacheRead":cache_read,"cacheWrite":cache_write})
}

fn assert_ant_ling_supplements(catalog: &JsValue) {
    for (id, name, cost, reasoning) in [
        ("Ling-2.6-flash", "Ling 2.6 Flash", [0.01, 0.02, 0.0, 0.0], false),
        ("Ling-2.6-1T", "Ling 2.6 1T", [0.06, 0.25, 0.0, 0.0], false),
        ("Ring-2.6-1T", "Ring 2.6 1T", [0.06, 0.25, 0.0, 0.0], true),
    ] {
        let mut expected = with_fields(
            expected_entry("ant-ling", COMPLETIONS, "https://api.ant-ling.com/v1", id),
            js_json!({"name":name,"cost":expected_cost(cost),"reasoning":reasoning,"contextWindow":262144,"maxTokens":65536,
                "compat":{"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":false,
                    "maxTokensField":"max_tokens","thinkingFormat":"ant-ling","supportsLongCacheRetention":false}}),
        );
        if reasoning {
            expected = with_fields(
                expected,
                js_json!({"thinkingLevelMap":{"off":null,"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"xhigh"}}),
            );
        }
        assert_eq!(catalog["ant-ling"][id], expected, "{id}");
    }
}

#[path = "model_catalog_generator_artifacts/metadata.rs"]
mod metadata;
#[path = "model_catalog_generator_artifacts/models_dev_sources.rs"]
mod models_dev_sources;
#[path = "model_catalog_generator_artifacts/overrides_and_supplements.rs"]
mod overrides_and_supplements;
