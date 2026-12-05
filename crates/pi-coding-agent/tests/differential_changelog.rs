//! Differential proof for `utils/changelog.ts` plus focused parse tests.

use crate::shared_env_probe as env_probe;

use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use pi_coding_agent::utils::changelog::{ChangelogEntry, get_new_entries, parse_changelog};
use pi_js_compat::js_json::JsString;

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
