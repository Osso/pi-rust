use std::sync::LazyLock;

use pi_js_compat::{
    js_format,
    js_json::{JsString, JsValue, encode_node_utf8, parse_lossless},
    js_regex::JsRegex,
    node_os::homedir,
};

use super::{ExtensionApi, Kind, PromptMatch};
use crate::utils::paths::node_resolve;

#[derive(Default)]
pub(super) struct Metadata {
    pub title: Option<JsString>,
    pub detail: Option<JsString>,
    pub display_url: Option<JsString>,
}

fn field(json: &JsValue, key: &str) -> Option<JsString> {
    json.get(key)?.as_string().cloned()
}

fn trimmed(value: JsString) -> Option<JsString> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

fn author_detail(author: &JsValue) -> Option<JsString> {
    let name = field(author, "name").and_then(trimmed);
    let login = field(author, "login").and_then(trimmed);
    match (name, login) {
        (Some(name), Some(login)) => Some(js_format!("{} (@{})", name, login)),
        (None, Some(login)) => Some(js_format!("@{}", login)),
        (name, None) => name,
    }
}

async fn fetch_json(pi: &ExtensionApi, args: Vec<String>) -> Option<JsValue> {
    let result = pi.exec("gh".into(), args, None).await.ok()?;
    if result.code != 0 {
        return None;
    }
    parse_lossless(result.stdout).ok()
}

pub(super) async fn fetch(pi: &ExtensionApi, cwd: &JsString, prompt: &PromptMatch) -> Metadata {
    let command = match prompt.kind {
        Kind::Pr => "pr",
        Kind::Issue => "issue",
        Kind::Advisory => return fetch_advisory(pi, cwd, &prompt.target).await,
    };
    let args = vec![
        command.into(),
        "view".into(),
        encode_node_utf8(&prompt.target),
        "--json".into(),
        "title,author".into(),
    ];
    let Some(json) = fetch_json(pi, args).await else {
        return Metadata::default();
    };
    Metadata {
        title: field(&json, "title"),
        detail: field(&json, "detail").or_else(|| json.get("author").and_then(author_detail)),
        display_url: field(&json, "displayUrl"),
    }
}

struct AdvisoryRef {
    url: JsString,
    endpoint: JsString,
}

fn parse_advisory(value: &JsString) -> Option<AdvisoryRef> {
    static PATTERN: LazyLock<JsRegex> = LazyLock::new(|| {
        JsRegex::with_flags(
            r"^https://github\.com/([^/]+)/([^/]+)/security/advisories/(GHSA-[A-Za-z0-9-]+)(?:[/?#].*)?$",
            "i",
        )
        .expect("literal advisory URL pattern")
    });
    let captures = PATTERN.captures(value)?;
    let owner = captures.get(1)?.text();
    let repo = captures.get(2)?.text();
    let id = captures.get(3)?.text();
    Some(AdvisoryRef {
        url: js_format!("https://github.com/{}/{}/security/advisories/{}", &owner, &repo, &id),
        endpoint: js_format!("repos/{}/{}/security-advisories/{}", owner, repo, id),
    })
}

fn draft_path(cwd: &JsString, target: &JsString) -> Option<JsString> {
    if target == "~" {
        return homedir().ok();
    }
    if let Some(tail) = target.strip_prefix("~/") {
        return node_resolve(homedir().ok()?, tail).ok();
    }
    node_resolve(cwd, target).ok()
}

fn unquote(value: &JsString) -> JsString {
    let value = value.trim();
    if ["\"", "'"].iter().any(|q| value.starts_with(*q) && value.ends_with(*q)) {
        return value.slice(1, value.len().saturating_sub(1));
    }
    value
}

async fn read_draft(cwd: &JsString, target: &JsString) -> Option<AdvisoryRef> {
    static FRONTMATTER: LazyLock<JsRegex> =
        LazyLock::new(|| JsRegex::new(r"^---\r?\n([\s\S]*?)\r?\n---").expect("literal frontmatter pattern"));
    static URL: LazyLock<JsRegex> =
        LazyLock::new(|| JsRegex::with_flags(r"^advisory_url:\s*(.+)$", "m").expect("literal draft field pattern"));
    let path = draft_path(cwd, target)?;
    let bytes = tokio::fs::read(encode_node_utf8(&path)).await.ok()?;
    let content = JsString::from(String::from_utf8_lossy(&bytes).as_ref());
    let body = FRONTMATTER
        .captures(&content)
        .and_then(|c| c.get(1))
        .map_or(content, |m| m.text());
    parse_advisory(&unquote(&URL.captures(body)?.get(1)?.text()))
}

async fn fetch_advisory(pi: &ExtensionApi, cwd: &JsString, target: &JsString) -> Metadata {
    let reference = match parse_advisory(target) {
        Some(url) => Some(url),
        None => read_draft(cwd, target).await,
    };
    let Some(reference) = reference else {
        return Metadata::default();
    };
    let json = fetch_json(pi, vec!["api".into(), encode_node_utf8(&reference.endpoint)]).await;
    let property = |key| json.as_ref().and_then(|data| field(data, key));
    let parts = ["ghsa_id", "cve_id", "severity", "state"]
        .into_iter()
        .filter_map(property)
        .filter_map(trimmed);
    let detail = JsString::join(parts, " · ");
    Metadata {
        title: property("summary"),
        detail: (!detail.is_empty()).then_some(detail),
        display_url: property("html_url").or(Some(reference.url)),
    }
}
