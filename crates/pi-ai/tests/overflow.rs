use pi_ai::types::{AssistantMessage, StopReason, Usage};
use pi_ai::utils::overflow::{get_overflow_patterns, is_context_overflow};

fn error_message(message: &str) -> AssistantMessage {
    error_message_for_provider(message, "ollama")
}

fn error_message_for_provider(message: &str, provider: &str) -> AssistantMessage {
    AssistantMessage {
        stop_reason: StopReason::Error,
        error_message: Some(message.to_owned().into()),
        ..AssistantMessage::empty("openai-completions", provider, "qwen3.5:35b", 1.0)
    }
}

fn length_stop(input: f64, cache_read: f64, cache_write: f64, output: f64) -> AssistantMessage {
    AssistantMessage {
        usage: Usage {
            input,
            output,
            cache_read,
            cache_write,
            total_tokens: input + cache_read + cache_write + output,
            ..Usage::default()
        },
        stop_reason: StopReason::Length,
        ..AssistantMessage::empty("openai-completions", "test-provider", "test-model", 1.0)
    }
}

#[test]
fn detects_explicit_ollama_prompt_too_long_errors() {
    let message = error_message("400 `prompt too long; exceeded max context length by 100918 tokens`");
    assert!(is_context_overflow(&message, Some(32_768.0)));
}

#[test]
fn detects_upstream_request_buffer_limit_errors_as_overflow() {
    let message = error_message("Error: exceeded request buffer limit while retrying upstream");
    assert!(is_context_overflow(&message, Some(32_768.0)));
}

#[test]
fn detects_litellm_pre_call_context_window_exceeded() {
    assert!(is_context_overflow(
        &error_message("litellm.ContextWindowExceededError: Context Window exceeded for given call."),
        None
    ));
}

#[test]
fn detects_cache_write_tokens_in_silent_and_length_stop_overflow() {
    let mut silent = length_stop(2_001.0, 0.0, 0.0, 1.0);
    silent.stop_reason = StopReason::Stop;
    assert!(is_context_overflow(&silent, Some(2_000.0)));

    let cache_write_only = length_stop(0.0, 0.0, 2_000.0, 0.0);
    assert!(is_context_overflow(&cache_write_only, Some(2_000.0)));
}

#[test]
fn detects_zai_prompt_length_errors() {
    assert!(is_context_overflow(
        &error_message("400 {\"code\":\"1261\",\"message\":\"Prompt too long\"}"),
        None
    ));
    assert!(is_context_overflow(
        &error_message("400 {\"code\":\"1261\",\"message\":\"Prompt exceeds max length\"}"),
        None
    ));
}

#[test]
fn detects_together_and_litellm_context_length_errors() {
    let together =
        error_message("400 The input (516368 tokens) is longer than the model's context length (262144 tokens).");
    assert!(is_context_overflow(&together, Some(262_144.0)));

    let litellm = error_message(
        "Error: 503 litellm.ServiceUnavailableError: litellm.MidStreamFallbackError: litellm.APIConnectionError: APIConnectionError: OpenAIException - Requested token count exceeds the model's maximum context length of 131072 tokens.",
    );
    assert!(is_context_overflow(&litellm, Some(131_072.0)));
}

#[test]
fn detects_openai_and_openrouter_poolside_wording() {
    let openai = error_message("Error: 400 Input length (265330) exceeds model's maximum context length (262144).");
    assert!(is_context_overflow(&openai, Some(262_144.0)));

    let poolside = error_message(
        "Provider returned error: Input length 131393 exceeds the maximum allowed input length of 131040 tokens.",
    );
    assert!(is_context_overflow(&poolside, Some(131_072.0)));
}

#[test]
fn detects_ds4_configured_context_size_errors_with_commas() {
    let plain = error_message("400 Prompt has 256468 tokens, but the configured context size is 256000 tokens");
    assert!(is_context_overflow(&plain, Some(256_000.0)));

    let commas = error_message("Prompt has 5,958,968 tokens, but the configured context size is 256,000 tokens");
    assert!(is_context_overflow(&commas, Some(256_000.0)));
}

#[test]
fn detects_opencode_go_request_body_size_errors() {
    for detail in [
        "decoded body exceeds 50331648 bytes",
        "DECODED BODY EXCEEDS 1048576 BYTES.",
    ] {
        let text = format!("400: {{\"message\":\"Upstream request failed: [invalid_request_error] {detail}\"}}");
        let message = error_message_for_provider(&text, "opencode-go");
        assert!(is_context_overflow(&message, Some(1_000_000.0)), "{text}");
    }

    let message = error_message("decoded body exceeds 50331648 bytes");
    assert!(is_context_overflow(&message, None));
}

#[test]
fn rejects_unrelated_opencode_go_http_400_errors() {
    for detail in [
        "invalid model",
        "undecoded body exceeds 50331648 bytes",
        "decoded body exceeds 50331648 bytes_read",
        "decoded body exceeds maximum bytes",
        "decoded body exceeds 50331648 tokens",
        "Rate limit: decoded body exceeds 50331648 bytes",
    ] {
        let text = format!("400: {{\"message\":\"Upstream request failed: [invalid_request_error] {detail}\"}}");
        let message = error_message_for_provider(&text, "opencode-go");
        assert!(!is_context_overflow(&message, Some(1_000_000.0)), "{text}");
    }
}

#[test]
fn request_body_size_phrase_requires_an_error_stop() {
    let mut message = error_message_for_provider("decoded body exceeds 50331648 bytes", "opencode-go");
    message.stop_reason = StopReason::Stop;
    assert!(!is_context_overflow(&message, Some(1_000_000.0)));
}

#[test]
fn detects_bodyless_status_errors_only_for_cerebras() {
    assert!(is_context_overflow(
        &error_message_for_provider("400 status code (no body)", "cerebras"),
        None
    ));
    assert!(is_context_overflow(
        &error_message_for_provider("413 (no body)", "cerebras"),
        None
    ));
    assert!(!is_context_overflow(&error_message("400 status code (no body)"), None));
    assert!(!is_context_overflow(
        &error_message_for_provider("500 (no body)", "cerebras"),
        None
    ));
}

#[test]
fn does_not_treat_generic_errors_as_overflow() {
    assert!(!is_context_overflow(
        &error_message("500 `model runner crashed unexpectedly`"),
        Some(32_768.0)
    ));
}

#[test]
fn does_not_treat_bedrock_throttling_as_overflow() {
    let throttling = error_message("Throttling error: Too many tokens, please wait before trying again.");
    assert!(!is_context_overflow(&throttling, Some(200_000.0)));

    let unavailable = error_message("Service unavailable: The service is temporarily unavailable.");
    assert!(!is_context_overflow(&unavailable, Some(200_000.0)));
}

/// A 503 is retried, not compacted, even when its body quotes an overflow phrase.
#[test]
fn does_not_treat_http_503_with_an_overflow_phrase_as_overflow() {
    for text in [
        r#"503: {"message":"Service unavailable: prompt is too long","type":"mock_error"}"#,
        "503 prompt is too long",
        "OpenAI API error (503): prompt is too long",
    ] {
        assert!(!is_context_overflow(&error_message(text), Some(8_192.0)), "{text}");
    }
    assert!(is_context_overflow(
        &error_message("400 prompt is too long"),
        Some(8_192.0)
    ));
}

#[test]
fn does_not_treat_rate_limits_as_overflow() {
    assert!(!is_context_overflow(
        &error_message("Rate limit exceeded, please retry after 30 seconds."),
        Some(200_000.0)
    ));
    assert!(!is_context_overflow(
        &error_message("Too many requests. Please slow down."),
        Some(200_000.0)
    ));
}

#[test]
fn detects_xiaomi_style_length_stop_with_zero_output_and_filled_context() {
    let message = length_stop(58.0, 1_048_512.0, 0.0, 0.0);
    assert!(is_context_overflow(&message, Some(1_048_576.0)));
}

#[test]
fn normal_length_stops_are_not_context_overflow() {
    let with_output = length_stop(1_000.0, 0.0, 0.0, 4_096.0);
    assert!(!is_context_overflow(&with_output, Some(200_000.0)));

    let below_context = length_stop(100.0, 0.0, 0.0, 0.0);
    assert!(!is_context_overflow(&below_context, Some(200_000.0)));
}

#[test]
fn detects_dashscope_input_length_range_errors() {
    assert!(is_context_overflow(
        &error_message(
            "400 {\"type\":\"invalid_parameter_error\",\"message\":\"Range of input length should be [1, 100]\"}"
        ),
        None
    ));
}

#[test]
fn negative_context_window_is_truthy_like_javascript() {
    let mut message = length_stop(1.0, 0.0, 0.0, 1.0);
    message.stop_reason = StopReason::Stop;
    assert!(is_context_overflow(&message, Some(-1.0)));
    assert!(!is_context_overflow(&message, Some(0.0)));
}

#[test]
fn detects_http_413_request_size_errors_without_matching_unrelated_status_text() {
    for text in [
        "github-copilot API error (413): {\"message\":\"failed to parse request\",\"code\":\"\"}",
        "413 Request Entity Too Large",
    ] {
        assert!(is_context_overflow(&error_message(text), None), "{text}");
    }
    for text in [
        "github-copilot API error (400): {\"message\":\"failed to parse request\",\"code\":\"\"}",
        "custom-provider API error (429): Too many requests",
        "github-copilot API error (400): {\"message\":\"failed to parse request: invalid value 413\"}",
        "custom-provider API error (4130): invalid input",
        "4130 failed to parse request",
    ] {
        assert!(!is_context_overflow(&error_message(text), None), "{text}");
    }
}

/// CLIProxyAPI, 2026-12-30T19:15:46Z: the rate limits of its other accounts hid the 413 of this request.
#[test]
fn other_proxy_accounts_do_not_hide_a_request_size_error() {
    let others = " [credential errors: codex-a: usage limit reached; claude-b: rate_limit_error: This request would exceed your account's rate limit. Please try again later.]";
    let too_large = format!(
        r#"proxy API error (413): {{"code":"request_too_large","message":"Request body is 48.2 MB, over the 32 MB limit for one request (33554432 bytes).{others}","type":"invalid_request_error"}}"#
    );
    assert!(is_context_overflow(&error_message(&too_large), None));
    let elsewhere = " [credential errors: codex-a: request_too_large]";
    let own_limit = format!("429 rate_limit_error: Please try again later.{elsewhere}");
    assert!(!is_context_overflow(&error_message(&own_limit), None));
}

#[test]
fn exposes_the_overflow_patterns_for_testing() {
    let patterns = get_overflow_patterns();
    assert_eq!(patterns.len(), 29);
    assert!(
        patterns
            .iter()
            .any(|pattern| pattern.find("Decoded body exceeds 50331648 bytes").is_some())
    );
    assert!(patterns.iter().any(|pattern| {
        pattern
            .find("prompt too long; exceeded max context length by 100918 tokens")
            .is_some()
    }));
    assert!(
        patterns
            .iter()
            .any(|pattern| pattern.find("413 Request Entity Too Large").is_some())
    );
    assert!(
        !patterns
            .iter()
            .any(|pattern| pattern.find("400 status code (no body)").is_some())
    );
}
