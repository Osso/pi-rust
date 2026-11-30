//! EnvHttpProxyAgent selection: proxy URLs are captured at configuration;
//! NO_PROXY is read again for each dispatch.

use pi_js_compat::process_env;
use url::Url;

fn read_proxy_url(lowercase: &str, uppercase: &str) -> Result<Option<Url>, String> {
    process_env::get(lowercase)
        .or_else(|| process_env::get(uppercase))
        .filter(|value| !value.is_empty())
        .map(|value| Url::parse(&value).map_err(|error| error.to_string()))
        .transpose()
}

pub(super) fn capture_environment_proxy() -> Result<reqwest::Proxy, String> {
    let http = read_proxy_url("http_proxy", "HTTP_PROXY")?;
    let https = read_proxy_url("https_proxy", "HTTPS_PROXY")?.or_else(|| http.clone());
    Ok(reqwest::Proxy::custom(move |target| {
        if bypass_environment_proxy(target) {
            return None;
        }
        if target.scheme() == "https" {
            https.clone()
        } else {
            http.clone()
        }
    }))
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
    use super::no_proxy_bypasses;
    use url::Url;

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
