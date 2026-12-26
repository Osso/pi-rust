use super::*;

fn has_header(headers: Option<&ProviderHeaders>, name: &str) -> bool {
    let Some(headers) = headers else {
        return false;
    };
    headers.iter().any(|(key, value)| {
        key.eq_ignore_ascii_case(name) && value.as_ref().is_some_and(|value| !js_trimmed_is_empty(value))
    })
}

pub(super) fn assert_request_auth(
    provider: &str,
    api_key: Option<&JsString>,
    headers: Option<&ProviderHeaders>,
) -> Result<(), pi_js_compat::js_json::JsString> {
    if api_key.is_some_and(|api_key| !api_key.is_empty()) {
        return Ok(());
    }
    if has_header(headers, "authorization")
        || has_header(headers, "x-api-key")
        || has_header(headers, "cf-aig-authorization")
    {
        return Ok(());
    }
    Err(crate::api::missing_api_key::missing_api_key_message(provider).into())
}

fn provider_headers(headers: &IndexMap<String, JsString>) -> ProviderHeaders {
    headers
        .iter()
        .map(|(name, value)| (name.clone(), Some(value.clone())))
        .collect()
}

fn merge_headers(sources: &[&ProviderHeaders]) -> ProviderHeaders {
    let mut merged = ProviderHeaders::new();
    for source in sources {
        for (name, value) in *source {
            merged.insert(name.clone(), value.clone());
        }
    }
    merged
}

fn beta_header(features: &[&str]) -> Option<JsString> {
    (!features.is_empty()).then(|| features.join(",").into())
}

pub(super) struct ClientHeaders {
    pub(super) headers: ProviderHeaders,
    pub(super) auth: Auth,
}

pub(super) fn create_client_headers(
    model: &Model,
    context: &Context,
    options: &StreamOptions,
    anthropic: &AnthropicOptions,
    api_key: Option<&JsString>,
    session_id: Option<&JsString>,
    extra_beta: Option<&'static str>,
) -> ClientHeaders {
    let is_oauth = api_key.is_some_and(is_oauth_token);
    let compat = anthropic_compat(model);
    let force_adaptive = raw_compat(model).is_true("forceAdaptiveThinking"); // frozen823
    let needs_interleaved_beta = anthropic.interleaved_thinking.unwrap_or(true) && !force_adaptive;
    let use_fine_grained =
        context.tools.as_ref().is_some_and(|tools| !tools.is_empty()) && !compat.supports_eager_tool_input_streaming;

    let mut beta_features = Vec::new();
    if use_fine_grained {
        beta_features.push(FINE_GRAINED_TOOL_STREAMING_BETA);
    }
    if needs_interleaved_beta {
        beta_features.push(INTERLEAVED_THINKING_BETA);
    }
    beta_features.extend(extra_beta);

    let empty_headers = ProviderHeaders::new();
    let options_headers = options.request.headers.as_ref().unwrap_or(&empty_headers);

    if is_oauth {
        let mut features = vec!["claude-code-20250219", "oauth-2025-04-20"];
        features.extend(beta_features);
        let mut base = ProviderHeaders::new();
        base.insert("accept".to_owned(), Some("application/json".into()));
        base.insert(
            "anthropic-dangerous-direct-browser-access".to_owned(),
            Some("true".into()),
        );
        base.insert("anthropic-beta".to_owned(), Some(features.join(",").into()));
        base.insert(
            "user-agent".to_owned(),
            Some(format!("claude-cli/{CLAUDE_CODE_VERSION}").into()),
        );
        base.insert("x-app".to_owned(), Some("cli".into()));
        let model_headers = model.headers.as_ref().map(provider_headers).unwrap_or_default();
        return ClientHeaders {
            headers: merge_headers(&[&base, &model_headers, options_headers]),
            auth: api_key.map_or(Auth::None, |api_key| Auth::Bearer(api_key.clone())),
        };
    }

    let mut base = ProviderHeaders::new();
    base.insert("accept".to_owned(), Some("application/json".into()));
    base.insert(
        "anthropic-dangerous-direct-browser-access".to_owned(),
        Some("true".into()),
    );
    if let Some(beta) = beta_header(&beta_features) {
        base.insert("anthropic-beta".to_owned(), Some(beta));
    }
    if let (Some(session_id), true) = (session_id, compat.send_session_affinity_headers) {
        base.insert("x-session-affinity".to_owned(), Some(session_id.clone()));
    }
    let model_headers = model.headers.as_ref().map(provider_headers).unwrap_or_default();
    ClientHeaders {
        headers: merge_headers(&[&base, &model_headers, options_headers]),
        auth: api_key.map_or(Auth::None, |api_key| Auth::ApiKey(api_key.clone())),
    }
}
