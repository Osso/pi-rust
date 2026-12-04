//! Port of `packages/coding-agent/src/utils/changelog.ts`.

use std::path::Path;

use pi_js_compat::js_json::JsString;
use pi_js_compat::string::push_percent_encoded_byte;
use regex::Regex;

pub use crate::config::get_changelog_path;

const GITHUB_REPO: &str = "earendil-works/pi";
const CHANGELOG_LINK_BASE_PATH: &str = "packages/coding-agent";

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

struct LocalTarget {
    fragment: String,
    path_part: String,
    query: String,
}

fn split_local_target(target: &str) -> LocalTarget {
    let (before_hash, fragment) = match target.find('#') {
        Some(index) => (&target[..index], &target[index..]),
        None => (target, ""),
    };
    match before_hash.find('?') {
        Some(index) => LocalTarget {
            fragment: fragment.to_owned(),
            path_part: before_hash[..index].to_owned(),
            query: before_hash[index..].to_owned(),
        },
        None => LocalTarget {
            fragment: fragment.to_owned(),
            path_part: before_hash.to_owned(),
            query: String::new(),
        },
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

/// Replaces `needle` when it ends at a path separator or the end of the string
/// (the Rust regex crate has no look-ahead).
fn replace_path_segment(haystack: &str, needle: &str, replacement: &str) -> String {
    let mut result = String::new();
    let mut rest = haystack;
    while let Some(index) = rest.find(needle) {
        let after = index + needle.len();
        let boundary = rest[after..].is_empty() || rest[after..].starts_with('/');
        result.push_str(&rest[..index]);
        if boundary {
            result.push_str(replacement);
            rest = &rest[after..];
        } else {
            result.push_str(needle);
            rest = &rest[after..];
        }
    }
    result.push_str(rest);
    result
}

fn normalize_changelog_link_target(target: &str, tag: &str) -> String {
    let repo_url = format!("https://github.com/{GITHUB_REPO}");
    let canonical_target = rewrite_legacy_repo(target, &repo_url);
    let canonical_target = rewrite_agent_package_path(canonical_target, &repo_url);
    let canonical_target = pin_floating_ref(canonical_target, &repo_url, tag);
    if is_external_target(&canonical_target) {
        return canonical_target;
    }
    pin_local_target(&canonical_target, tag)
}

fn rewrite_legacy_repo(target: &str, repo_url: &str) -> String {
    for legacy_prefix in [
        "https://github.com/badlogic/pi-mono",
        "https://github.com/earendil-works/pi-mono",
    ] {
        if let Some(remainder) = target.strip_prefix(legacy_prefix)
            && (remainder.is_empty() || remainder.starts_with('/'))
        {
            return format!("{repo_url}{remainder}");
        }
    }
    target.to_owned()
}

fn rewrite_agent_package_path(target: String, repo_url: &str) -> String {
    let is_repository_url =
        target.starts_with(&format!("{repo_url}/blob/")) || target.starts_with(&format!("{repo_url}/tree/"));
    if !is_repository_url {
        return target;
    }
    replace_path_segment(&target, "/packages/agent", "/packages/agent-core")
}

fn pin_floating_ref(target: String, repo_url: &str, tag: &str) -> String {
    for route in ["blob", "tree"] {
        for branch in ["main", "master"] {
            let floating_ref_prefix = format!("{repo_url}/{route}/{branch}/");
            if let Some(remainder) = target.strip_prefix(&floating_ref_prefix) {
                return format!("{repo_url}/{route}/{tag}/{remainder}");
            }
        }
    }
    target
}

fn is_external_target(target: &str) -> bool {
    let scheme_regex = Regex::new(r"^[a-zA-Z][a-zA-Z0-9+.-]*:").expect("static regex");
    target.starts_with('#') || target.starts_with("//") || scheme_regex.is_match(target)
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
    let Some(repository_path) = resolve_repository_path(&path_part) else {
        return target.to_owned();
    };
    let route = if is_directory_target(&path_part, &repository_path) {
        "tree"
    } else {
        "blob"
    };
    format!(
        "https://github.com/{GITHUB_REPO}/{route}/{tag}/{}",
        encode_uri(&repository_path)
    ) + &query
        + &fragment
}

/// Rewrites inline changelog links to tag-pinned GitHub URLs.
pub fn normalize_changelog_links(markdown: &str, version: &str) -> String {
    normalize_changelog_links_for_entry(markdown, version)
}

/// Same as [`normalize_changelog_links`] for a parsed entry.
pub fn normalize_changelog_links_for_entry(markdown: &str, version: &str) -> String {
    let tag = normalize_tag(version);
    let link_regex = Regex::new(r"(!?\[[^\]\n]+\]\()([^\s)]+)((?:\s+[^)]*)?\))").expect("static regex");
    link_regex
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
    let Some(content) = read_changelog_file(changelog_path) else {
        return Vec::new();
    };
    let version_regex = Regex::new(r"##\s+\[?(\d+)\.(\d+)\.(\d+)\]?").expect("static regex");
    let mut entries = Vec::new();
    let mut current_lines: Vec<String> = Vec::new();
    let mut current_version: Option<(u64, u64, u64)> = None;

    for line in content.split('\n') {
        if line.starts_with("## ") {
            push_entry(&mut entries, current_version, &current_lines);
            match version_regex.captures(line) {
                Some(captures) => {
                    current_version = Some((
                        captures[1].parse().unwrap_or(0),
                        captures[2].parse().unwrap_or(0),
                        captures[3].parse().unwrap_or(0),
                    ));
                    current_lines = vec![line.to_owned()];
                }
                None => {
                    current_version = None;
                    current_lines.clear();
                }
            }
        } else if current_version.is_some() {
            current_lines.push(line.to_owned());
        }
    }

    push_entry(&mut entries, current_version, &current_lines);
    entries
}

fn read_changelog_file(changelog_path: &str) -> Option<String> {
    if !Path::new(changelog_path).exists() {
        return None;
    }
    // readFileSync(changelogPath, "utf-8")
    match std::fs::read(changelog_path) {
        Ok(content) => Some(String::from_utf8_lossy(&content).into_owned()),
        Err(error) => {
            // `${error}` of the Node readFileSync error.
            let message = pi_js_compat::node_fs::node_read_error(&error, &JsString::from(changelog_path));
            eprintln!("Warning: Could not parse changelog: Error: {}", message.to_utf8_lossy());
            None
        }
    }
}

fn push_entry(entries: &mut Vec<ChangelogEntry>, version: Option<(u64, u64, u64)>, lines: &[String]) {
    let Some((major, minor, patch)) = version else {
        return;
    };
    if lines.is_empty() {
        return;
    }
    entries.push(ChangelogEntry {
        major,
        minor,
        patch,
        content: lines.join("\n").trim().to_owned(),
    });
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
            .filter(|entry| compare_versions(entry, &last) > 0)
            .cloned()
            .collect(),
    )
}

fn parse_last_changelog_version(last_version: &JsString) -> Option<ChangelogEntry> {
    let trimmed = last_version.trim();
    let units = trimmed.units();
    let mut position = if units.first() == Some(&u16::from(b'v')) { 1 } else { 0 };
    let major = read_version_number(units, &mut position)?;
    expect_version_separator(units, &mut position)?;
    let minor = read_version_number(units, &mut position)?;
    expect_version_separator(units, &mut position)?;
    let patch = read_version_number(units, &mut position)?;
    Some(ChangelogEntry {
        major,
        minor,
        patch,
        content: String::new(),
    })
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
