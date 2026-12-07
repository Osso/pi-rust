//! The surviving embedded-artifact contract; old manifests/modes/rollback are retired.
use pi_ai::model_catalog_generator::{Generator, HttpResponse, apply_model_metadata};
use pi_ai::providers::models_data;
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless, stringify_lossless, to_value};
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

#[test]
fn catalog_matrix_models_dev_primary() {
    let actual = models_dev_fixture(PRIMARY_MODELS_DEV);
    let anthropic = |id| expected_entry("anthropic", MESSAGES, "https://api.anthropic.com", id);
    let google = |id| expected_entry("google", GOOGLE, "https://generativelanguage.googleapis.com/v1beta", id);
    let vertex = |id| {
        expected_entry(
            "google-vertex",
            "google-vertex",
            "https://{location}-aiplatform.googleapis.com",
            id,
        )
    };
    let affinity = js_json!({"compat":{"sendSessionAffinityHeaders":true}});
    let minimal = js_json!({"thinkingLevelMap":{"minimal":null}});
    let gateway = |api, url, id| expected_entry("cloudflare-ai-gateway", api, url, id);
    assert_entries(
        actual,
        vec![
            anthropic("2"),
            anthropic("10"),
            with_fields(
                anthropic("模型😀"),
                js_json!({"name":"Épreuve","reasoning":true,"input":["text","image"],
            "cost":{"input":1.25,"output":4,"cacheRead":0.2,"cacheWrite":0.3},"contextWindow":16000,"maxTokens":2048}),
            ),
            with_fields(
                google("gemini-flash-latest"),
                js_json!({"name":"Alias","reasoning":true,"input":["text","image"],"contextWindow":7000,"maxTokens":21}),
            ),
            with_fields(
                google("gemini-flash-lite-latest"),
                js_json!({"name":"Unresolved alias","maxTokens":73}),
            ),
            with_fields(google("Gemini-3.7-Flash"), minimal.clone()),
            with_fields(
                vertex("gemini-flash-lite-latest"),
                js_json!({"name":"Vertex alias","cost":{"input":0,"output":0,"cacheRead":7,"cacheWrite":0}}),
            ),
            with_fields(
                vertex("gemini-2.5-flash"),
                js_json!({"cost":{"input":1,"output":0,"cacheRead":0.03,"cacheWrite":0}}),
            ),
            with_fields(vertex("gemini-3.7-flash"), minimal),
            expected_entry("openai", RESPONSES, "https://api.openai.com/v1", "o"),
            expected_entry("groq", COMPLETIONS, "https://api.groq.com/openai/v1", "g"),
            expected_entry("cerebras", COMPLETIONS, "https://api.cerebras.ai/v1", "c"),
            with_fields(
                expected_entry(
                    "cloudflare-workers-ai",
                    COMPLETIONS,
                    "https://api.cloudflare.com/client/v4/accounts/{CLOUDFLARE_ACCOUNT_ID}/ai/v1",
                    "@cf/模型",
                ),
                affinity.clone(),
            ),
            gateway(
                RESPONSES,
                "https://gateway.ai.cloudflare.com/v1/{CLOUDFLARE_ACCOUNT_ID}/{CLOUDFLARE_GATEWAY_ID}/openai",
                "模型/一",
            ),
            with_fields(
                gateway(
                    MESSAGES,
                    "https://gateway.ai.cloudflare.com/v1/{CLOUDFLARE_ACCOUNT_ID}/{CLOUDFLARE_GATEWAY_ID}/anthropic",
                    "claude",
                ),
                affinity.clone(),
            ),
            with_fields(
                gateway(
                    COMPLETIONS,
                    "https://gateway.ai.cloudflare.com/v1/{CLOUDFLARE_ACCOUNT_ID}/{CLOUDFLARE_GATEWAY_ID}/compat",
                    "workers-ai/@cf/模型",
                ),
                affinity,
            ),
            expected_entry("xai", COMPLETIONS, "https://api.x.ai/v1", "1"),
        ],
    );
}

#[test]
fn catalog_matrix_models_dev_regional() {
    let actual = models_dev_fixture(
        r#"{
        "xiaomi":{"models":{"mimo-v2-flash":{"tool_call":true},"mimo-v2-pro":{"tool_call":true}}},
        "moonshotai-cn":{"models":{"国际":{"tool_call":true}}},
        "moonshotai":{"models":{"kimi-latest":{"tool_call":true}}},
        "kimi-for-coding":{"models":{"k2p6":{"tool_call":true,"name":"Ignored alias name","reasoning":true},"k2p5":{"tool_call":true}}},
        "minimax-cn":{"models":{"MiniMax-M3":{"tool_call":true}}},
        "minimax":{"models":{"MiniMax-M2.7":{"tool_call":true}}},
        "fireworks-ai":{"models":{"hosted":{"tool_call":true}}},
        "huggingface":{"models":{"模型":{"tool_call":true}}},
        "zai-coding-plan":{"models":{"glm-5.2":{"tool_call":true},"glm-4.5":{"tool_call":true},"glm-4.5-air":{"tool_call":true},"glm-4.5-flash":{"tool_call":true},"glm-4.5v":{"tool_call":true},"glm-other":{"tool_call":true}}}
    }"#,
    );
    let mut expected = Vec::new();
    for (provider, url) in [
        ("zai", "https://api.z.ai/api/coding/paas/v4"),
        ("zai-coding-cn", "https://open.bigmodel.cn/api/coding/paas/v4"),
    ] {
        expected.push(with_fields(expected_entry(provider, COMPLETIONS, url, "glm-5.2"), js_json!({
            "compat":{"supportsDeveloperRole":false,"thinkingFormat":"zai","supportsReasoningEffort":true,"zaiToolStream":true},
            "thinkingLevelMap":{"minimal":null,"low":"high","medium":"high","high":"high","xhigh":"max"}
        })));
        expected.extend(["glm-4.5", "glm-4.5-air", "glm-4.5-flash", "glm-4.5v"].map(|id| {
            with_fields(
                expected_entry(provider, COMPLETIONS, url, id),
                js_json!({"compat":{"supportsDeveloperRole":false,"thinkingFormat":"zai"}}),
            )
        }));
        expected.push(with_fields(
            expected_entry(provider, COMPLETIONS, url, "glm-other"),
            js_json!({"compat":{"supportsDeveloperRole":false,"thinkingFormat":"zai","zaiToolStream":true}}),
        ));
    }
    expected.extend([
        with_fields(expected_entry("huggingface", COMPLETIONS, "https://router.huggingface.co/v1", "模型"),
            js_json!({"compat":{"supportsDeveloperRole":false}})),
        with_fields(expected_entry("fireworks", MESSAGES, "https://api.fireworks.ai/inference", "hosted"),
            js_json!({"compat":{"sendSessionAffinityHeaders":true,"supportsEagerToolInputStreaming":false,"supportsCacheControlOnTools":false,"supportsLongCacheRetention":false}})),
        expected_entry("minimax", MESSAGES, "https://api.minimax.io/anthropic", "MiniMax-M2.7"),
        expected_entry("minimax-cn", MESSAGES, "https://api.minimaxi.com/anthropic", "MiniMax-M3"),
        expected_kimi("Kimi For Coding", true), expected_kimi("Kimi For Coding", false),
    ]);
    for (provider, url, id) in [
        ("moonshotai", "https://api.moonshot.ai/v1", "kimi-latest"),
        ("moonshotai-cn", "https://api.moonshot.cn/v1", "国际"),
    ] {
        expected.push(with_fields(expected_entry(provider, COMPLETIONS, url, id),
            js_json!({"compat":{"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":false,"maxTokensField":"max_tokens","supportsStrictMode":false,"thinkingFormat":"deepseek"}})));
    }
    for (provider, url, id) in [
        ("xiaomi", "https://api.xiaomimimo.com/v1", "mimo-v2-flash"),
        ("xiaomi", "https://api.xiaomimimo.com/v1", "mimo-v2-pro"),
        (
            "xiaomi-token-plan-cn",
            "https://token-plan-cn.xiaomimimo.com/v1",
            "mimo-v2-pro",
        ),
        (
            "xiaomi-token-plan-ams",
            "https://token-plan-ams.xiaomimimo.com/v1",
            "mimo-v2-pro",
        ),
        (
            "xiaomi-token-plan-sgp",
            "https://token-plan-sgp.xiaomimimo.com/v1",
            "mimo-v2-pro",
        ),
    ] {
        expected.push(with_fields(
            expected_entry(provider, COMPLETIONS, url, id),
            js_json!({"compat":{"requiresReasoningContentOnAssistantMessages":true,"thinkingFormat":"deepseek"}}),
        ));
    }
    assert_entries(actual, expected);
}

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

#[test]
fn catalog_matrix_models_dev_nvidia() {
    let body = r#"{"nvidia":{"models":{
        "vendor/Exact":{"tool_call":true,"modalities":{"input":["text"],"output":["text"]}},
        "vendor/model.2":{"tool_call":true,"modalities":{"input":["text","image"],"output":["text"]}},
        "missing":{"tool_call":true,"modalities":{"input":["text"],"output":["text"]}},
        "input-only":{"tool_call":true,"modalities":{"input":["text"],"output":["image"]}},
        "output-only":{"tool_call":true,"modalities":{"input":["image"],"output":["text"]}},
        "google/gemma-4-31b-it":{"tool_call":true,"modalities":{"input":["text"],"output":["text"]}}
    }}}"#;
    let live = r#"{"data":[{"id":"Vendor/Model_2"},{"id":"vendor/Exact"},{"id":"vendor/exact"},
        {"id":"input-only"},{"id":"output-only"},{"id":"google/gemma-4-31b-it"}]}"#;
    let actual = with_catalog_fixture(&[(MODELS_DEV_URL, body), (NVIDIA_URL, live)], 503, |g| {
        g.load_models_dev_data().unwrap()
    });
    let expected = [
        ("vendor/Exact", js_json!(["text"])),
        ("Vendor/Model_2", js_json!(["text", "image"])),
    ]
    .map(|(id, input)| {
        with_fields(
            expected_entry("nvidia", COMPLETIONS, "https://integrate.api.nvidia.com/v1", id),
            js_json!({
                "input": input, "headers":{"NVCF-POLL-SECONDS":"3600"},
                "compat":{"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":false,
                    "maxTokensField":"max_tokens","supportsStrictMode":false,"supportsLongCacheRetention":false}
            }),
        )
    });
    assert_entries(actual, Vec::from(expected));
}

#[test]
fn catalog_matrix_models_dev_nvidia_excludes_nonworking_models() {
    let live = r#"{"data":[
        {"id":"abacusai/dracarys-llama-3.1-70b-instruct"}, {"id":"bytedance/seed-oss-36b-instruct"},
        {"id":"deepseek-ai/deepseek-v4-flash"}, {"id":"deepseek-ai/deepseek-v4-pro"},
        {"id":"google/gemma-2-2b-it"}, {"id":"google/gemma-3n-e2b-it"}, {"id":"google/gemma-3n-e4b-it"},
        {"id":"google/gemma-4-31b-it"}, {"id":"meta/llama-3.2-1b-instruct"},
        {"id":"meta/llama-4-maverick-17b-128e-instruct"}, {"id":"microsoft/phi-4-mini-instruct"},
        {"id":"minimaxai/minimax-m2.7"}, {"id":"mistralai/mistral-nemotron"}, {"id":"nvidia/nemotron-mini-4b-instruct"},
        {"id":"qwen/qwen3-next-80b-a3b-instruct"}, {"id":"qwen/qwen3.5-397b-a17b"},
        {"id":"sarvamai/sarvam-m"}, {"id":"upstage/solar-10.7b-instruct"}
    ]}"#;
    let live_models = parse_lossless(live).unwrap();
    let tool_model = js_json!({"tool_call":true,"modalities":{"input":["text"],"output":["text"]}});
    let models = live_models["data"].as_array().unwrap().iter().map(|entry| {
        let id = entry["id"].as_string().unwrap().clone();
        (id, tool_model.clone())
    });
    let fixture = js_json!({"nvidia":{"models": JsValue::Object(models.collect())}});
    let body = stringify_lossless(&fixture);
    with_catalog_fixture(&[(MODELS_DEV_URL, &body), (NVIDIA_URL, live)], 200, |g| {
        assert_eq!(g.load_models_dev_data().unwrap(), js_json!([]));
        assert_eq!(
            g.logs.last().unwrap(),
            &js_json!(["log", "Loaded 0 tool-capable models from models.dev"])
        );
    });
}

#[test]
fn catalog_matrix_models_dev_together() {
    let actual = models_dev_fixture(
        r#"{
        "together-ai":{"models":{"third":{"tool_call":true}}},
        "togetherai":{"models":{"second":{"tool_call":true}}},
        "together":{"models":{
            "gone":{"tool_call":true,"status":"deprecated"}, "plain":{"tool_call":true},
            "openai/gpt-oss-20b":{"tool_call":true,"reasoning":true}, "openai/gpt-oss-120b":{"tool_call":true,"reasoning":true},
            "deepseek-ai/DeepSeek-V4-Pro":{"tool_call":true,"reasoning":true},
            "deepseek-ai/DeepSeek-R1":{"tool_call":true,"reasoning":true},
            "MiniMaxAI/MiniMax-M2.7":{"tool_call":true,"reasoning":true}, "other":{"tool_call":true,"reasoning":true}
        }}
    }"#,
    );
    let effort_map = js_json!({"off":null,"minimal":null});
    let fixed_map = js_json!({"off":null,"minimal":null,"low":null,"medium":null});
    let rows = [
        ("plain", "", false, JsValue::Null),
        ("openai/gpt-oss-20b", "openai", true, effort_map.clone()),
        ("openai/gpt-oss-120b", "openai", true, effort_map),
        (
            "deepseek-ai/DeepSeek-V4-Pro",
            "together",
            true,
            js_json!({"minimal":null,"low":null,"medium":null,"high":"high","xhigh":null}),
        ),
        ("deepseek-ai/DeepSeek-R1", "", false, fixed_map.clone()),
        ("MiniMaxAI/MiniMax-M2.7", "", false, fixed_map),
        (
            "other",
            "together",
            false,
            js_json!({"minimal":null,"low":null,"medium":null}),
        ),
    ];
    let expected = rows.map(|(id, format, effort, map)| expected_together(id, format, effort, map));
    assert_entries(actual, Vec::from(expected));

    for (input, id) in [
        (
            r#"{"together":null,"togetherai":{"models":{"second":{"tool_call":true}}},"together-ai":{"models":{"third":{"tool_call":true}}}}"#,
            "second",
        ),
        (r#"{"together-ai":{"models":{"third":{"tool_call":true}}}}"#, "third"),
    ] {
        assert_entries(
            models_dev_fixture(input),
            vec![expected_together(id, "", false, JsValue::Null)],
        );
    }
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
fn catalog_matrix_models_dev_opencode() {
    let actual = models_dev_fixture(
        r#"{
        "opencode":{"models":{
            "retired":{"tool_call":true,"status":"deprecated"},
            "o":{"tool_call":true,"provider":{"npm":"@ai-sdk/openai"}},
            "a":{"tool_call":true,"provider":{"npm":"@ai-sdk/anthropic"}},
            "g":{"tool_call":true,"provider":{"npm":"@ai-sdk/google"}},
            "q":{"tool_call":true,"provider":{"npm":"@ai-sdk/alibaba"}},
            "grok-build-0.1":{"tool_call":true},"kimi-k2.6":{"tool_call":true},"kimi-k2.5":{"tool_call":true},
            "deepseek-v4-flash":{"tool_call":true},"deepseek-v4-pro":{"tool_call":true},"minimax-m2.7":{"tool_call":true},
            "plain":{"tool_call":true,"provider":{"npm":"custom"}}
        }},
        "opencode-go":{"models":{
            "a":{"tool_call":true,"provider":{"npm":"@ai-sdk/anthropic"}},"grok-build-0.1":{"tool_call":true},
            "deepseek-v4-flash":{"tool_call":true},"kimi-k2.6":{"tool_call":true},
            "minimax-m2.7":{"tool_call":true,"provider":{"npm":"@ai-sdk/anthropic"}},
            "qwen3.5-plus":{"tool_call":true,"provider":{"npm":"@ai-sdk/alibaba"}},
            "qwen3.6-plus":{"tool_call":true,"provider":{"npm":"@ai-sdk/google"}}
        }}
    }"#,
    );
    let regular = r#"{"maxTokensField":"max_tokens"}"#;
    let no_cache = r#"{"maxTokensField":"max_tokens","supportsLongCacheRetention":false}"#;
    let kimi = r#"{"thinkingFormat":"deepseek","supportsReasoningEffort":false,"maxTokensField":"max_tokens","supportsLongCacheRetention":false}"#;
    let rows = [
        ("opencode", "o", RESPONSES, "/zen/v1", "null"),
        ("opencode", "a", MESSAGES, "/zen", "null"),
        ("opencode", "g", GOOGLE, "/zen/v1", "null"),
        (
            "opencode",
            "q",
            COMPLETIONS,
            "/zen/v1",
            r#"{"cacheControlFormat":"anthropic","maxTokensField":"max_tokens"}"#,
        ),
        (
            "opencode",
            "grok-build-0.1",
            COMPLETIONS,
            "/zen/v1",
            r#"{"supportsReasoningEffort":false,"maxTokensField":"max_tokens"}"#,
        ),
        ("opencode", "kimi-k2.6", COMPLETIONS, "/zen/v1", kimi),
        ("opencode", "kimi-k2.5", COMPLETIONS, "/zen/v1", no_cache),
        ("opencode", "deepseek-v4-flash", COMPLETIONS, "/zen/v1", no_cache),
        ("opencode", "deepseek-v4-pro", COMPLETIONS, "/zen/v1", no_cache),
        ("opencode", "minimax-m2.7", COMPLETIONS, "/zen/v1", no_cache),
        ("opencode", "plain", COMPLETIONS, "/zen/v1", regular),
        ("opencode-go", "a", MESSAGES, "/zen/go", "null"),
        ("opencode-go", "grok-build-0.1", COMPLETIONS, "/zen/go/v1", regular),
        ("opencode-go", "deepseek-v4-flash", COMPLETIONS, "/zen/go/v1", regular),
        ("opencode-go", "kimi-k2.6", COMPLETIONS, "/zen/go/v1", kimi),
        ("opencode-go", "minimax-m2.7", COMPLETIONS, "/zen/go/v1", regular),
        (
            "opencode-go",
            "qwen3.5-plus",
            COMPLETIONS,
            "/zen/go/v1",
            r#"{"cacheControlFormat":"anthropic","thinkingFormat":"qwen","maxTokensField":"max_tokens"}"#,
        ),
        (
            "opencode-go",
            "qwen3.6-plus",
            COMPLETIONS,
            "/zen/go/v1",
            r#"{"thinkingFormat":"qwen","maxTokensField":"max_tokens"}"#,
        ),
    ];
    let expected = rows.map(|(provider, id, api, path, compat)| {
        let entry = expected_entry(provider, api, &format!("https://opencode.ai{path}"), id);
        if compat == "null" {
            entry
        } else {
            with_fields(entry, js_json!({"compat":parse_lossless(compat).unwrap()}))
        }
    });
    for (entry, (_, id, _, _, compat)) in actual.as_array().unwrap().iter().zip(rows) {
        assert_eq!(
            stringify_lossless(&entry["compat"]),
            compat,
            "compat key order for {id}"
        );
    }
    assert_entries(actual, Vec::from(expected));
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

#[test]
fn catalog_matrix_metadata_api_thinking() {
    apply_thinking_cases(&[
        ("openai", RESPONSES, "gpt-5", false, r#"{"off":null}"#),
        ("openai", COMPLETIONS, "gpt-5", true, "{}"),
        ("openai", RESPONSES, "gpt-5.1", true, r#"{"off":"none"}"#),
        (
            "openai",
            RESPONSES,
            "gpt-5.2",
            true,
            r#"{"off":"none","xhigh":"xhigh"}"#,
        ),
        (
            "openai",
            RESPONSES,
            "gpt-5.3-codex",
            true,
            r#"{"off":"none","xhigh":"xhigh"}"#,
        ),
        (
            "openai",
            RESPONSES,
            "gpt-5.4",
            true,
            r#"{"off":"none","xhigh":"xhigh"}"#,
        ),
        (
            "openai",
            RESPONSES,
            "gpt-5.4-mini",
            true,
            r#"{"off":"none","xhigh":"xhigh"}"#,
        ),
        (
            "openai",
            RESPONSES,
            "gpt-5.4-nano",
            true,
            r#"{"off":"none","xhigh":"xhigh"}"#,
        ),
        (
            "openai",
            RESPONSES,
            "gpt-5.5",
            true,
            r#"{"off":"none","xhigh":"xhigh","minimal":null}"#,
        ),
        ("openai", RESPONSES, "gpt-5.6", true, r#"{"off":null,"xhigh":"xhigh"}"#),
        ("openai", RESPONSES, "gpt-6", true, r#"{"xhigh":"xhigh"}"#),
        (
            "opencode",
            RESPONSES,
            "gpt-5.5",
            true,
            r#"{"off":null,"xhigh":"xhigh"}"#,
        ),
        (
            "openrouter",
            COMPLETIONS,
            "openai/gpt-5.5-pro",
            true,
            r#"{"off":null,"xhigh":"xhigh","minimal":null,"low":null}"#,
        ),
        ("anthropic", MESSAGES, "claude-opus-4-6", true, r#"{"xhigh":"max"}"#),
        ("anthropic", MESSAGES, "claude-opus-4.6", true, r#"{"xhigh":"max"}"#),
        ("anthropic", MESSAGES, "claude-opus-4-7", true, r#"{"xhigh":"xhigh"}"#),
        ("anthropic", MESSAGES, "claude-opus-4.7", true, r#"{"xhigh":"xhigh"}"#),
        ("anthropic", MESSAGES, "claude-opus-4-8", true, r#"{"xhigh":"xhigh"}"#),
        ("anthropic", MESSAGES, "claude-opus-4.8", true, r#"{"xhigh":"xhigh"}"#),
        (
            "anthropic",
            MESSAGES,
            "claude-fable-5",
            true,
            r#"{"off":null,"xhigh":"xhigh"}"#,
        ),
        ("openrouter", COMPLETIONS, "anthropic/claude-fable-5", true, "{}"),
        (
            "deepseek",
            COMPLETIONS,
            "deepseek-v4-pro",
            true,
            r#"{"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"max"}"#,
        ),
        (
            "openrouter",
            COMPLETIONS,
            "org/deepseek-v4-flash",
            true,
            r#"{"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"xhigh"}"#,
        ),
        ("fireworks", MESSAGES, "org/deepseek-v4-flash", true, "{}"),
    ]);
}

#[test]
fn catalog_matrix_metadata_google_and_provider_thinking() {
    let codex = "openai-codex-responses";
    let google_pro = r#"{"off":null,"minimal":null,"low":"LOW","medium":null,"high":"HIGH"}"#;
    let google_gemma = r#"{"off":null,"minimal":"MINIMAL","low":null,"medium":null,"high":"HIGH"}"#;
    let no_off = r#"{"off":null}"#;
    apply_thinking_cases(&[
        ("google", GOOGLE, "GEMINI-3-PRO", true, google_pro),
        (
            "google-vertex",
            "google-vertex",
            "gemini-3.12-pro-preview",
            true,
            google_pro,
        ),
        ("google", GOOGLE, "gemini-3.2-flash", true, no_off),
        ("google", GOOGLE, "gemini-flash-latest", false, no_off),
        (
            "google-vertex",
            "google-vertex",
            "gemini-flash-lite-latest",
            true,
            no_off,
        ),
        ("google", GOOGLE, "gemma-4", true, google_gemma),
        ("google", GOOGLE, "gemma4", true, google_gemma),
        ("google", GOOGLE, "gemini-2.5-flash", true, "{}"),
        ("opencode", COMPLETIONS, "gemini-3-pro", true, "{}"),
        (
            "groq",
            COMPLETIONS,
            "qwen/qwen3-32b",
            true,
            r#"{"minimal":null,"low":null,"medium":null,"high":"default"}"#,
        ),
        (
            "openai-codex",
            codex,
            "gpt-5.6-sol",
            true,
            r#"{"xhigh":"xhigh","minimal":"low","max":"max","ultra":"max"}"#,
        ),
        (
            "openai-codex-gc",
            codex,
            "gpt-5.5",
            true,
            r#"{"xhigh":"xhigh","minimal":"low"}"#,
        ),
        (
            "openai-codex-team",
            codex,
            "gpt-6-astra",
            true,
            r#"{"xhigh":"xhigh","minimal":"low","off":null,"max":"max"}"#,
        ),
        ("openai-codex", codex, "gpt-5.1", true, "{}"),
        ("moonshotai", COMPLETIONS, "kimi-k2.7-code", true, no_off),
        ("moonshotai-cn", COMPLETIONS, "kimi-k2.7-code-highspeed", true, no_off),
        ("moonshotai-cn", COMPLETIONS, "kimi-k2.6", true, "{}"),
        ("openrouter", COMPLETIONS, "inception/mercury-2-preview", false, no_off),
        ("openrouter", COMPLETIONS, "z-ai/glm-5.2", true, r#"{"xhigh":"xhigh"}"#),
        (
            "fireworks",
            COMPLETIONS,
            "accounts/x/glm-5p2",
            true,
            r#"{"off":"none","minimal":null,"low":"high","medium":"high","xhigh":"max"}"#,
        ),
        (
            "opencode-go",
            COMPLETIONS,
            "glm-5.2",
            true,
            r#"{"off":null,"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"max"}"#,
        ),
        (
            "opencode-go",
            COMPLETIONS,
            "kimi-k2.6",
            true,
            r#"{"minimal":null,"low":null,"medium":null}"#,
        ),
        (
            "opencode",
            COMPLETIONS,
            "grok-build-0.1",
            true,
            r#"{"off":null,"minimal":null,"low":null,"medium":null}"#,
        ),
        (
            "ant-ling",
            COMPLETIONS,
            "Ring-2.6-1T",
            true,
            r#"{"off":null,"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"xhigh"}"#,
        ),
        ("ant-ling", COMPLETIONS, "Ling-2.6-1T", false, "{}"),
    ]);
}

#[test]
fn catalog_matrix_metadata_anthropic_compat() {
    let cases = [
        ("opus-4-6", true, false),
        ("opus-4.6", true, false),
        ("opus-4-7", true, true),
        ("opus-4.7", true, true),
        ("opus-4-8", true, true),
        ("opus-4.8", true, true),
        ("opus-5", true, true),
        ("opus.5", true, true),
        ("sonnet-4-6", true, false),
        ("sonnet-4.6", true, false),
        ("sonnet-5-5", true, true),
        ("sonnet.5.5", true, false),
        ("sonnet-5.5", true, true),
        ("haiku-5-5", true, true),
        ("haiku.5.5", true, false),
        ("haiku-5.5", true, true),
        ("fable-5", true, false),
        ("mythos-5", true, false),
        ("OPUS-4-7", false, true),
        ("sonnet-4-5", false, false),
    ];
    for (suffix, adaptive, no_temperature) in cases {
        let id = format!("claude-{suffix}");
        let mut model = js_json!({"id":id,"provider":"anthropic","api":MESSAGES,"compat":{"custom":"保持"}});
        let mut expected = js_json!({"custom":"保持"});
        if adaptive {
            expected = with_fields(expected, js_json!({"forceAdaptiveThinking":true}));
        }
        if no_temperature {
            expected = with_fields(expected, js_json!({"supportsTemperature":false}));
        }
        apply_model_metadata(&mut model).unwrap();
        assert_eq!(model["compat"], expected, "{suffix}");
    }
}

#[test]
fn catalog_matrix_metadata_completions_compat() {
    let store_dev = r#"{"supportsStore":false,"supportsDeveloperRole":false}"#;
    let zai = r#"{"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":false,"thinkingFormat":"zai"}"#;
    let workers = r#"{"supportsStore":false,"supportsDeveloperRole":false,"supportsLongCacheRetention":false}"#;
    let ant = r#"{"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":false,"maxTokensField":"max_tokens","thinkingFormat":"ant-ling","supportsLongCacheRetention":false}"#;
    let xai = r#"{"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":false}"#;
    let moonshot = r#"{"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":false,"maxTokensField":"max_tokens","supportsStrictMode":false}"#;
    let gateway = r#"{"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":false,"maxTokensField":"max_tokens","supportsStrictMode":false,"supportsLongCacheRetention":false}"#;
    let together = r#"{"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":false,"maxTokensField":"max_tokens","thinkingFormat":"together","supportsStrictMode":false,"supportsLongCacheRetention":false}"#;
    let rows = [
        ("openai", "example.invalid", "plain", "null"),
        ("cerebras", "example.invalid", "plain", store_dev),
        ("unknown", "api.cerebras.ai", "plain", store_dev),
        ("opencode", "example.invalid", "plain", store_dev),
        ("opencode-go", "opencode.ai/zen/go", "plain", store_dev),
        ("xai", "example.invalid", "plain", xai),
        ("unknown", "api.x.ai", "plain", xai),
        (
            "unknown",
            "chutes.ai",
            "plain",
            r#"{"supportsStore":false,"supportsDeveloperRole":false,"maxTokensField":"max_tokens"}"#,
        ),
        (
            "deepseek",
            "example.invalid",
            "plain",
            r#"{"requiresReasoningContentOnAssistantMessages":true,"thinkingFormat":"deepseek"}"#,
        ),
        (
            "unknown",
            "api.deepseek.com",
            "plain",
            r#"{"supportsStore":false,"supportsDeveloperRole":false,"requiresReasoningContentOnAssistantMessages":true,"thinkingFormat":"deepseek"}"#,
        ),
        ("zai", "example.invalid", "plain", zai),
        ("zai-coding-cn", "example.invalid", "plain", zai),
        ("unknown", "api.z.ai", "plain", zai),
        ("unknown", "open.bigmodel.cn", "plain", zai),
        ("moonshotai", "example.invalid", "plain", moonshot),
        ("moonshotai-cn", "example.invalid", "plain", moonshot),
        ("unknown", "api.moonshot.ai", "plain", moonshot),
        ("together", "example.invalid", "plain", together),
        ("unknown", "api.together.ai", "plain", together),
        ("unknown", "api.together.xyz", "plain", together),
        ("together", "example.invalid", "deepseek-ai/DeepSeek-R1", gateway),
        ("together", "example.invalid", "MiniMaxAI/MiniMax-M2.7", gateway),
        (
            "openrouter",
            "example.invalid",
            "openai/model",
            r#"{"thinkingFormat":"openrouter"}"#,
        ),
        (
            "openrouter",
            "example.invalid",
            "anthropic/model",
            r#"{"thinkingFormat":"openrouter","cacheControlFormat":"anthropic"}"#,
        ),
        (
            "unknown",
            "openrouter.ai",
            "other/model",
            r#"{"supportsDeveloperRole":false,"thinkingFormat":"openrouter"}"#,
        ),
        (
            "unknown",
            "openrouter.ai",
            "anthropic/model",
            r#"{"thinkingFormat":"openrouter"}"#,
        ),
        ("cloudflare-workers-ai", "example.invalid", "plain", workers),
        ("unknown", "api.cloudflare.com", "plain", workers),
        ("cloudflare-ai-gateway", "example.invalid", "plain", gateway),
        ("unknown", "gateway.ai.cloudflare.com", "plain", gateway),
        ("nvidia", "example.invalid", "plain", gateway),
        ("unknown", "integrate.api.nvidia.com", "plain", gateway),
        ("ant-ling", "example.invalid", "plain", ant),
        ("unknown", "api.ant-ling.com", "plain", ant),
    ];
    for (provider, host, id, expected) in rows {
        let base_url = format!("https://{host}/v1");
        let mut model = js_json!({"id":id,"provider":provider,"api":COMPLETIONS,"baseUrl":base_url,"compat":{}});
        apply_model_metadata(&mut model).unwrap();
        assert_eq!(
            stringify_lossless(&model["compat"]),
            expected,
            "{provider}/{id} @ {host}"
        );
        if expected == "null" {
            assert!(model.get("compat").is_none());
        }
    }
}

#[test]
fn catalog_matrix_metadata_compat_precedence() {
    let mut model = js_json!({"id":"anthropic/模型","provider":"openrouter","api":COMPLETIONS,
        "baseUrl":"https://openrouter.ai","compat":{"thinkingFormat":"custom","保留":"😀","sendSessionAffinityHeaders":true}});
    apply_model_metadata(&mut model).unwrap();
    assert_eq!(
        stringify_lossless(&model["compat"]),
        r#"{"thinkingFormat":"custom","cacheControlFormat":"anthropic","保留":"😀","sendSessionAffinityHeaders":true}"#
    );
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

#[test]
fn catalog_matrix_overrides_limits_and_claude_thinking() {
    let catalog = generated_catalog(OVERRIDE_MODELS_DEV, EMPTY_HTTP_CATALOG);
    let adaptive = r#"{"compat":{"forceAdaptiveThinking":true},"contextWindow":1000000}"#;
    let adaptive_opus =
        r#"{"compat":{"forceAdaptiveThinking":true},"thinkingLevelMap":{"xhigh":"max"},"contextWindow":1000000}"#;
    let older_sonnet = r#"{"contextWindow":200000}"#;
    let gpt_54 = r#"{"thinkingLevelMap":{"off":null,"xhigh":"xhigh"},"contextWindow":272000,"maxTokens":128000}"#;
    let rows = [
        (
            "anthropic",
            MESSAGES,
            "https://api.anthropic.com",
            "claude-opus-4-6",
            adaptive_opus,
        ),
        (
            "anthropic",
            MESSAGES,
            "https://api.anthropic.com",
            "claude-sonnet-4.6",
            adaptive,
        ),
        (
            "anthropic",
            MESSAGES,
            "https://api.anthropic.com",
            "claude-sonnet-4-5",
            "{}",
        ),
        (
            "opencode",
            MESSAGES,
            "https://opencode.ai/zen",
            "claude-sonnet-4-6",
            adaptive,
        ),
        (
            "opencode",
            MESSAGES,
            "https://opencode.ai/zen",
            "claude-sonnet-4-5",
            older_sonnet,
        ),
        (
            "opencode-go",
            MESSAGES,
            "https://opencode.ai/zen/go",
            "claude-opus-4.6",
            adaptive_opus,
        ),
        (
            "opencode-go",
            MESSAGES,
            "https://opencode.ai/zen/go",
            "claude-sonnet-4",
            older_sonnet,
        ),
        ("opencode", RESPONSES, "https://opencode.ai/zen/v1", "gpt-5.4", gpt_54),
        (
            "opencode-go",
            RESPONSES,
            "https://opencode.ai/zen/go/v1",
            "gpt-5.4",
            gpt_54,
        ),
        (
            "openai",
            RESPONSES,
            "https://api.openai.com/v1",
            "gpt-5.4",
            r#"{"thinkingLevelMap":{"off":"none","xhigh":"xhigh"},"contextWindow":272000,"maxTokens":128000}"#,
        ),
        (
            "openai",
            RESPONSES,
            "https://api.openai.com/v1",
            "gpt-5.5",
            r#"{"thinkingLevelMap":{"off":"none","xhigh":"xhigh","minimal":null},"contextWindow":272000,"maxTokens":128000}"#,
        ),
        (
            "openai",
            RESPONSES,
            "https://api.openai.com/v1",
            "gpt-5-pro",
            r#"{"thinkingLevelMap":{"off":null},"contextWindow":7000,"maxTokens":128000}"#,
        ),
    ];
    for (provider, api, url, id, fields) in rows {
        let expected = with_fields(expected_entry(provider, api, url, id), parse_lossless(fields).unwrap());
        assert_eq!(catalog[provider][id], expected, "{provider}/{id}");
    }
    assert_claude_thinking_overrides(&catalog);
    for provider in ["opencode", "opencode-go"] {
        assert!(catalog[provider].get("gpt-5.3-codex-spark").is_none());
    }
}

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
            js_json!({"thinkingLevelMap":map,"compat":{"forceAdaptiveThinking":true,"supportsTemperature":false}}),
        );
        assert_eq!(catalog["anthropic"][id], expected, "{id}");
    }
}

#[test]
fn catalog_matrix_overrides_compat_cost_and_filtering() {
    let models_dev = r#"{
        "fireworks-ai":{"models":{"org/glm-5p2":{"tool_call":true},"other":{"tool_call":true}}},
        "opencode":{"models":{"deepseek-v4-pro":{"tool_call":true}}},
        "opencode-go":{"models":{"deepseek-v4-pro":{"tool_call":true}}},
        "minimax":{"models":{"MiniMax-M2.7":{"tool_call":true},"MiniMax-M2.7-highspeed":{"tool_call":true},
            "MiniMax-M3":{"tool_call":true},"MiniMax-M2.5":{"tool_call":true}}},
        "minimax-cn":{"models":{"MiniMax-M3":{"tool_call":true},"MiniMax-M2.5":{"tool_call":true}}}
    }"#;
    let router = r#"{"data":[
        {"id":"moonshotai/kimi-k2.5","name":"K2.5","supported_parameters":["tools"],"pricing":{"input_cache_write":"0.000001"},"top_provider":{"max_completion_tokens":999}},
        {"id":"moonshotai/kimi-k2.6-preview","name":"K2.6","supported_parameters":["tools"]},
        {"id":"z-ai/glm-5","name":"GLM 5","supported_parameters":["tools"],"pricing":{"input_cache_write":"0.000002"}},
        {"id":"org/deepseek-v4-pro","name":"V4","supported_parameters":["tools"]}
    ]}"#;
    let catalog = generated_catalog(models_dev, router);
    let routed = |id| expected_entry("openrouter", COMPLETIONS, "https://openrouter.ai/api/v1", id);
    let routed_regular = js_json!({"supportsDeveloperRole":false,"thinkingFormat":"openrouter"});
    let routed_reasoning = js_json!({"supportsDeveloperRole":false,"thinkingFormat":"openrouter","requiresReasoningContentOnAssistantMessages":true});
    let rows = [
        (
            "moonshotai/kimi-k2.5",
            js_json!({"name":"K2.5","cost":{"input":0.41,"output":2.06,"cacheRead":0.07,"cacheWrite":1},"compat":routed_regular.clone()}),
        ),
        (
            "moonshotai/kimi-k2.6-preview",
            js_json!({"name":"K2.6","compat":routed_reasoning.clone()}),
        ),
        (
            "z-ai/glm-5",
            js_json!({"name":"GLM 5","cost":{"input":0.6,"output":1.9,"cacheRead":0.119,"cacheWrite":2},"compat":routed_regular}),
        ),
        (
            "org/deepseek-v4-pro",
            js_json!({"name":"V4","compat":routed_reasoning,
            "thinkingLevelMap":{"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"xhigh"}}),
        ),
    ];
    for (id, fields) in rows {
        assert_eq!(catalog["openrouter"][id], with_fields(routed(id), fields), "{id}");
    }
    let fireworks = [
        (
            "org/glm-5p2",
            COMPLETIONS,
            "https://api.fireworks.ai/inference/v1",
            js_json!({
                "compat":{"supportsStore":false,"supportsDeveloperRole":false},
                "thinkingLevelMap":{"off":"none","minimal":null,"low":"high","medium":"high","xhigh":"max"}
            }),
        ),
        (
            "other",
            MESSAGES,
            "https://api.fireworks.ai/inference",
            js_json!({
                "compat":{"sendSessionAffinityHeaders":true,"supportsEagerToolInputStreaming":false,"supportsCacheControlOnTools":false,"supportsLongCacheRetention":false}
            }),
        ),
    ];
    for (id, api, url, fields) in fireworks {
        assert_eq!(
            catalog["fireworks"][id],
            with_fields(expected_entry("fireworks", api, url, id), fields)
        );
    }
    assert_catalog_deepseek_host_overrides(&catalog);
    for (provider, url, ids) in [
        (
            "minimax",
            "https://api.minimax.io/anthropic",
            &["MiniMax-M2.7", "MiniMax-M2.7-highspeed", "MiniMax-M3"][..],
        ),
        ("minimax-cn", "https://api.minimaxi.com/anthropic", &["MiniMax-M3"][..]),
    ] {
        let models = catalog[provider].as_object().unwrap();
        assert_eq!(models.len(), ids.len());
        for id in ids {
            assert_eq!(catalog[provider][*id], expected_entry(provider, MESSAGES, url, id));
        }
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

#[test]
fn catalog_matrix_supplements_codex() {
    let catalog = generated_catalog("{}", EMPTY_HTTP_CATALOG);
    let regular = r#"{"xhigh":"xhigh","minimal":"low"}"#;
    let max = r#"{"max":"max","xhigh":"xhigh","minimal":"low"}"#;
    let rows = [
        (
            "gpt-5.3-codex-spark",
            "GPT-5.3 Codex Spark",
            [1.75, 14.0, 0.175, 0.0],
            128000,
            regular,
        ),
        ("gpt-5.4", "GPT-5.4", [2.5, 15.0, 0.25, 0.0], 272000, regular),
        ("gpt-5.4-mini", "GPT-5.4 mini", [0.75, 4.5, 0.075, 0.0], 272000, regular),
        ("gpt-5.5", "GPT-5.5", [5.0, 30.0, 0.5, 0.0], 272000, regular),
        ("gpt-5.6-luna", "GPT-5.6 Luna", [1.0, 6.0, 0.1, 1.25], 372000, regular),
        (
            "gpt-5.6-sol",
            "GPT-5.6 Sol",
            [5.0, 30.0, 0.5, 0.0],
            372000,
            r#"{"xhigh":"xhigh","minimal":"low","max":"max","ultra":"max"}"#,
        ),
        (
            "gpt-5.6-terra",
            "GPT-5.6 Terra",
            [2.5, 15.0, 0.25, 0.0],
            372000,
            regular,
        ),
        (
            "gpt-6-astra",
            "GPT-6 Astra",
            [10.0, 50.0, 1.0, 12.5],
            922000,
            r#"{"xhigh":"xhigh","minimal":"low","off":null,"max":"max"}"#,
        ),
        ("gpt-6-luna", "GPT-6 Luna", [0.1, 0.5, 0.01, 0.125], 922000, max),
        ("gpt-6-sol", "GPT-6 Sol", [2.0, 10.0, 0.2, 2.5], 922000, max),
        ("gpt-6.1-terra", "GPT-6.1 Terra", [1.0, 5.0, 0.05, 1.25], 922000, max),
    ];
    for provider in ["openai-codex", "openai-codex-gc", "openai-codex-team"] {
        assert_eq!(catalog[provider].as_object().unwrap().len(), rows.len());
        for (id, name, cost, context, map) in rows {
            let entry = expected_entry(
                provider,
                "openai-codex-responses",
                "https://chatgpt.com/backend-api",
                id,
            );
            let input = if id == "gpt-5.3-codex-spark" {
                js_json!(["text"])
            } else {
                js_json!(["text", "image"])
            };
            let mut expected = with_fields(
                entry,
                js_json!({"name":name,"input":input,"reasoning":true,
                "cost":expected_cost(cost),"contextWindow":context,"maxTokens":128000,"thinkingLevelMap":parse_lossless(map).unwrap()}),
            );
            if id == "gpt-5.6-sol" {
                expected = with_fields(expected, js_json!({"autoCompactionThreshold":272000}));
            }
            assert_eq!(catalog[provider][id], expected, "{provider}/{id}");
        }
    }
}

fn expected_cost([input, output, cache_read, cache_write]: [f64; 4]) -> JsValue {
    js_json!({"input":input,"output":output,"cacheRead":cache_read,"cacheWrite":cache_write})
}

#[test]
fn catalog_matrix_supplements_direct_and_missing() {
    let catalog = generated_catalog("{}", EMPTY_HTTP_CATALOG);
    assert_eq!(
        catalog["openai"]["gpt-5-chat-latest"],
        with_fields(
            expected_entry("openai", RESPONSES, "https://api.openai.com/v1", "gpt-5-chat-latest"),
            js_json!({"name":"GPT-5 Chat Latest","input":["text","image"],"cost":expected_cost([1.25,10.0,0.125,0.0]),
            "contextWindow":128000,"maxTokens":16384,"thinkingLevelMap":{"off":null}})
        )
    );
    for (id, name, cost) in [
        ("deepseek-v4-flash", "DeepSeek V4 Flash", [0.14, 0.28, 0.0028, 0.0]),
        ("deepseek-v4-pro", "DeepSeek V4 Pro", [0.435, 0.87, 0.003625, 0.0]),
    ] {
        let expected = with_fields(
            expected_entry("deepseek", COMPLETIONS, "https://api.deepseek.com", id),
            js_json!({"name":name,"reasoning":true,"cost":expected_cost(cost),"contextWindow":1000000,"maxTokens":384000,
                "compat":{"supportsStore":false,"supportsDeveloperRole":false,"requiresReasoningContentOnAssistantMessages":true,"thinkingFormat":"deepseek"},
                "thinkingLevelMap":{"minimal":null,"low":null,"medium":null,"high":"high","xhigh":"max"}}),
        );
        assert_eq!(catalog["deepseek"][id], expected, "{id}");
    }
    assert_ant_ling_supplements(&catalog);
    for (id, name, cost, context) in [
        ("grok-3", "Grok 3", [3.0, 15.0, 0.75, 0.0], 131072),
        ("grok-3-fast", "Grok 3 Fast", [5.0, 25.0, 1.25, 0.0], 131072),
        ("grok-code-fast-1", "Grok Code Fast 1", [0.2, 1.5, 0.02, 0.0], 32768),
    ] {
        let expected = with_fields(
            expected_entry("xai", COMPLETIONS, "https://api.x.ai/v1", id),
            js_json!({"name":name,"cost":expected_cost(cost),"contextWindow":context,"maxTokens":8192,
                "compat":{"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":false}}),
        );
        assert_eq!(catalog["xai"][id], expected, "{id}");
    }
    for (id, name, input, context) in [
        ("auto", "Auto", js_json!(["text", "image"]), 2000000),
        ("openrouter/fusion", "OpenRouter: Fusion", js_json!(["text"]), 1000000),
    ] {
        let expected = with_fields(
            expected_entry("openrouter", COMPLETIONS, "https://openrouter.ai/api/v1", id),
            js_json!({"name":name,"input":input,"contextWindow":context,"maxTokens":30000,"reasoning":true,
                "compat":{"supportsDeveloperRole":false,"thinkingFormat":"openrouter"}}),
        );
        assert_eq!(catalog["openrouter"][id], expected, "{id}");
    }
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

#[test]
fn catalog_matrix_first_source_grouping_and_utf16() {
    let models_dev = r#"{
        "kimi-for-coding":{"models":{
            "k2p6":{"tool_call":true,"reasoning":true},"k2p5":{"tool_call":true,"reasoning":false}
        }},
        "anthropic":{"models":{
            "\uE000":{"tool_call":true},"𐀀":{"tool_call":true,"name":"\ud800É😀\udfff"},"é":{"tool_call":true}
        }},
        "openai":{"models":{"gpt-5-chat-latest":{"tool_call":true,"name":"Source GPT"}}},
        "xai":{"models":{"grok-3":{"tool_call":true,"name":"Source Grok"}}}
    }"#;
    let router = r#"{"data":[
        {"id":"auto","name":"First","supported_parameters":["tools"],"context_length":71},
        {"id":"auto","name":"Later","supported_parameters":["tools","reasoning"],"context_length":99}
    ]}"#;
    let catalog = generated_catalog(models_dev, router);
    let providers: Vec<_> = catalog.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        providers,
        [
            "ant-ling",
            "anthropic",
            "deepseek",
            "kimi-coding",
            "openai",
            "openai-codex",
            "openai-codex-gc",
            "openai-codex-team",
            "openrouter",
            "xai"
        ]
        .map(JsString::from)
    );
    let ids: Vec<_> = catalog["anthropic"].as_object().unwrap().keys().cloned().collect();
    assert_eq!(ids, ["é", "𐀀", "\u{e000}"].map(JsString::from));
    let name_units = catalog["anthropic"]["𐀀"]["name"].as_string().unwrap().units();
    assert_eq!(name_units, [0xd800, 0x00c9, 0xd83d, 0xde00, 0xdfff]);
    assert_eq!(catalog["kimi-coding"].as_object().unwrap().len(), 1);
    assert_eq!(
        catalog["kimi-coding"]["kimi-for-coding"],
        expected_kimi("Kimi For Coding", true)
    );
    assert_eq!(
        catalog["openrouter"]["auto"],
        with_fields(
            expected_entry("openrouter", COMPLETIONS, "https://openrouter.ai/api/v1", "auto"),
            js_json!({"name":"First","contextWindow":71,"compat":{"supportsDeveloperRole":false,"thinkingFormat":"openrouter"}})
        )
    );
    assert_eq!(
        catalog["openai"]["gpt-5-chat-latest"],
        with_fields(
            expected_entry("openai", RESPONSES, "https://api.openai.com/v1", "gpt-5-chat-latest"),
            js_json!({"name":"Source GPT","thinkingLevelMap":{"off":null}})
        )
    );
    assert_eq!(
        catalog["xai"]["grok-3"],
        with_fields(
            expected_entry("xai", COMPLETIONS, "https://api.x.ai/v1", "grok-3"),
            js_json!({"name":"Source Grok","compat":{"supportsStore":false,"supportsDeveloperRole":false,"supportsReasoningEffort":false}})
        )
    );

    let canonical = r#"{"kimi-for-coding":{"models":{
        "k2p5":{"tool_call":true},"kimi-for-coding":{"tool_call":true,"name":"Canonical"},"k2p6":{"tool_call":true}
    }}}"#;
    assert_entries(models_dev_fixture(canonical), vec![expected_kimi("Canonical", false)]);
}
