//! Differential proof for `utils/changelog.ts` plus focused parse tests.

use crate::shared_env_probe as env_probe;
use crate::shared_oracle as oracle;

use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use pi_coding_agent::utils::changelog::{
    ChangelogEntry, compare_versions, get_new_entries, normalize_changelog_links, parse_changelog,
};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};

use oracle::TsOracle;

fn temp_dir() -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pi-changelog-{}-{unique}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn entry(major: u64, minor: u64, patch: u64, content: &str) -> ChangelogEntry {
    ChangelogEntry {
        major,
        minor,
        patch,
        content: content.to_owned(),
    }
}

fn entry_json(entry: &ChangelogEntry) -> Value {
    json!({"major": entry.major, "minor": entry.minor, "patch": entry.patch, "content": entry.content})
}

const LINK_CASES: [&str; 16] = [
    "[Examples](docs\\v1.0\\)",
    "[Project Trust](README.md#project-trust)\n[Extensions](docs/extensions.md#project_trust)\n[Examples](examples/extensions/)\n[Root README](../../README.md#supply-chain-hardening)",
    "[#5167](https://github.com/earendil-works/pi-mono/pull/5167)\n[#4163](https://github.com/badlogic/pi-mono/issues/4163)\n[Agent README](https://github.com/badlogic/pi-mono/blob/main/packages/agent/README.md)\n[External](https://example.com/docs)\n[Local anchor](#settings)",
    "[Master](https://github.com/earendil-works/pi/tree/master/packages/coding-agent/docs)",
    "[Fixture](https://github.com/badlogic/pi-mono/blob/main/packages/agent-tools/packages/agent/test/packages/agent/README.md?raw=1#L2)",
    "[External repo](https://github.com/other/repo/blob/main/README.md)",
    "[No link](plain text) and [empty]()",
    "[Relative up](../../../../README.md)",
    "[Query](docs/a.md?plain=1#L10)",
    "[Absolute](/packages/coding-agent/src/config.ts)",
    "[Directory](docs/)",
    "[Extensionless](docs)",
    "[Spaces](docs/my file.md)",
    "[Title](docs/readme.md\u{feff}\"Release notes\") and [NEL](docs/a\u{85}b.md)",
    "[Unicode](docs/é.md) and [image ![alt](img/a.png)](docs/x.md)",
    "[URI punctuation](docs/~!$&'+,;=:@[%2f]-😀.md?raw=%20#x)",
];

#[test]
fn changelog_links_parse_and_compare_match_the_pinned_typescript_module() {
    let dir = temp_dir();
    let mut oracle = TsOracle::spawn("changelog-oracle.ts", "packages/coding-agent/src/utils/changelog.ts");

    for (index, markdown) in LINK_CASES.iter().enumerate() {
        for version in ["0.79.0", "v1.2.3"] {
            let response = oracle.request(&json!({
                "id": index,
                "op": "links",
                "markdown": markdown,
                "version": version,
            }));
            assert_eq!(response["ok"], true, "{response}");
            assert_eq!(
                json!(normalize_changelog_links(markdown, version)),
                response["output"]["markdown"],
                "link case {index} at {version}: {markdown}"
            );
        }
    }

    let changelog = [
        "# Changelog",
        "",
        "## [0.79.0] - 2026-01-02",
        "",
        "- Added trust",
        "",
        "## 0.78.1",
        "Fixed bug",
        "## Unreleased",
        "ignored",
        "## 0.78.0",
        "Older",
        "",
    ]
    .join("\n");
    let path = dir.join("CHANGELOG.md");
    fs::write(&path, &changelog).unwrap();
    let response = oracle.request(&json!({"id": 90, "op": "parse", "path": path}));
    assert_eq!(response["ok"], true, "{response}");
    let entries = parse_changelog(&path.display().to_string());
    let entries_json: Vec<Value> = entries.iter().map(entry_json).collect();
    assert_eq!(json!(entries_json), response["output"]["entries"]);

    let missing = dir.join("missing.md");
    let response = oracle.request(&json!({"id": 91, "op": "parse", "path": missing}));
    assert_eq!(response["output"]["entries"], json!([]));
    assert!(parse_changelog(&missing.display().to_string()).is_empty());

    let comparisons = [
        (entry(0, 79, 0, ""), entry(0, 78, 9, "")),
        (entry(1, 0, 0, ""), entry(1, 0, 0, "")),
        (entry(0, 1, 0, ""), entry(0, 2, 0, "")),
    ];
    for (index, (left, right)) in comparisons.iter().enumerate() {
        let response = oracle.request(&json!({
            "id": 100 + index,
            "op": "compare",
            "left": entry_json(left),
            "right": entry_json(right),
        }));
        assert_eq!(
            json!(compare_versions(left, right).signum()),
            response["output"]["comparison"],
            "comparison {index}"
        );
    }

    let all = vec![entry(0, 79, 0, "new"), entry(0, 78, 5, "mid"), entry(0, 78, 0, "old")];
    for (index, last_version) in [
        "0.78.5",
        "0.79.0",
        "0.77",
        "garbage",
        "0.78.5-20261020.7",
        "0.78.5+build.3",
        "0.78.4-beta.1",
        "0.78",
    ]
    .iter()
    .enumerate()
    {
        let response = oracle.request(&json!({
            "id": 200 + index,
            "op": "new-entries",
            "entries": all.iter().map(entry_json).collect::<Vec<_>>(),
            "lastVersion": last_version,
        }));
        let actual = get_new_entries(&all, &JsString::from(*last_version))
            .map(|entries| json!(entries.iter().map(entry_json).collect::<Vec<_>>()))
            .unwrap_or(Value::Null);
        assert_eq!(
            actual,
            response["output"].get("entries").cloned().unwrap_or(Value::Null),
            "new entries from {last_version}"
        );
    }
}

#[test]
fn packaged_changelog_entries_match_the_pinned_typescript_module() {
    let path = oracle::read_source_lock()
        .worktree
        .join("packages/coding-agent/CHANGELOG.md");
    let mut oracle = TsOracle::spawn("changelog-oracle.ts", "packages/coding-agent/src/utils/changelog.ts");
    let response = oracle.request(&json!({"id": 1, "op": "parse", "path": path}));
    let expected = response["output"]["entries"]
        .as_array()
        .expect("frozen release entries");
    assert!(!expected.is_empty(), "the packaged changelog must contain releases");
    let entries = parse_changelog(path.to_str().unwrap());
    assert_eq!(entries.len(), expected.len());
    for (entry, expected) in entries.iter().zip(expected) {
        let version = format!("{}.{}.{}", entry.major, entry.minor, entry.patch);
        assert_eq!(entry_json(entry), *expected, "parsed release {version}");
        let links =
            oracle.request(&json!({"id": version, "op": "links", "markdown": entry.content, "version": version}));
        assert_eq!(
            normalize_changelog_links(&entry.content, &version),
            links["output"]["markdown"].as_str().expect("normalized release notes"),
            "normalized release {version}"
        );
    }
}

#[test]
fn parse_changelog_reads_sections_and_ignores_unversioned_headers() {
    let dir = temp_dir();
    let path = dir.join("CHANGELOG.md");
    fs::write(
        &path,
        "## [1.2.3] - date\nline one\nline two\n\n## Not a version\nignored\n## 1.2.2\nlast\n",
    )
    .unwrap();
    let entries = parse_changelog(&path.display().to_string());
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0], entry(1, 2, 3, "## [1.2.3] - date\nline one\nline two"));
    assert_eq!(entries[1], entry(1, 2, 2, "## 1.2.2\nlast"));
    assert_eq!(
        get_new_entries(&entries, &JsString::from("1.2.2")).map_or(0, |new_entries| new_entries.len()),
        1
    );
}

#[test]
fn changelog_keeps_crlf_but_uses_javascript_version_digits_and_trimming() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("CHANGELOG.md");
    fs::write(
        &path,
        concat!(
            "preamble\r\n## [2.0.0]\r\nfirst line\r\nsecond line\u{feff}\r\n",
            "## ١.٢.٣\r\nnot a release\r\n",
            "## note ## \u{feff}[1.0.0]\r\nlast line\u{0085}"
        ),
    )
    .unwrap();
    assert_eq!(
        parse_changelog(path.to_str().unwrap()),
        vec![
            entry(2, 0, 0, "## [2.0.0]\r\nfirst line\r\nsecond line"),
            entry(1, 0, 0, "## note ## \u{feff}[1.0.0]\r\nlast line\u{0085}"),
        ]
    );
}

#[test]
fn changelog_replaces_invalid_utf8_without_dropping_sections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("CHANGELOG.md");
    fs::write(
        &path,
        b"\xef\xbb\xbf## 2.0.0\nnot a heading\n## 1.2.3\nbefore\xe2\x82after\xff\n## 1.2.2\nretained\n",
    )
    .unwrap();
    let entries = parse_changelog(path.to_str().unwrap());
    let mut oracle = TsOracle::spawn("changelog-oracle.ts", "packages/coding-agent/src/utils/changelog.ts");
    let response = oracle.request(&json!({"id": 1, "op": "parse", "path": path}));
    assert_eq!(
        json!(entries.iter().map(entry_json).collect::<Vec<_>>()),
        response["output"]["entries"]
    );
    assert_eq!(
        entries,
        vec![
            entry(1, 2, 3, "## 1.2.3\nbefore\u{fffd}after\u{fffd}"),
            entry(1, 2, 2, "## 1.2.2\nretained")
        ]
    );
}

/// The source regex captures the numeric prefix before an opaque trailing unit.
#[test]
fn unpaired_suffix_does_not_change_the_leading_version() {
    let all = vec![entry(0, 79, 0, "new"), entry(0, 78, 5, "mid")];
    let last_version = JsString::from("0.78.") + JsString::from_utf16(vec![u16::from(b'5'), 0xD800]);
    let contents: Vec<String> = get_new_entries(&all, &last_version)
        .expect("the leading version is valid")
        .into_iter()
        .map(|entry| entry.content)
        .collect();
    assert_eq!(contents, vec!["new".to_owned()]);
}

/// Frozen `console.error(`Warning: Could not parse changelog: ${error}`)` prints the Node error.
#[test]
fn unreadable_changelog_warns_with_the_node_read_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir();
    let path = dir.join("CHANGELOG.md");
    fs::write(&path, "## 1.0.0\nInitial\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&path).is_ok() {
        return; // running as root: the file stays readable
    }
    let output = env_probe::run_probe(
        "differential_changelog::unreadable_changelog_probe_child",
        &[("PI_TEST_CHANGELOG", path.clone().into_os_string())],
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(&format!(
            "Warning: Could not parse changelog: Error: EACCES: permission denied, open '{}'\n",
            path.display()
        )),
        "{stderr:?}"
    );
}

#[test]
#[ignore = "child process probe"]
fn unreadable_changelog_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    let path = std::env::var("PI_TEST_CHANGELOG").unwrap();
    assert!(parse_changelog(&path).is_empty());
}
