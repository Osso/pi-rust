//! Overrides, supplements, and first-source grouping.

use super::*;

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
