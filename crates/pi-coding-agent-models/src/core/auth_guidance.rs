//! Port of `packages/coding-agent/src/core/auth-guidance.ts`.

use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;

const UNKNOWN_PROVIDER: &str = "unknown";

const PROVIDER_LOGIN_HELP: &str = "Use /login to log into a provider via OAuth or API key.";

pub fn format_no_models_available_message() -> JsString {
    js_format!("No models available. {}", PROVIDER_LOGIN_HELP)
}

pub fn format_no_model_selected_message() -> JsString {
    js_format!(
        "No model selected.\n\n{}\n\nThen use /model to select a model.",
        PROVIDER_LOGIN_HELP
    )
}

/// A pool authenticates through its members only, so name the pool and its member providers.
pub fn format_no_pool_member_api_key_message(pool: &str, providers: &[String]) -> JsString {
    js_format!(
        "No API key found for any member of pool {} ({}).\n\n{}",
        pool,
        providers.join(", "),
        PROVIDER_LOGIN_HELP
    )
}

pub fn format_no_api_key_found_message(provider: &str) -> JsString {
    let provider_display = if provider == UNKNOWN_PROVIDER {
        "the selected model"
    } else {
        provider
    };
    js_format!("No API key found for {}.\n\n{}", provider_display, PROVIDER_LOGIN_HELP)
}

/// The request-auth error when a provider that needs an Authorization header has no key.
pub fn no_api_key_for_request_message(provider: &str) -> JsString {
    js_format!("No API key found for \"{}\"", provider)
}

fn quoted_provider_after<'a>(message: &'a str, marker: &str) -> Option<&'a str> {
    let start = message.find(marker)? + marker.len();
    let rest = &message[start..];
    let end = rest.find('"')?;
    (!rest[..end].is_empty()).then_some(&rest[..end])
}

/// The provider of `format_no_api_key_found_message`: `No API key found for {provider}.\n\n…`.
fn provider_after<'a>(message: &'a str, marker: &str) -> Option<&'a str> {
    let (provider, _) = message.strip_prefix(marker)?.split_once(".\n\n")?;
    (!provider.is_empty()).then_some(provider)
}

fn login_provider_before<'a>(message: &'a str, marker: &str) -> Option<&'a str> {
    let start = message.find(marker)? + marker.len();
    let rest = &message[start..];
    let end = rest.find('\'')?;
    (!rest[..end].is_empty()).then_some(&rest[..end])
}

/// Provider that owns a runtime-owned login-required message, if any.
///
/// The builders in this module, [`crate::core::auth_storage`] and
/// `pi_ai::api::missing_api_key` own these exact forms; provider HTTP errors are
/// deliberately not matched.
pub fn login_required_provider(message: &JsString) -> Option<String> {
    let text = message.to_utf8().ok()?;
    if text.starts_with("No API key found for any member of pool ") {
        let start = text.find('(')? + 1;
        let rest = &text[start..];
        let members = &rest[..rest.find(')')?];
        return members
            .split(", ")
            .next()
            .filter(|provider| !provider.is_empty())
            .map(str::to_owned);
    }
    if let Some(quoted) = text.strip_prefix("No API key found for \"")
        && let Some(provider) = quoted.strip_suffix('"')
    {
        return (!provider.is_empty()).then(|| provider.to_owned());
    }
    if text.starts_with("No API key found for ") {
        let provider = provider_after(&text, "No API key found for ")?;
        return (provider != "the selected model").then(|| provider.to_owned());
    }
    if text.ends_with("to re-authenticate.") {
        if let Some(provider) = quoted_provider_after(&text, "Authentication failed for \"")
            && text.contains(&format!(
                ". Credentials may have expired or network is unavailable. Run '/login {provider}'"
            ))
        {
            return Some(provider.to_owned());
        }
        if let Some(provider) = login_provider_before(&text, "Run '/login ")
            && text.starts_with(&format!("Authentication failed for \"{provider}\": "))
        {
            return Some(provider.to_owned());
        }
    }
    pi_ai::api::missing_api_key::missing_api_key_provider(&text).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_required_provider_recognises_runtime_owned_forms() {
        let pool = format_no_pool_member_api_key_message("team", &["openai".into(), "anthropic".into()]);
        assert_eq!(login_required_provider(&pool), Some("openai".into()));

        let single = format_no_api_key_found_message("faux");
        assert_eq!(login_required_provider(&single), Some("faux".into()));
        let request = no_api_key_for_request_message("custom-provider");
        assert_eq!(login_required_provider(&request), Some("custom-provider".into()));
        let stream = pi_ai::api::missing_api_key::missing_api_key_message("authp").into();
        assert_eq!(login_required_provider(&stream), Some("authp".into()));
        let dotted = format_no_api_key_found_message("vertex.eu");
        assert_eq!(login_required_provider(&dotted), Some("vertex.eu".into()));

        let oauth = "Authentication failed for \"openai\". Credentials may have expired or network is unavailable. Run '/login openai' to re-authenticate.";
        assert_eq!(login_required_provider(&oauth.into()), Some("openai".into()));

        let refreshed = "Authentication failed for \"openai-responses\": token expired. Run '/login openai-responses' to re-authenticate.";
        assert_eq!(
            login_required_provider(&refreshed.into()),
            Some("openai-responses".into())
        );
    }

    #[test]
    fn login_required_provider_rejects_provider_errors_and_near_misses() {
        for message in [
            "HTTP 500: Internal Server Error",
            "HTTP 401: Unauthorized",
            "No API key found for the selected model.",
            "Authentication failed for \"openai\". Run '/login other' to re-authenticate.",
            "Authentication failed for \"openai\": token rejected.",
        ] {
            assert_eq!(login_required_provider(&message.into()), None, "{message}");
        }
    }
}
