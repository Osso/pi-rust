use std::time::{Duration, SystemTime};

use pi_ai::types::{AssistantMessage, StopReason};
use pi_ai::utils::provider_retry::ProviderErrorHeaders;
use pi_ai::utils::retry_after::{
    DEFAULT_MAX_RETRY_DELAY_MS, get_error_retry_after_ms, get_retry_after_ms, get_retry_after_ms_from_text,
    model_credential_cooldown_until,
};
use pi_js_compat::js_json::JsString;

fn headers(entries: &[(&str, &str)]) -> ProviderErrorHeaders {
    let mut headers = ProviderErrorHeaders::new();
    for (name, value) in entries {
        headers.insert(*name, *value);
    }
    headers
}

#[test]
fn prefers_milliseconds_and_ignores_blank_headers() {
    let values = headers(&[("retry-after-ms", "1500"), ("retry-after", "9")]);
    assert_eq!(get_retry_after_ms(Some(&values)), Some(1500.0));

    let values = headers(&[("retry-after-ms", ""), ("retry-after", "120")]);
    assert_eq!(get_retry_after_ms(Some(&values)), Some(120_000.0));

    let values = headers(&[("retry-after", " ")]);
    assert_eq!(get_retry_after_ms(Some(&values)), None);
}

#[test]
fn parses_retry_after_seconds_http_dates_and_invalid_values() {
    let seconds = headers(&[("Retry-After", "520526")]);
    assert_eq!(get_retry_after_ms(Some(&seconds)), Some(520_526_000.0));

    let date = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(60));
    let date_header = headers(&[("retry-after", &date)]);
    let delay = get_retry_after_ms(Some(&date_header)).expect("valid HTTP date");
    assert!(delay > 58_000.0 && delay <= 60_000.0, "{delay}");

    let invalid = headers(&[("retry-after", "not-a-delay")]);
    assert_eq!(get_retry_after_ms(Some(&invalid)), None);
    assert_eq!(get_retry_after_ms(None), None);
}

#[test]
fn parses_provider_stated_delays_from_error_text() {
    let long = JsString::from("Rate limit reached. Please try again in 142h36m11.52s.");
    assert_eq!(
        get_retry_after_ms_from_text(Some(&long)),
        Some(142.0 * 3_600_000.0 + 36.0 * 60_000.0 + 11_520.0)
    );

    let seconds = JsString::from("Please try again in 15.11s.");
    assert_eq!(get_retry_after_ms_from_text(Some(&seconds)), Some(15_110.0));
    assert_eq!(
        get_retry_after_ms_from_text(Some(&JsString::from("no delay here"))),
        None
    );
    assert_eq!(get_retry_after_ms_from_text(None), None);
}

#[test]
fn parses_new_pinned_retry_text_forms_and_rounds_milliseconds() {
    for (text, expected) in [
        ("Please retry in 41.297487613s.", 41_297.0),
        ("All credentials are cooling down (reset after 5h)", 18_000_000.0),
        ("All credentials are cooling down (reset after 17m)", 1_020_000.0),
        ("All credentials are cooling down (reset after 42s)", 42_000.0),
        (r#"{"retryDelay":"120.500s"}"#, 120_500.0),
    ] {
        assert_eq!(
            get_retry_after_ms_from_text(Some(&JsString::from(text))),
            Some(expected),
            "{text}"
        );
    }
    assert_eq!(
        get_retry_after_ms_from_text(Some(&JsString::from("reset after an unknown delay"))),
        None
    );
}

#[test]
fn sdk_error_retry_delay_prefers_headers_then_uses_error_text() {
    let message = JsString::from("Rate limit reached. Please try again in 2m4s.");
    let header = headers(&[("retry-after", "520526")]);
    assert_eq!(
        get_error_retry_after_ms(Some(&header), Some(&message)),
        Some(520_526_000.0)
    );

    let blank_header = headers(&[("retry-after", "")]);
    assert_eq!(
        get_error_retry_after_ms(Some(&blank_header), Some(&message)),
        Some(124_000.0)
    );
    assert_eq!(get_error_retry_after_ms(None, Some(&message)), Some(124_000.0));
    assert_eq!(
        get_error_retry_after_ms(None, Some(&JsString::from("plain error"))),
        None
    );
}

#[test]
fn model_cooldown_holds_for_the_reported_delay_up_to_one_hour() {
    let raw = r#"429 {"type":"error","error":{"type":"rate_limit_error","message":"All credentials for model opus are cooling down (last error: rate_limit_error: Please try again later.) (reset after 30m24s) [credential errors: claude-a: rate_limit_error (cooling down, 3h22m19s left)]"}}"#;
    let limited = "Server requested 1824s retry delay (max: 60s). 429 rate_limit_error: All credentials for model opus are cooling down via provider claude; reset at 2026-01-01T00:00:00.000Z (reset after 30m24s).";
    let account = "429 rate_limit_error: This request would exceed your account's rate limit.";
    for (error, delay, expected) in [
        (raw, 1_824_000.0, Some(1_825_000.0)),
        (raw, 90_000_000.0, Some(3_601_000.0)),
        (limited, 1_824_000.0, Some(1_825_000.0)),
        (account, 1_824_000.0, None),
    ] {
        let message = AssistantMessage {
            stop_reason: StopReason::Error,
            retry_after_ms: Some(delay),
            error_message: Some(error.into()),
            ..AssistantMessage::empty("anthropic-messages", "proxy", "opus", 1_000.0)
        };
        assert_eq!(model_credential_cooldown_until(&message), expected, "{error}");
    }
}

#[test]
fn exposes_the_frozen_default_delay_cap_through_compat() {
    assert_eq!(DEFAULT_MAX_RETRY_DELAY_MS, 60_000.0);
    assert_eq!(pi_ai::compat::DEFAULT_MAX_RETRY_DELAY_MS, 60_000.0);

    let values = headers(&[("retry-after-ms", "1500")]);
    assert_eq!(pi_ai::compat::get_retry_after_ms(Some(&values)), Some(1500.0));
}
