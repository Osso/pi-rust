//! Ports `packages/coding-agent/test/sdk-openrouter-attribution.test.ts` (pure
//! header merging) and telemetry behavior from `core/telemetry.ts`.

use pi_ai::types::{Model, ProviderHeaders};
use pi_coding_agent::core::provider_attribution::merge_provider_attribution_headers;
use pi_coding_agent::core::settings_manager::{InMemorySettingsStorage, SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::core::telemetry::is_install_telemetry_enabled;
use pi_js_compat::js_json::JsString;
use serde_json::json;

fn settings(telemetry_enabled: bool) -> SettingsManager {
    let mut manager = SettingsManager::from_storage(
        Box::new(InMemorySettingsStorage::new()),
        SettingsManagerCreateOptions::default(),
    );
    manager.set_enable_install_telemetry(telemetry_enabled);
    manager
}

fn model(provider: &str, base_url: &str, id: &str) -> Model {
    serde_json::from_value(json!({
        "id": id,
        "name": id,
        "api": "openai-completions",
        "provider": provider,
        "baseUrl": base_url,
        "reasoning": false,
        "input": ["text"],
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
        "contextWindow": 128000,
        "maxTokens": 4096,
    }))
    .unwrap()
}

fn headers(pairs: &[(&str, &str)]) -> ProviderHeaders {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), Some(JsString::from(*value))))
        .collect()
}

fn merged(
    model: &Model,
    settings_manager: &SettingsManager,
    session_id: Option<&str>,
    sources: &[Option<ProviderHeaders>],
) -> Option<ProviderHeaders> {
    let session_id = session_id.map(pi_js_compat::js_json::JsString::from);
    merge_provider_attribution_headers(model, settings_manager, session_id.as_ref(), sources)
}

#[test]
fn native_session_id_stays_raw_until_the_http_header_boundary() {
    let session_id = pi_js_compat::js_json::JsString::from_utf16(vec![0xd800]);
    let headers = merge_provider_attribution_headers(
        &model("opencode", "https://opencode.ai", "model"),
        &settings(false),
        Some(&session_id),
        &[],
    )
    .unwrap();
    assert_eq!(headers.get("x-opencode-session"), Some(&Some(session_id.clone())));
    assert_eq!(session_id.units(), &[0xd800]);
}

#[test]
fn telemetry_env_flags_match_the_source() {
    let manager = settings(false);
    for truthy in ["1", "true", "TRUE", "True", "yes", "YES"] {
        assert!(is_install_telemetry_enabled(&manager, Some(truthy)), "{truthy}");
    }
    for falsy in ["", "0", "false", "no", "2", "on"] {
        assert!(!is_install_telemetry_enabled(&manager, Some(falsy)), "{falsy}");
    }
}

#[test]
fn telemetry_falls_back_to_settings_when_env_is_absent() {
    if std::env::var_os("PI_TELEMETRY").is_some() {
        return;
    }
    assert!(!is_install_telemetry_enabled(&settings(false), None));
    assert!(is_install_telemetry_enabled(&settings(true), None));
}

#[test]
fn adds_default_attribution_headers_for_openrouter_models() {
    let headers = merged(
        &model("openrouter", "https://openrouter.ai/api/v1", "openrouter-model"),
        &settings(true),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(
        headers.get("HTTP-Referer"),
        Some(&Some(JsString::from("https://pi.dev".to_owned())))
    );
    assert_eq!(
        headers.get("X-OpenRouter-Title"),
        Some(&Some(JsString::from("pi".to_owned())))
    );
    assert_eq!(
        headers.get("X-OpenRouter-Categories"),
        Some(&Some(JsString::from("cli-agent".to_owned())))
    );
}

#[test]
fn telemetry_disabled_suppresses_attribution_headers() {
    let headers = merged(
        &model("openrouter", "https://openrouter.ai/api/v1", "openrouter-model"),
        &settings(false),
        None,
        &[],
    );
    assert_eq!(headers, None);
}

#[test]
fn custom_providers_routed_through_openrouter_get_headers() {
    let headers = merged(
        &model("custom-openrouter", "https://openrouter.ai/api/v1", "custom-model"),
        &settings(true),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(
        headers.get("HTTP-Referer"),
        Some(&Some(JsString::from("https://pi.dev".to_owned())))
    );
}

#[test]
fn legacy_substring_matching_is_preserved() {
    let headers = merged(
        &model("custom-openrouter", "not-a-url-openrouter.ai", "custom-model"),
        &settings(true),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(
        headers.get("HTTP-Referer"),
        Some(&Some(JsString::from("https://pi.dev".to_owned())))
    );
}

#[test]
fn provider_and_request_headers_override_defaults() {
    let provider_headers = headers(&[
        ("HTTP-Referer", "https://provider.example"),
        ("X-OpenRouter-Categories", "provider-category"),
    ]);
    let request_headers = headers(&[("X-OpenRouter-Title", "request-title")]);
    let merged_headers = merged(
        &model("openrouter", "https://openrouter.ai/api/v1", "openrouter-model"),
        &settings(true),
        None,
        &[Some(provider_headers), Some(request_headers)],
    )
    .unwrap();
    assert_eq!(
        merged_headers.get("HTTP-Referer"),
        Some(&Some(JsString::from("https://provider.example".to_owned())))
    );
    assert_eq!(
        merged_headers.get("X-OpenRouter-Title"),
        Some(&Some(JsString::from("request-title".to_owned())))
    );
    assert_eq!(
        merged_headers.get("X-OpenRouter-Categories"),
        Some(&Some(JsString::from("provider-category".to_owned())))
    );
}

#[test]
fn provider_and_request_headers_override_defaults_case_insensitively() {
    let provider_headers = headers(&[
        ("http-referer", "https://provider.example"),
        ("x-openrouter-title", "provider-title"),
    ]);
    let request_headers = headers(&[("X-OPENROUTER-TITLE", "request-title")]);
    let merged_headers = merged(
        &model("openrouter", "https://openrouter.ai/api/v1", "openrouter-model"),
        &settings(true),
        None,
        &[Some(provider_headers), Some(request_headers)],
    )
    .unwrap();

    assert_eq!(
        merged_headers.get("http-referer"),
        Some(&Some(JsString::from("https://provider.example")))
    );
    assert_eq!(
        merged_headers.get("X-OPENROUTER-TITLE"),
        Some(&Some(JsString::from("request-title")))
    );
    assert_eq!(
        merged_headers.get("X-OpenRouter-Categories"),
        Some(&Some(JsString::from("cli-agent")))
    );
    assert!(!merged_headers.contains_key("HTTP-Referer"));
    assert!(!merged_headers.contains_key("X-OpenRouter-Title"));
}

#[test]
fn nvidia_provider_and_host_get_billing_header() {
    for model in [
        model("nvidia", "https://example.test/v1", "nvidia-model"),
        model("custom-nim", "https://integrate.api.nvidia.com/v1", "custom-model"),
    ] {
        let headers = merged(&model, &settings(true), None, &[]).unwrap();
        assert_eq!(
            headers.get("X-BILLING-INVOKE-ORIGIN"),
            Some(&Some(JsString::from("Pi".to_owned())))
        );
    }
}

#[test]
fn nvidia_headers_are_suppressed_when_disabled_or_routed_elsewhere() {
    let nvidia = model("nvidia", "https://integrate.api.nvidia.com/v1", "nvidia-model");
    assert_eq!(merged(&nvidia, &settings(false), None, &[]), None);

    let openrouter = model(
        "openrouter",
        "https://openrouter.ai/api/v1",
        "nvidia/nemotron-3-super-120b-a12b",
    );
    let headers = merged(&openrouter, &settings(true), None, &[]).unwrap();
    assert_eq!(
        headers.get("HTTP-Referer"),
        Some(&Some(JsString::from("https://pi.dev".to_owned())))
    );
    assert!(!headers.contains_key("X-BILLING-INVOKE-ORIGIN"));

    let gateway = model(
        "vercel-ai-gateway",
        "https://ai-gateway.vercel.sh/v1",
        "nvidia/nemotron-3-super-120b-a12b",
    );
    assert_eq!(merged(&gateway, &settings(true), None, &[]), None);
}

#[test]
fn cloudflare_providers_and_hosts_get_a_user_agent() {
    for model in [
        model(
            "cloudflare-workers-ai",
            "https://api.cloudflare.com/client/v4/accounts/x/ai/run",
            "cf-model",
        ),
        model(
            "cloudflare-ai-gateway",
            "https://gateway.ai.cloudflare.com/v1/account/gateway",
            "cf-model",
        ),
        model("custom", "https://api.cloudflare.com/client/v4", "cf-model"),
    ] {
        let headers = merged(&model, &settings(true), None, &[]).unwrap();
        assert_eq!(
            headers.get("User-Agent"),
            Some(&Some(JsString::from("pi-coding-agent".to_owned())))
        );
    }
}

/// Alessio 2027-01-01: "Repair it, all projects may use Vercel (Recommended)", with Pi's own client name.
#[test]
fn the_host_proxy_gets_the_name_of_pi_also_without_telemetry() {
    let proxy = model("proxy", "http://127.0.0.1:8317/v1", "deepseek-flash");
    for telemetry in [true, false] {
        let headers = merged(&proxy, &settings(telemetry), None, &[]).unwrap();
        let name = headers["User-Agent"].as_ref().unwrap().to_utf8_lossy();
        assert!(name.starts_with("pi/") && name.contains("; rust; "), "{name}");
    }
    let own = Some(headers(&[("user-agent", "own")]));
    let configured = merged(&proxy, &settings(true), None, &[own]).unwrap();
    assert_eq!(configured.len(), 1);
    assert_eq!(configured["user-agent"], Some(JsString::from("own")));
}

#[test]
fn opencode_session_headers_are_added_and_overridable() {
    let opencode = model("opencode", "https://opencode.ai/zen/v1", "opencode-model");
    let default_headers = merged(&opencode, &settings(true), Some("opencode-session"), &[]).unwrap();
    assert_eq!(
        default_headers.get("x-opencode-session"),
        Some(&Some(JsString::from("opencode-session".to_owned())))
    );
    assert_eq!(
        default_headers.get("x-opencode-client"),
        Some(&Some(JsString::from("pi".to_owned())))
    );

    let configured = headers(&[
        ("x-opencode-session", "configured-session"),
        ("x-opencode-client", "configured-client"),
    ]);
    let headers = merged(
        &opencode,
        &settings(true),
        Some("opencode-session"),
        &[Some(configured)],
    )
    .unwrap();
    assert_eq!(
        headers.get("x-opencode-session"),
        Some(&Some(JsString::from("configured-session".to_owned())))
    );
    assert_eq!(
        headers.get("x-opencode-client"),
        Some(&Some(JsString::from("configured-client".to_owned())))
    );
}

#[test]
fn session_headers_are_limited_to_opencode_providers_and_hosts() {
    let anthropic = model("anthropic", "https://api.anthropic.com", "claude");
    assert_eq!(merged(&anthropic, &settings(true), Some("session"), &[]), None);
    let opencode = model("opencode", "https://opencode.ai/zen/v1", "opencode-model");
    assert_eq!(merged(&opencode, &settings(true), Some(""), &[]), None);

    let custom = model("custom", "https://opencode.ai/zen/v1", "custom-model");
    let headers = merged(&custom, &settings(true), Some("session"), &[]).unwrap();
    assert_eq!(
        headers.get("x-opencode-session"),
        Some(&Some(JsString::from("session".to_owned())))
    );

    let no_session = model("opencode", "https://opencode.ai/zen/v1", "opencode-model");
    assert_eq!(merged(&no_session, &settings(true), None, &[]), None);
}
