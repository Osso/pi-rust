use std::fs;
use std::path::Path;

use pi_coding_agent::core::external_session_importer::{
    ExternalSessionImportOptions, import_external_session_alias, is_external_session_alias,
};
use pi_coding_agent::core::session_transcript::read_session_transcript_bytes;
use pi_js_compat::js_json::JsString;
use serde_json::json;
use tempfile::TempDir;

fn raw(path: &Path) -> JsString {
    JsString::from(path.to_str().expect("UTF-8 temp path"))
}

fn write_source(root: &Path, relative: &str, lines: &[&str]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, format!("{}\n", lines.join("\n"))).expect("write source");
}

fn options(home: &TempDir, sessions: &TempDir) -> ExternalSessionImportOptions {
    ExternalSessionImportOptions {
        home_dir: Some(raw(home.path())),
        session_dir: Some(raw(sessions.path())),
        fallback_cwd: Some("/fallback".into()),
    }
}

#[test]
fn claude_import_preserves_lone_surrogates_in_cwd_and_text() {
    let home = TempDir::new().expect("home");
    let sessions = TempDir::new().expect("sessions");
    write_source(
        home.path(),
        ".claude/projects/p/abc.jsonl",
        &[
            "not json",
            r#"{"sessionId":"abc","cwd":"/w\ud800","timestamp":"2026-01-02T03:04:05.000Z","message":{"role":"user","content":"\udc00hi"}}"#,
            r#"{"message":{"role":"assistant","content":[{"type":"output_text","text":"ok"},{"type":"image","text":"no"}]},"timestamp":"2026-01-02T03:04:06.000Z"}"#,
        ],
    );

    let imported = import_external_session_alias(&"claude/abc".into(), &options(&home, &sessions))
        .expect("import")
        .expect("found");

    assert_eq!(imported.id, "claude-abc");
    assert_eq!(
        imported.cwd.units(),
        JsString::from_utf16(vec![0x2f, 0x77, 0xd800]).units()
    );
    assert_eq!(imported.path, raw(&sessions.path().join("claude-abc.jsonl")));
    let written = fs::read_to_string(sessions.path().join("claude-abc.jsonl")).expect("written");
    let lines: Vec<&str> = written.trim_end().split('\n').collect();
    assert_eq!(lines.len(), 3, "{written}");
    assert!(lines[0].contains(r#""cwd":"/w\ud800""#), "{}", lines[0]);
    assert!(lines[1].contains(r#""text":"\udc00hi""#), "{}", lines[1]);
    assert!(
        lines[1].contains(r#""timestamp":"2026-01-02T03:04:05.000Z""#),
        "{}",
        lines[1]
    );
    assert!(lines[2].contains(r#""model":"imported-session""#), "{}", lines[2]);
    assert!(!lines[2].contains(r#""no""#), "{}", lines[2]);
}

#[test]
fn ambiguous_alias_prefix_selects_the_first_source_in_sorted_directory_order_like_node() {
    let home = TempDir::new().expect("home");
    let sessions = TempDir::new().expect("sessions");
    for suffix in ["h", "g", "f", "e", "d", "c", "b", "a"] {
        let id = format!("abc-{suffix}");
        let record = json!({
            "sessionId": id,
            "message": {"role": "user", "content": format!("prompt {suffix}")},
        });
        write_source(
            home.path(),
            &format!(".claude/projects/p/{id}.jsonl"),
            &[&record.to_string()],
        );
    }

    let imported = import_external_session_alias(&"claude/abc".into(), &options(&home, &sessions))
        .expect("import")
        .expect("found");

    assert_eq!(imported.id, "claude-abc-a");
}

#[test]
fn claude_import_omits_sidechain_records() {
    let home = TempDir::new().expect("home");
    let sessions = TempDir::new().expect("sessions");
    let session_id = "22222222-2222-4333-8444-555555555555";
    let record = |uuid: &str, role: &str, text: &str, is_sidechain: bool| {
        json!({
            "type": role,
            "uuid": uuid,
            "isSidechain": is_sidechain,
            "sessionId": session_id,
            "message": {"role": role, "content": [{"type": "text", "text": text}]},
        })
        .to_string()
    };
    let records = [
        record("u1", "user", "main prompt", false),
        record("s1", "user", "subagent task", true),
        record("s2", "assistant", "sidechain draft", true),
        record("a1", "assistant", "main answer", false),
    ];
    let lines = records.iter().map(String::as_str).collect::<Vec<_>>();
    let relative = format!(".claude/projects/-tmp-project/{session_id}.jsonl");
    write_source(home.path(), &relative, &lines);

    let alias = JsString::from(format!("claude/{session_id}"));
    let imported = import_external_session_alias(&alias, &options(&home, &sessions))
        .expect("import")
        .expect("found");
    let contents = String::from_utf8(read_session_transcript_bytes(imported.path).expect("read import"))
        .expect("transcript UTF-8");
    let mut texts = Vec::new();
    for line in contents.lines() {
        let entry: serde_json::Value = serde_json::from_str(line).expect("transcript JSON");
        let Some(blocks) = entry
            .get("message")
            .and_then(|message| message.get("content"))
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };
        texts.extend(
            blocks
                .iter()
                .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str).map(str::to_owned)),
        );
    }

    assert_eq!(texts, vec!["main prompt".to_owned(), "main answer".to_owned()]);
}

#[test]
fn codex_file_name_id_is_the_allowed_run_before_the_suffix() {
    let home = TempDir::new().expect("home");
    let sessions = TempDir::new().expect("sessions");
    write_source(
        home.path(),
        ".codex/sessions/2026/rollout x1-0193.jsonl",
        &[r#"{"type":"response_item","payload":{"type":"message","role":"user","content":"hello"}}"#],
    );

    let imported = import_external_session_alias(&"codex/x1".into(), &options(&home, &sessions))
        .expect("import")
        .expect("found");

    assert_eq!(imported.id, "codex-x1-0193");
    assert_eq!(imported.cwd, "/fallback");
}

#[test]
fn codex_rollout_filename_prefers_its_trailing_uuid_without_metadata_id() {
    let home = TempDir::new().expect("home");
    let sessions = TempDir::new().expect("sessions");
    let session_id = "a1b2c3d4-2222-4333-8444-555555555555";
    let relative = format!(".codex/sessions/2026/04/30/rollout-2026-04-30T22-46-58-{session_id}.jsonl");
    write_source(
        home.path(),
        &relative,
        &[
            r#"{"type":"session_meta","payload":{}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":"hello"}}"#,
        ],
    );

    let alias = JsString::from(format!("codex/{session_id}"));
    let imported = import_external_session_alias(&alias, &options(&home, &sessions))
        .expect("import")
        .expect("found");

    assert_eq!(imported.id, JsString::from(format!("codex-{session_id}")));
    assert_eq!(
        imported.path,
        raw(&sessions.path().join(format!("codex-{session_id}.jsonl")))
    );
    assert_eq!(imported.cwd, "/fallback");
}

#[test]
fn file_names_replace_each_disallowed_utf16_unit() {
    let home = TempDir::new().expect("home");
    let sessions = TempDir::new().expect("sessions");
    write_source(
        home.path(),
        ".claude/projects/p/x.jsonl",
        &[r#"{"sessionId":"x\ud83d\ude00","message":{"role":"user","content":"hi"}}"#],
    );

    let imported = import_external_session_alias(&"claude/x".into(), &options(&home, &sessions))
        .expect("import")
        .expect("found");

    assert_eq!(imported.path, raw(&sessions.path().join("claude-x--.jsonl")));
}

#[test]
fn null_lines_and_invalid_timestamps_throw_like_the_source() {
    let home = TempDir::new().expect("home");
    let sessions = TempDir::new().expect("sessions");
    write_source(home.path(), ".claude/projects/p/n.jsonl", &["null"]);
    let error =
        import_external_session_alias(&"claude/n".into(), &options(&home, &sessions)).expect_err("null line throws");
    assert_eq!(error.message(), "Cannot read properties of null (reading 'sessionId')");

    write_source(
        home.path(),
        ".claude/projects/p/t.jsonl",
        &[r#"{"timestamp":"not a date","message":{"role":"user","content":"hi"}}"#],
    );
    let error = import_external_session_alias(&"claude/t".into(), &options(&home, &sessions))
        .expect_err("invalid timestamp throws");
    assert_eq!(error.message(), "Invalid time value");
}

#[test]
fn aliases_require_a_known_provider_and_a_single_segment_id() {
    assert!(is_external_session_alias(&"codex/abc".into()));
    assert!(!is_external_session_alias(&"codex/".into()));
    assert!(!is_external_session_alias(&"codex/a/b".into()));
    assert!(!is_external_session_alias(&"other/abc".into()));
}

#[test]
fn reimport_preserves_archived_and_plain_pi_entries() {
    let home = TempDir::new().expect("home");
    let sessions = TempDir::new().expect("sessions");
    let project = home.path().join("project");
    let id = "archived-from-rust";
    let metadata = json!({"type":"session_meta","payload":{"id":id,"cwd":project}}).to_string();
    write_source(
        home.path(),
        &format!(".codex/sessions/2026/rollout-{id}.jsonl"),
        &[&metadata],
    );
    let destination = sessions.path().join(format!("codex-{id}.jsonl"));
    let archive = sessions.path().join(format!("codex-{id}.jsonl.zst"));
    let transcript = format!(
        "{}\n{}\n",
        json!({"type":"session","version":3,"id":format!("codex-{id}"),"timestamp":"2026-05-01T03:47:00.000Z","cwd":project}),
        json!({"type":"custom","customType":"pi-only","id":"pi-only-entry","parentId":null,"timestamp":"2026-05-01T03:47:01.000Z"})
    );
    fs::write(&destination, &transcript).expect("Pi transcript");
    let imported = import_external_session_alias(&format!("codex/{id}").into(), &options(&home, &sessions))
        .unwrap()
        .unwrap();
    assert_eq!(imported.path, raw(&destination));
    assert_eq!(fs::read(&destination).unwrap(), transcript.as_bytes());
    assert_eq!(
        pi_coding_agent::core::session_archive_storage::archive_session_file(&raw(&destination))
            .expect("archive session"),
        raw(&archive)
    );
    let archive_before = fs::read(&archive).expect("Rust archive");

    let imported = import_external_session_alias(&format!("codex/{id}").into(), &options(&home, &sessions))
        .expect("Rust import")
        .expect("source session found");

    assert_eq!(imported.path, raw(&destination));
    assert!(
        !destination.exists(),
        "Rust import must keep the archive as the destination"
    );
    assert_eq!(fs::read(&archive).expect("archive unchanged"), archive_before);
    assert_eq!(
        read_session_transcript_bytes(imported.path).unwrap(),
        transcript.as_bytes()
    );
}

#[test]
fn a_transcript_without_importable_messages_is_an_error_and_creates_no_session() {
    let home = TempDir::new().expect("home");
    let sessions = TempDir::new().expect("sessions");
    write_source(home.path(), ".claude/projects/p/broken.jsonl", &["{broken"]);
    let source = home.path().join(".claude/projects/p/broken.jsonl");

    let error = import_external_session_alias(&"claude/broken".into(), &options(&home, &sessions))
        .expect_err("nothing importable");

    assert_eq!(
        error.message(),
        &JsString::from(format!("No importable messages in claude session {}", source.display()))
    );
    assert_eq!(fs::read_dir(sessions.path()).expect("sessions dir").count(), 0);
}

#[test]
fn a_transcript_with_some_bad_lines_imports_the_readable_messages() {
    let home = TempDir::new().expect("home");
    let sessions = TempDir::new().expect("sessions");
    write_source(
        home.path(),
        ".claude/projects/p/partial.jsonl",
        &[
            "{broken",
            r#"{"sessionId":"partial","message":{"role":"user","content":"kept"}}"#,
        ],
    );

    let imported = import_external_session_alias(&"claude/partial".into(), &options(&home, &sessions))
        .expect("import")
        .expect("found");

    let written = fs::read_to_string(imported.path.to_utf8_lossy()).expect("written");
    assert!(written.contains(r#""text":"kept""#), "{written}");
}
