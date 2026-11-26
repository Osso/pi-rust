use pi_ai::api::simple_options::{build_base_options, clamp_max_tokens_to_context};
use pi_ai::request::{SimpleStreamOptions, StreamOptions};
use pi_ai::types::{Context, Model};
use serde_json::json;

const WINDOW: f64 = 1_048_576.0;

fn model(max_tokens: f64, context_window: f64) -> Model {
    serde_json::from_value(json!({
        "id": "gpt-4o-mini",
        "name": "GPT-4o mini",
        "api": "openai-completions",
        "provider": "openai",
        "baseUrl": "https://api.openai.com/v1",
        "reasoning": false,
        "input": ["text"],
        "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0},
        "contextWindow": context_window,
        "maxTokens": max_tokens
    }))
    .expect("model fixture")
}

fn context_with_input(input_tokens: f64) -> Context {
    serde_json::from_value(json!({
        "messages": [
            {"role": "user", "content": "hi", "timestamp": 1},
            {
                "role": "assistant",
                "content": [{"type": "text", "text": "ok"}],
                "api": "openai-completions",
                "provider": "openai",
                "model": "gpt-4o-mini",
                "usage": {
                    "input": input_tokens,
                    "output": 0,
                    "cacheRead": 0,
                    "cacheWrite": 0,
                    "totalTokens": input_tokens,
                    "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}
                },
                "stopReason": "stop",
                "timestamp": 2
            }
        ]
    }))
    .expect("context fixture")
}

#[test]
fn clamps_output_with_a_proportional_margin_and_minimum_room() {
    let cases = [
        (943_718.0, WINDOW, 220_815.0, WINDOW - 220_815.0 - 33_123.0),
        (WINDOW, WINDOW, 10_000.0, WINDOW - 10_000.0 - 4096.0),
        (64_000.0, WINDOW, 100_000.0, 64_000.0),
        (943_718.0, WINDOW, 912_000.0, 32_768.0),
        (943_718.0, WINDOW, 1_030_000.0, WINDOW - 1_030_000.0 - 4096.0),
        (32_768.0, 32_768.0, 20_000.0, 32_768.0 - 20_000.0 - 4096.0),
        (943_718.0, WINDOW, 1_050_000.0, 1.0),
    ];

    for (max_tokens, window, input_tokens, expected) in cases {
        let observed = clamp_max_tokens_to_context(
            &model(max_tokens, window),
            &context_with_input(input_tokens),
            max_tokens,
        );
        assert_eq!(
            observed, expected,
            "max={max_tokens}, window={window}, input={input_tokens}"
        );
    }
}

#[test]
fn build_base_options_uses_the_updated_context_estimate() {
    let model = model(8_000.0, 10_000.0);
    let context: Context = serde_json::from_value(json!({
        "messages": [
            {"role": "user", "content": "prompt", "timestamp": 100},
            {
                "role": "assistant",
                "content": [{"type": "text", "text": "ok"}],
                "api": "openai-completions",
                "provider": "openai",
                "model": "gpt-4o-mini",
                "usage": {
                    "input": 2000,
                    "output": 0,
                    "cacheRead": 0,
                    "cacheWrite": 0,
                    "totalTokens": 2000,
                    "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}
                },
                "stopReason": "stop",
                "timestamp": 200
            },
            {"role": "user", "content": "x".repeat(3500), "timestamp": 300}
        ]
    }))
    .expect("context fixture");
    let options = SimpleStreamOptions {
        stream: StreamOptions::default(),
        ..Default::default()
    };

    assert_eq!(
        build_base_options(&model, &context, Some(&options), None).max_tokens,
        Some(2904.0)
    );
}
