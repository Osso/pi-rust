//! models.dev primary, regional, NVIDIA, Together, and OpenCode catalogs.

use super::*;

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
