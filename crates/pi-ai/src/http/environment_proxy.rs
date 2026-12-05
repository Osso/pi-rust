//! EnvHttpProxyAgent selection: proxy URLs are captured at configuration;
//! NO_PROXY is read again for each dispatch.

use pi_js_compat::process_env;
use url::Url;

fn read_proxy_url(lowercase: &str, uppercase: &str) -> Result<Option<Url>, String> {
    proxy_url(process_env::get(lowercase), process_env::get(uppercase))
}

/// Undici 8.12.4 `process.env.x_proxy ?? process.env.X_PROXY`: a set lowercase value wins even
/// when empty, and an empty value means no proxy.
fn proxy_url(lowercase: Option<String>, uppercase: Option<String>) -> Result<Option<Url>, String> {
    lowercase
        .or(uppercase)
        .filter(|value| !value.is_empty())
        .map(|value| Url::parse(&value).map_err(|error| error.to_string()))
        .transpose()
}

pub(super) fn capture_environment_proxy() -> Result<reqwest::Proxy, String> {
    let http = read_proxy_url("http_proxy", "HTTP_PROXY")?;
    let https = read_proxy_url("https_proxy", "HTTPS_PROXY")?;
    Ok(reqwest::Proxy::custom(move |target| {
        if bypass_environment_proxy(target) {
            return None;
        }
        proxy_for_scheme(target, http.as_ref(), https.as_ref()).cloned()
    }))
}

/// HTTPS targets use the HTTPS proxy, falling back to the HTTP proxy; others use the HTTP proxy.
fn proxy_for_scheme<'a>(target: &Url, http: Option<&'a Url>, https: Option<&'a Url>) -> Option<&'a Url> {
    if target.scheme() == "https" {
        https.or(http)
    } else {
        http
    }
}

fn bypass_environment_proxy(target: &Url) -> bool {
    let no_proxy = process_env::get("no_proxy")
        .or_else(|| process_env::get("NO_PROXY"))
        .unwrap_or_default();
    no_proxy_bypasses(&no_proxy, target)
}

/// Undici `EnvHttpProxyAgent#getProxyAgentForUrl`: true when `no_proxy` excludes `target`.
fn no_proxy_bypasses(no_proxy: &str, target: &Url) -> bool {
    let mut hostname = target
        .host_str()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_lowercase();
    // A trailing dot only marks the fully qualified form of the same name.
    if hostname.len() > 1 && hostname.ends_with('.') {
        hostname.pop();
    }
    let port = u64::from(target.port_or_known_default().unwrap_or(0));
    no_proxy
        .split(|unit: char| unit == ',' || unit.is_whitespace() || unit == '\u{feff}')
        .filter(|entry| !entry.is_empty())
        .map(parse_no_proxy_entry)
        .any(|entry| entry.bypasses(&hostname, port))
}

/// Undici `#parseNoProxy` entry; port 0 means any port.
struct NoProxyEntry {
    hostname: String,
    port: u64,
    wildcard: bool,
}

impl NoProxyEntry {
    /// Undici `#shouldProxy` per-entry test, inverted.
    fn bypasses(&self, hostname: &str, port: u64) -> bool {
        if self.port != 0 && self.port != port {
            return false;
        }
        if self.hostname == "*" {
            return true;
        }
        // `*.example.com` matches subdomains only, never the apex.
        (!self.wildcard && hostname == self.hostname) || hostname.ends_with(&format!(".{}", self.hostname))
    }
}

fn parse_no_proxy_entry(entry: &str) -> NoProxyEntry {
    let (host, port) = split_host_port(entry);
    let host = host
        .strip_prefix("*.")
        .or_else(|| host.strip_prefix('.'))
        .unwrap_or(host);
    let host = match host.strip_suffix('.') {
        Some(stripped) if !stripped.is_empty() => stripped,
        _ => host,
    };
    NoProxyEntry {
        hostname: host.to_lowercase(),
        port,
        wildcard: entry.starts_with('*'),
    }
}

/// `[v6]:port`, `[v6]`, `host:port` (exactly one colon) or a bare host / IPv6 address.
fn split_host_port(entry: &str) -> (&str, u64) {
    if let Some(bracketed) = entry.strip_prefix('[')
        && let Some((host, port)) = bracketed.rsplit_once("]:")
        && !host.is_empty()
        && is_port(port)
    {
        return (host, parse_port(port));
    }
    let unbracketed = entry
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .filter(|host| !host.is_empty())
        .unwrap_or(entry);
    if unbracketed.matches(':').count() == 1
        && let Some((host, port)) = unbracketed.split_once(':')
        && !host.is_empty()
        && is_port(port)
    {
        return (host, parse_port(port));
    }
    (unbracketed, 0)
}

fn is_port(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `Number.parseInt` of a digit run; values beyond any port never match.
fn parse_port(digits: &str) -> u64 {
    digits.parse().unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::{no_proxy_bypasses, proxy_for_scheme, proxy_url};
    use url::Url;

    fn some(value: &str) -> Option<String> {
        Some(value.to_owned())
    }

    #[test]
    fn lowercase_proxy_variables_win_even_when_empty() {
        let url = |lowercase, uppercase| proxy_url(lowercase, uppercase).unwrap().map(String::from);
        assert_eq!(
            url(some("http://lower:1"), some("http://upper:2")),
            Some("http://lower:1/".into())
        );
        assert_eq!(url(None, some("http://upper:2")), Some("http://upper:2/".into()));
        assert_eq!(url(some(""), some("http://upper:2")), None);
        assert_eq!(url(None, None), None);
        assert!(proxy_url(some("not a url"), None).is_err());
    }

    #[test]
    fn https_targets_fall_back_to_the_http_proxy() {
        let http = Url::parse("http://http-proxy:1").unwrap();
        let https = Url::parse("http://https-proxy:2").unwrap();
        let secure = Url::parse("https://example.com/").unwrap();
        let plain = Url::parse("http://example.com/").unwrap();
        assert_eq!(proxy_for_scheme(&secure, Some(&http), Some(&https)), Some(&https));
        assert_eq!(proxy_for_scheme(&secure, Some(&http), None), Some(&http));
        assert_eq!(proxy_for_scheme(&plain, Some(&http), Some(&https)), Some(&http));
        assert_eq!(proxy_for_scheme(&plain, None, Some(&https)), None);
    }

    fn bypasses(no_proxy: &str, target: &str) -> bool {
        no_proxy_bypasses(no_proxy, &Url::parse(target).unwrap())
    }

    #[test]
    fn matches_pinned_undici_no_proxy_semantics() {
        // A bare `*` anywhere in the list bypasses every host.
        assert!(bypasses("localhost,*", "https://api.example.com/"));
        assert!(bypasses(" * ", "https://api.example.com/"));
        assert!(!bypasses("*:80", "https://api.example.com/"));
        // `*.example.com` matches subdomains only; `.example.com` and `example.com` include the apex.
        assert!(bypasses("*.example.com", "https://api.example.com/"));
        assert!(!bypasses("*.example.com", "https://example.com/"));
        assert!(bypasses(".example.com", "https://example.com/"));
        assert!(bypasses("example.com", "https://api.example.com/"));
        // Fully qualified names and entries with a trailing dot are the same name.
        assert!(bypasses("example.com", "https://example.com./"));
        assert!(bypasses("example.com.", "https://example.com/"));
        assert!(bypasses("[::1]:443", "https://[::1]/"));
        assert!(!bypasses("example.com:8443", "https://example.com/"));
        assert!(!bypasses("", "https://example.com/"));
    }
}
