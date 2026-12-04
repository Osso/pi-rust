//! Port of `packages/coding-agent/src/utils/changelog.ts`.

use std::path::Path;
use std::sync::LazyLock;

use pi_js_compat::js_json::JsString;
use pi_js_compat::string::{push_percent_encoded_byte, trim_js_units};
use regex::Regex;

pub use crate::config::get_changelog_path;

const GITHUB_REPO_URL: &str = "https://github.com/earendil-works/pi";
const BLOB_ROUTE: &str = "/blob/";
const TREE_ROUTE: &str = "/tree/";
const CHANGELOG_LINK_BASE_PATH: &str = "packages/coding-agent";
// ECMAScript `\s` includes U+FEFF and excludes U+0085.
const JS_SPACE: &str = r"\p{Zs}\t-\r\u2028\u2029\uFEFF";

/// One `## x.y.z` section of `CHANGELOG.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogEntry {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub content: String,
}

fn normalize_tag(version: &str) -> String {
    if version.starts_with('v') {
        version.to_owned()
    } else {
        format!("v{version}")
    }
}

struct LocalTarget<'a> {
    fragment: &'a str,
    path_part: &'a str,
    query: &'a str,
}

fn split_local_target(target: &str) -> LocalTarget<'_> {
    let (before_hash, fragment) = match target.find('#') {
        Some(index) => target.split_at(index),
        None => (target, ""),
    };
    let (path_part, query) = match before_hash.find('?') {
        Some(index) => before_hash.split_at(index),
        None => (before_hash, ""),
    };
    LocalTarget {
        fragment,
        path_part,
        query,
    }
}

fn normalize_path_part(value: &str) -> String {
    value.replace('\\', "/")
}

/// `path.posix.normalize` for the relative repository paths used by changelog links.
fn posix_normalize(path: &str) -> String {
    let absolute = path.starts_with('/');
    let trailing_slash = path.len() > 1 && path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    let normalized = if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    };
    if trailing_slash && normalized != "/" && !normalized.ends_with('/') {
        return format!("{normalized}/");
    }
    normalized
}

fn resolve_repository_path(target_path: &str) -> Option<String> {
    let normalized_target = normalize_path_part(target_path);
    let joined = if let Some(stripped) = normalized_target.strip_prefix('/') {
        posix_normalize(stripped.trim_start_matches('/'))
    } else {
        posix_normalize(&format!("{CHANGELOG_LINK_BASE_PATH}/{normalized_target}"))
    };
    if joined == "." || joined == ".." || joined.starts_with("../") {
        return None;
    }
    Some(joined)
}

fn is_directory_target(original_path: &str, repository_path: &str) -> bool {
    if original_path.ends_with('/') {
        return true;
    }
    // Node `path.posix.basename` ignores trailing separators.
    let trimmed = repository_path.trim_end_matches('/');
    let basename = trimmed.rsplit('/').next().unwrap_or(trimmed);
    !basename.contains('.')
}

/// `encodeURI`: escapes everything except URI syntax and unreserved characters.
fn encode_uri(value: &str) -> String {
    const UNRESERVED: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'();/?:@&=+$,#";
    let mut encoded = String::new();
    for byte in value.bytes() {
        if UNRESERVED.contains(&byte) {
            encoded.push(byte as char);
        } else {
            push_percent_encoded_byte(&mut encoded, byte);
        }
    }
    encoded
}

fn normalize_changelog_link_target(target: &str, tag: &str) -> String {
    let canonical_target = rewrite_legacy_repo(target);
    let canonical_target = rewrite_agent_package_path(canonical_target);
    let canonical_target = pin_floating_ref(canonical_target, tag);
    if is_external_target(&canonical_target) {
        return canonical_target;
    }
    pin_local_target(&canonical_target, tag)
}

fn rewrite_legacy_repo(target: &str) -> String {
    for legacy_prefix in [
        "https://github.com/badlogic/pi-mono",
        "https://github.com/earendil-works/pi-mono",
    ] {
        if let Some(remainder) = target.strip_prefix(legacy_prefix)
            && (remainder.is_empty() || remainder.starts_with('/'))
        {
            return format!("{GITHUB_REPO_URL}{remainder}");
        }
    }
    target.to_owned()
}

fn rewrite_agent_package_path(mut target: String) -> String {
    let is_repository_url = target
        .strip_prefix(GITHUB_REPO_URL)
        .is_some_and(|path| path.starts_with(BLOB_ROUTE) || path.starts_with(TREE_ROUTE));
    if !is_repository_url {
        return target;
    }
    let segment_end = target
        .match_indices("/packages/agent")
        .map(|(i, part)| i + part.len())
        .find(|&end| target[end..].is_empty() || target[end..].starts_with('/'));
    if let Some(end) = segment_end {
        target.insert_str(end, "-core");
    }
    target
}

fn pin_floating_ref(target: String, tag: &str) -> String {
    let Some(path) = target.strip_prefix(GITHUB_REPO_URL) else {
        return target;
    };
    for route in [BLOB_ROUTE, TREE_ROUTE] {
        let Some(ref_path) = path.strip_prefix(route) else {
            continue;
        };
        if let Some(remainder) = ref_path
            .strip_prefix("main/")
            .or_else(|| ref_path.strip_prefix("master/"))
        {
            return format!("{GITHUB_REPO_URL}{route}{tag}/{remainder}");
        }
    }
    target
}

fn is_external_target(target: &str) -> bool {
    static URL_SCHEME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[a-zA-Z][a-zA-Z0-9+.-]*:").expect("valid URL scheme regex"));
    target.starts_with('#') || target.starts_with("//") || URL_SCHEME.is_match(target)
}

fn pin_local_target(target: &str, tag: &str) -> String {
    let LocalTarget {
        fragment,
        path_part,
        query,
    } = split_local_target(target);
    if path_part.is_empty() {
        return target.to_owned();
    }
    let Some(repository_path) = resolve_repository_path(path_part) else {
        return target.to_owned();
    };
    let route = if is_directory_target(path_part, &repository_path) {
        TREE_ROUTE
    } else {
        BLOB_ROUTE
    };
    format!(
        "{GITHUB_REPO_URL}{route}{tag}/{}{query}{fragment}",
        encode_uri(&repository_path)
    )
}

/// Rewrites inline changelog links to tag-pinned GitHub URLs.
pub fn normalize_changelog_links(markdown: &str, version: &str) -> String {
    normalize_changelog_links_for_entry(markdown, version)
}

/// Same as [`normalize_changelog_links`] for a parsed entry.
pub fn normalize_changelog_links_for_entry(markdown: &str, version: &str) -> String {
    let tag = normalize_tag(version);
    static INLINE_LINK: LazyLock<Regex> = LazyLock::new(|| {
        let pattern = format!(r"(!?\[[^\]\n]+\]\()([^{JS_SPACE})]+)((?:[{JS_SPACE}]+[^)]*)?\))");
        Regex::new(&pattern).expect("valid inline Markdown link regex")
    });
    INLINE_LINK
        .replace_all(markdown, |captures: &regex::Captures<'_>| {
            format!(
                "{}{}{}",
                &captures[1],
                normalize_changelog_link_target(&captures[2], &tag),
                &captures[3]
            )
        })
        .into_owned()
}

/// Parses `## x.y.z` entries from `CHANGELOG.md`.
pub fn parse_changelog(changelog_path: &str) -> Vec<ChangelogEntry> {
    let Some(bytes) = read_changelog_file(changelog_path) else {
        return Vec::new();
    };
    let content = String::from_utf8_lossy(&bytes);
    // Even an unversioned heading ends the preceding release.
    static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^## ").expect("valid heading regex"));
    let mut headings = HEADING.find_iter(&content).peekable();
    let mut entries = Vec::new();
    while let Some(heading) = headings.next() {
        let end = headings.peek().map_or(content.len(), |next| next.start());
        if let Some(entry) = parse_section(&content[heading.start()..end]) {
            entries.push(entry);
        }
    }
    entries
}

fn parse_section(section: &str) -> Option<ChangelogEntry> {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        let pattern = format!(r"##[{JS_SPACE}]+\[?([0-9]+)\.([0-9]+)\.([0-9]+)");
        Regex::new(&pattern).expect("valid version regex")
    });
    let heading = section.split_once('\n').map_or(section, |(line, _)| line);
    let captures = VERSION.captures(heading)?;
    Some(ChangelogEntry {
        major: captures[1].parse().unwrap_or(0),
        minor: captures[2].parse().unwrap_or(0),
        patch: captures[3].parse().unwrap_or(0),
        content: pi_js_compat::string::js_trim(section).to_owned(),
    })
}

fn read_changelog_file(changelog_path: &str) -> Option<Vec<u8>> {
    if !Path::new(changelog_path).exists() {
        return None;
    }
    // readFileSync(changelogPath, "utf-8")
    match std::fs::read(changelog_path) {
        Ok(bytes) => Some(bytes),
        Err(error) => {
            // `${error}` of the Node readFileSync error.
            let message = pi_js_compat::node_fs::node_read_error(&error, &JsString::from(changelog_path));
            eprintln!("Warning: Could not parse changelog: Error: {}", message.to_utf8_lossy());
            None
        }
    }
}

/// Orders entries by version.
pub fn compare_versions(left: &ChangelogEntry, right: &ChangelogEntry) -> i64 {
    if left.major != right.major {
        return left.major as i64 - right.major as i64;
    }
    if left.minor != right.minor {
        return left.minor as i64 - right.minor as i64;
    }
    left.patch as i64 - right.patch as i64
}

/// Entries newer than the leading `major.minor.patch`, or `None` when it is absent.
pub fn get_new_entries(entries: &[ChangelogEntry], last_version: &JsString) -> Option<Vec<ChangelogEntry>> {
    let last = parse_last_changelog_version(last_version)?;
    Some(
        entries
            .iter()
            .filter(|entry| (entry.major, entry.minor, entry.patch) > last)
            .cloned()
            .collect(),
    )
}

fn parse_last_changelog_version(last_version: &JsString) -> Option<(u64, u64, u64)> {
    let units = trim_js_units(last_version.units());
    let mut position = if units.first() == Some(&u16::from(b'v')) { 1 } else { 0 };
    let major = read_version_number(units, &mut position)?;
    expect_version_separator(units, &mut position)?;
    let minor = read_version_number(units, &mut position)?;
    expect_version_separator(units, &mut position)?;
    let patch = read_version_number(units, &mut position)?;
    Some((major, minor, patch))
}

fn read_version_number(units: &[u16], position: &mut usize) -> Option<u64> {
    let start = *position;
    let mut number = 0_u64;
    while let Some(unit) = units.get(*position).copied() {
        if !(u16::from(b'0')..=u16::from(b'9')).contains(&unit) {
            break;
        }
        number = number.checked_mul(10)?.checked_add(u64::from(unit - u16::from(b'0')))?;
        *position += 1;
    }
    (*position > start).then_some(number)
}

fn expect_version_separator(units: &[u16], position: &mut usize) -> Option<()> {
    if units.get(*position) != Some(&u16::from(b'.')) {
        return None;
    }
    *position += 1;
    Some(())
}
