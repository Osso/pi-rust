//! Codex HTTP and WebSocket headers, URLs and account-id extraction.

use super::*;

pub(super) type CodexHeaders = IndexMap<String, Vec<JsString>>;

fn convert_codex_header_pair(name: &str, value: &JsString) -> Result<(String, String), CodexStreamError> {
    let name = crate::request::header_value(&name.into())?;
    let value = crate::request::header_value(value)?;
    Ok((name, value))
}

fn normalize_codex_header_name(name: &str, method: &str) -> Result<String, CodexStreamError> {
    if HeaderName::from_bytes(name.as_bytes()).is_err() {
        return Err(CodexStreamError::Transport(
            format!("{method}: \"{name}\" is an invalid header name.").into(),
        ));
    }
    Ok(name.to_ascii_lowercase())
}

fn normalize_codex_header_value(value: &str, method: &str) -> Result<JsString, CodexStreamError> {
    let value = value.trim_matches([' ', '\t', '\r', '\n']);
    if value.contains(['\0', '\r', '\n']) {
        return Err(CodexStreamError::Transport(
            format!("{method}: \"{value}\" is an invalid header value.").into(),
        ));
    }
    Ok(value.into())
}

pub(super) fn set_header(
    headers: &mut CodexHeaders,
    name: &str,
    value: impl Into<JsString>,
) -> Result<(), CodexStreamError> {
    let (name, value) = convert_codex_header_pair(name, &value.into())?;
    let name = normalize_codex_header_name(&name, "Headers.set")?;
    let value = normalize_codex_header_value(&value, "Headers.set")?;
    headers.insert(name, vec![value]);
    Ok(())
}

fn delete_header(headers: &mut CodexHeaders, name: &str) -> Result<(), CodexStreamError> {
    let name = crate::request::header_value(&name.into())?;
    let name = normalize_codex_header_name(&name, "Headers.delete")?;
    headers.shift_remove(&name);
    Ok(())
}

fn apply_provider_headers(
    headers: &mut CodexHeaders,
    additional: Option<&crate::types::ProviderHeaders>,
) -> Result<(), CodexStreamError> {
    let record: JsObject = additional
        .into_iter()
        .flatten()
        .map(|(name, value)| {
            (
                name.as_str().into(),
                value.clone().map_or(JsValue::Null, JsValue::String),
            )
        })
        .collect();
    for (name, value) in js_json::object_entries_lossless(&record) {
        let name = name.to_utf8().expect("configured header names are scalar");
        match value.as_string() {
            None => delete_header(headers, &name)?,
            Some(value) => set_header(headers, &name, value.clone())?,
        }
    }
    Ok(())
}

fn build_initial_codex_headers(
    init_headers: Option<&IndexMap<String, JsString>>,
) -> Result<CodexHeaders, CodexStreamError> {
    let mut headers = IndexMap::new();
    set_header(&mut headers, "originator", "pi")?;
    set_header(&mut headers, "user-agent", codex_user_agent())?;

    let record: JsObject = init_headers
        .into_iter()
        .flatten()
        .map(|(name, value)| (name.as_str().into(), JsValue::String(value.clone())))
        .collect();
    // Convert the full caller record before applying Headers.set in Object.entries order.
    let initial = js_json::object_entries_lossless(&record)
        .into_iter()
        .map(|(name, value)| {
            let name = name.to_utf8().expect("configured header names are scalar");
            convert_codex_header_pair(&name, value.as_string().expect("initial header values are strings"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (name, value) in initial {
        set_header(&mut headers, &name, value)?;
    }
    Ok(headers)
}

fn build_base_codex_headers(
    init_headers: Option<&IndexMap<String, JsString>>,
    additional_headers: Option<&crate::types::ProviderHeaders>,
    account_id: &JsValue,
    token: &JsString,
) -> Result<CodexHeaders, CodexStreamError> {
    let mut headers = build_initial_codex_headers(init_headers)?;
    apply_provider_headers(&mut headers, additional_headers)?;
    set_header(
        &mut headers,
        "authorization",
        pi_js_compat::js_format!("Bearer {}", token),
    )?;
    let account_id = js_json::to_js_string(account_id).map_err(codex_conversion_error)?;
    set_header(&mut headers, "chatgpt-account-id", account_id)?;
    Ok(headers)
}

fn codex_user_agent() -> String {
    format!("pi ({} {}; {})", platform_name(), platform_release(), platform_arch())
}

fn platform_name() -> &'static str {
    std::env::consts::OS
}

fn platform_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

fn platform_release() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map_or_else(|_| std::env::consts::OS.to_owned(), |release| release.trim().to_owned())
}

pub(super) fn build_sse_headers(
    init_headers: Option<&IndexMap<String, JsString>>,
    additional_headers: Option<&crate::types::ProviderHeaders>,
    account_id: &JsValue,
    token: &JsString,
    session_id: Option<&JsString>,
) -> Result<CodexHeaders, CodexStreamError> {
    let mut headers = build_base_codex_headers(init_headers, additional_headers, account_id, token)?;
    set_header(&mut headers, "openai-beta", "responses=experimental")?;
    set_header(&mut headers, "accept", "text/event-stream")?;
    set_header(&mut headers, "content-type", "application/json")?;
    if let Some(session_id) = session_id.filter(|id| !id.is_empty()) {
        set_header(&mut headers, "session-id", session_id)?;
        set_header(&mut headers, "x-client-request-id", session_id)?;
    }
    Ok(headers)
}

pub(super) fn build_websocket_headers(
    init_headers: Option<&IndexMap<String, JsString>>,
    additional_headers: Option<&crate::types::ProviderHeaders>,
    account_id: &JsValue,
    token: &JsString,
    request_id: &JsString,
) -> Result<IndexMap<String, JsString>, CodexStreamError> {
    let mut headers = build_base_codex_headers(init_headers, additional_headers, account_id, token)?;
    delete_header(&mut headers, "accept")?;
    delete_header(&mut headers, "content-type")?;
    delete_header(&mut headers, "openai-beta")?;
    set_header(&mut headers, "openai-beta", OPENAI_BETA_RESPONSES_WEBSOCKETS)?;
    set_header(&mut headers, "x-client-request-id", request_id)?;
    set_header(&mut headers, "session-id", request_id)?;
    Ok(headers
        .into_iter()
        .map(|(name, values)| (name, values.last().expect("header has a value").clone()))
        .collect())
}

pub(super) fn resolve_codex_url(base_url: &JsString) -> JsString {
    let mut normalized = if base_url.trim().is_empty() {
        DEFAULT_CODEX_BASE_URL.into()
    } else {
        base_url.clone()
    };
    while normalized.ends_with('/') {
        normalized = normalized.slice(0, normalized.len() - 1);
    }
    if normalized.ends_with("/codex/responses") {
        normalized
    } else if normalized.ends_with("/codex") {
        normalized + "/responses"
    } else {
        normalized + "/codex/responses"
    }
}

pub(super) fn resolve_codex_websocket_url(base_url: &JsString) -> JsString {
    let url = resolve_codex_url(base_url);
    if let Some(rest) = url.strip_prefix("https://") {
        JsString::from("wss://") + rest
    } else if let Some(rest) = url.strip_prefix("http://") {
        JsString::from("ws://") + rest
    } else {
        url
    }
}

pub(super) fn extract_account_id(token: &JsString) -> Result<JsValue, CodexStreamError> {
    let failure = || CodexStreamError::Transport("Failed to extract accountId from token".to_owned().into());
    let parts: Vec<JsString> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(failure());
    }
    let payload = pi_js_compat::base64::atob(&parts[1]).map_err(|_| failure())?;
    // atob returns a Latin-1 JS string, not UTF-8-decoded JSON bytes.
    let payload: String = payload.into_iter().map(char::from).collect();
    let payload = js_json::parse_lossless(&payload).map_err(|_| failure())?;
    payload
        .get(JWT_CLAIM_PATH)
        .and_then(|claim| claim.get("chatgpt_account_id"))
        .filter(|account_id| js_json::is_truthy(account_id))
        .cloned()
        .ok_or_else(failure)
}
