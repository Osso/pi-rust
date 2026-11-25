//! Port of `packages/ai/src/utils/node-http-proxy.ts`.
//!
//! The selection rules mirror the TypeScript implementation. [`proxy_fetch`]
//! applies them to the crate's default reqwest client as a [`Fetch`] wrapper.

use std::sync::Arc;

use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, stringify_lossless};
use pi_js_compat::number::parse_int;
use pi_js_compat::string::is_js_whitespace_unit;
use url::Url;

use crate::http::send_reqwest;
use crate::request::{BoxFuture, CallbackError, Fetch, HttpRequest, HttpResponse};
use crate::types::ProviderEnv;

pub const UNSUPPORTED_PROXY_PROTOCOL_MESSAGE: &str =
    "Unsupported proxy protocol. SOCKS and PAC proxy URLs are not supported; use an HTTP or HTTPS proxy URL.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyError {
    InvalidProxyUrl { proxy: JsString, message: String },
    UnsupportedProxyProtocol { protocol: String },
}

impl std::fmt::Display for ProxyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidProxyUrl { proxy, message } => {
                let quoted = stringify_lossless(&JsValue::String(proxy.clone()));
                write!(formatter, "Invalid proxy URL {quoted}: {message}")
            }
            Self::UnsupportedProxyProtocol { protocol } => {
                write!(formatter, "{UNSUPPORTED_PROXY_PROTOCOL_MESSAGE} Got {protocol}")
            }
        }
    }
}

impl std::error::Error for ProxyError {}

/// `resolveHttpProxyUrlForTarget()` against the process environment.
pub fn resolve_http_proxy_url_for_target(
    target_url: &str,
    env: Option<&ProviderEnv>,
) -> Result<Option<Url>, ProxyError> {
    resolve_http_proxy_url_for_target_with(target_url, env, pi_js_compat::process_env::get)
}

/// Testable [`resolve_http_proxy_url_for_target`] with an injected process
/// environment.
pub fn resolve_http_proxy_url_for_target_with(
    target_url: &str,
    env: Option<&ProviderEnv>,
    process_env: impl Fn(&str) -> Option<String>,
) -> Result<Option<Url>, ProxyError> {
    let Some(proxy) = get_proxy_for_url(target_url, env, &process_env) else {
        return Ok(None);
    };
    // `new URL()` takes a USVString: unpaired surrogates become U+FFFD.
    let proxy_url = Url::parse(&encode_node_utf8(&proxy)).map_err(|error| ProxyError::InvalidProxyUrl {
        proxy: proxy.clone(),
        message: error.to_string(),
    })?;
    if !matches!(proxy_url.scheme(), "http" | "https") {
        return Err(ProxyError::UnsupportedProxyProtocol {
            protocol: format!("{}:", proxy_url.scheme()),
        });
    }
    Ok(Some(proxy_url))
}

/// A [`Fetch`] implementation that selects an HTTP(S) proxy per target URL.
pub struct ProxyFetch {
    env: Option<ProviderEnv>,
}

/// `Fetch` wrapper applying `HTTP(S)_PROXY`/`NO_PROXY` selection.
pub fn proxy_fetch(env: Option<ProviderEnv>) -> Arc<dyn Fetch> {
    Arc::new(ProxyFetch { env })
}

impl Fetch for ProxyFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        Box::pin(async move {
            let proxy = resolve_http_proxy_url_for_target(&request.url, self.env.as_ref())
                .map_err(|error| CallbackError::new(error.to_string()))?;
            send_reqwest(request, signal, proxy.as_ref()).await
        })
    }
}

fn get_proxy_for_url(
    target_url: &str,
    env: Option<&ProviderEnv>,
    process_env: &impl Fn(&str) -> Option<String>,
) -> Option<JsString> {
    let parsed = Url::parse(target_url).ok()?;
    let protocol = parsed.scheme().to_owned();
    let (hostname, port) = target_host_and_port(&parsed)?;
    if !should_proxy_hostname(&hostname, port, env, process_env) {
        return None;
    }

    let mut proxy = get_proxy_env(&format!("{protocol}_proxy"), env, process_env);
    if proxy.is_empty() {
        proxy = get_proxy_env("all_proxy", env, process_env);
    }
    if proxy.is_empty() {
        return None;
    }
    if !proxy.contains("://") {
        proxy = JsString::from(format!("{protocol}://")) + proxy;
    }
    Some(proxy)
}

fn target_host_and_port(parsed: &Url) -> Option<(String, f64)> {
    let hostname = parsed.host()?.to_string();
    let port = parsed
        .port()
        .map(f64::from)
        .or_else(|| default_proxy_port(parsed.scheme()))
        .unwrap_or(0.0);
    Some((hostname, port))
}

fn default_proxy_port(protocol: &str) -> Option<f64> {
    match protocol {
        "ftp" => Some(21.0),
        "gopher" => Some(70.0),
        "http" | "ws" => Some(80.0),
        "https" | "wss" => Some(443.0),
        _ => None,
    }
}

fn should_proxy_hostname(
    hostname: &str,
    port: f64,
    env: Option<&ProviderEnv>,
    process_env: &impl Fn(&str) -> Option<String>,
) -> bool {
    let no_proxy = get_proxy_env("no_proxy", env, process_env).to_lowercase();
    if no_proxy.is_empty() {
        return true;
    }
    if no_proxy == "*" {
        return false;
    }

    let normalized_target_host = strip_brackets(&JsString::from(hostname).to_lowercase());
    no_proxy
        .units()
        .split(|unit| *unit == u16::from(b',') || is_js_whitespace_unit(*unit))
        .map(|entry| JsString::from_utf16(entry.to_vec()))
        .all(|entry| {
            parse_no_proxy_entry(&entry)
                .is_none_or(|parsed| !no_proxy_entry_matches(&parsed, &normalized_target_host, port))
        })
}

struct NoProxyEntry {
    host: JsString,
    port: f64,
}

fn strip_brackets(host: &JsString) -> JsString {
    if host.starts_with("[") && host.ends_with("]") {
        host.slice(1, host.len().saturating_sub(1))
    } else {
        host.clone()
    }
}

fn parse_no_proxy_entry(entry: &JsString) -> Option<NoProxyEntry> {
    let trimmed = entry.trim().to_lowercase();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.starts_with("[")
        && let Some(closing_bracket) = trimmed.find("]")
    {
        let host = trimmed.slice(1, closing_bracket);
        let rest = trimmed.slice(closing_bracket + 1, trimmed.len());
        let port = if rest.starts_with(":") {
            let port = parse_int(rest.slice(1, rest.len()).units(), 10);
            if port.is_nan() { 0.0 } else { port }
        } else {
            0.0
        };
        return Some(NoProxyEntry { host, port });
    }

    let colon_count = trimmed.units().iter().filter(|unit| **unit == u16::from(b':')).count();
    if colon_count > 1 {
        return Some(NoProxyEntry {
            host: trimmed,
            port: 0.0,
        });
    }

    if colon_count == 1
        && let Some(colon_index) = trimmed.find(":")
    {
        let host = trimmed.slice(0, colon_index);
        let port = parse_int(trimmed.slice(colon_index + 1, trimmed.len()).units(), 10);
        if !port.is_nan() {
            return Some(NoProxyEntry { host, port });
        }
    }

    Some(NoProxyEntry {
        host: trimmed,
        port: 0.0,
    })
}

fn no_proxy_entry_matches(entry: &NoProxyEntry, target_host: &JsString, port: f64) -> bool {
    if entry.port != 0.0 && entry.port != port {
        return false;
    }

    let mut domain = strip_brackets(&entry.host);
    if domain.starts_with("*.") {
        domain = domain.slice(2, domain.len());
    } else if domain.starts_with(".") || domain.starts_with("*") {
        domain = domain.slice(1, domain.len());
    }

    !domain.is_empty() && (target_host == &domain || target_host.ends_with(JsString::from(".") + &domain))
}

fn get_proxy_env(key: &str, env: Option<&ProviderEnv>, process_env: &impl Fn(&str) -> Option<String>) -> JsString {
    let lowercase = key.to_ascii_lowercase();
    let uppercase = key.to_ascii_uppercase();
    let scoped = |name: &str| {
        env.and_then(|env| env.get(name))
            .filter(|value| !value.is_empty())
            .cloned()
    };
    let process = |name: &str| process_env(name).filter(|value| !value.is_empty()).map(JsString::from);

    scoped(&lowercase)
        .or_else(|| scoped(&uppercase))
        .or_else(|| process(&lowercase))
        .or_else(|| process(&uppercase))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv6_hosts_are_normalized_for_no_proxy_matching() {
        let parsed = Url::parse("https://[::1]:8443/path").expect("valid URL");
        assert_eq!(target_host_and_port(&parsed), Some(("[::1]".to_owned(), 8443.0)));
        assert_eq!(strip_brackets(&JsString::from("[::1]")), "::1");
    }
}
