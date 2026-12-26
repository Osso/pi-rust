//! API, thinking, and compat metadata derivation.

use super::*;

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
        if ["opus-5", "sonnet-5-5", "haiku-5-5"].contains(&suffix) {
            expected = with_fields(expected, js_json!({"supportsPerMessageEffort":true}));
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
