//! Approved 2026-10-23 exclusion: plain-object prototype leaks are not ported.
use pi_coding_agent::core::idle_compaction::{cache_lifetime_ms, compute_idle_compaction_due_at};
use pi_coding_agent::modes::interactive::login_options::is_api_key_login_provider;
use pi_coding_agent::modes::interactive::theme::get_language_from_path;
use pi_js_compat::js_json::JsString;
use std::collections::HashSet;

#[test]
fn plain_object_tables_use_only_explicit_keys() {
    let oauth = HashSet::from(["constructor".to_owned()]);
    assert!(!is_api_key_login_provider("constructor", &oauth, &HashSet::new()));
    for name in ["constructor", "__proto__", "toString", "valueOf"] {
        assert!(get_language_from_path(&JsString::from(format!("example.{name}"))).is_none());
    }
}

fn due_at(message: &pi_ai::AssistantMessage) -> Option<f64> {
    compute_idle_compaction_due_at(message, cache_lifetime_ms(message))
}

#[test]
fn unknown_idle_compaction_api_uses_five_minute_default() {
    for api in ["constructor", "__proto__", "toString", "valueOf"] {
        let mut message = pi_ai::AssistantMessage::empty(api, "provider", "model", 0.0);
        message.usage.input = 100_000.0;
        assert_eq!(due_at(&message), Some(270_000.0));
    }
}

#[test]
fn idle_compaction_deadlines_preserve_fractional_timestamps_and_token_boundaries() {
    for (api, model, delay) in [
        ("claude-bridge", "model", 270_000.0),
        ("openai-codex-responses", "model", 38_880_000.0),
        ("openai-codex-responses", "claude-opus", 3_240_000.0),
        ("anthropic-messages", "claude-opus", 3_240_000.0),
        ("faux", "model", 270_000.0),
    ] {
        for timestamp in [-0.5, 1_700_000_000_000.25] {
            let mut message = pi_ai::AssistantMessage::empty(api, "provider", model, timestamp);
            message.usage.input = 40_000.0;
            message.usage.output = 10.0;
            message.usage.cache_read = 59_980.0;
            message.usage.cache_write = 9.0;
            message.usage.total_tokens = 0.0;
            assert_eq!(due_at(&message), None);
            message.usage.cache_write = 10.0;
            assert_eq!(due_at(&message), Some(timestamp + delay));
            message.usage.total_tokens = 1.0;
            assert_eq!(due_at(&message), None);
            message.usage.total_tokens = 100_001.0;
            message.usage.cache_write = 0.0;
            assert_eq!(due_at(&message), Some(timestamp + delay));
        }
    }
}
