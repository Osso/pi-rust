use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::encode_node_utf8;
use std::fs;
use std::path::PathBuf;

use pi_coding_agent::core::session_cwd::{
    MissingSessionCwdError, assert_session_cwd_exists, format_missing_session_cwd_error,
    format_missing_session_cwd_prompt, get_missing_session_cwd_issue, reopen_session_with_cwd,
};
use pi_coding_agent::core::session_manager::SessionManager;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pi-rust-{name}-{}",
        pi_ai::utils::random_uuid::random_uuid().unwrap()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_session_file(path: &std::path::Path, cwd: &str) {
    fs::write(
        path,
        format!(
            "{}\n",
            serde_json::json!({
                "type": "session",
                "version": 3,
                "id": "session-id",
                "timestamp": "2025-01-01T00:00:00.000Z",
                "cwd": cwd,
            })
        ),
    )
    .unwrap();
}

#[test]
fn detects_missing_session_cwd_from_persisted_sessions() {
    let fallback = temp_dir("cwd-fallback");
    let missing = fallback.join("does-not-exist");
    let session_dir = temp_dir("cwd-session-dir");
    let session_file = session_dir.join("session.jsonl");
    write_session_file(&session_file, &missing.display().to_string());

    let manager = SessionManager::open(&JsString::from(&session_file.display().to_string()), None, None).unwrap();
    let issue = get_missing_session_cwd_issue(&manager, &JsString::from(&fallback.display().to_string()))
        .unwrap()
        .unwrap();
    assert_eq!(issue.session_file.as_ref(), manager.get_session_file());
    assert_eq!(issue.session_cwd, missing.display().to_string());
    assert_eq!(issue.fallback_cwd, fallback.display().to_string());
}

#[test]
fn uses_nearest_existing_parent_when_cwd_was_deleted() {
    let fallback_parent = temp_dir("cwd-deleted-fallback");
    let deleted = fallback_parent.join("deleted-worktree");
    fs::create_dir_all(&deleted).unwrap();
    let session_dir = temp_dir("cwd-deleted-session-dir");
    let session_file = session_dir.join("session.jsonl");
    write_session_file(&session_file, &deleted.display().to_string());
    fs::remove_dir_all(&deleted).unwrap();

    let manager = SessionManager::open(&JsString::from(&session_file.display().to_string()), None, None).unwrap();
    let issue = get_missing_session_cwd_issue(&manager, &JsString::from(&deleted.display().to_string()))
        .unwrap()
        .unwrap();
    assert_eq!(issue.fallback_cwd, fallback_parent.display().to_string());
}

/// A saved cwd that is now a regular file cannot be used as a working directory (QA round 19).
#[test]
fn treats_a_saved_cwd_replaced_by_a_file_as_missing() {
    let parent = temp_dir("cwd-file-parent");
    let replaced = parent.join("file-cwd");
    fs::write(&replaced, "not a directory").unwrap();
    let session_dir = temp_dir("cwd-file-session-dir");
    let session_file = session_dir.join("session.jsonl");
    write_session_file(&session_file, &replaced.display().to_string());

    let manager = SessionManager::open(&JsString::from(&session_file.display().to_string()), None, None).unwrap();
    let issue = get_missing_session_cwd_issue(&manager, &JsString::from(&replaced.display().to_string()))
        .unwrap()
        .unwrap();
    assert_eq!(issue.session_cwd, replaced.display().to_string());
    assert_eq!(issue.fallback_cwd, parent.display().to_string());
}

#[test]
fn supports_overriding_effective_cwd_when_opening() {
    let fallback = temp_dir("cwd-override");
    let missing = fallback.join("does-not-exist");
    let session_dir = temp_dir("cwd-override-session-dir");
    let session_file = session_dir.join("session.jsonl");
    write_session_file(&session_file, &missing.display().to_string());

    let manager = SessionManager::open(
        &JsString::from(&session_file.display().to_string()),
        None,
        Some(&JsString::from(&fallback.display().to_string())),
    )
    .unwrap();
    assert_eq!(*manager.get_cwd(), fallback.to_str().expect("utf-8 path"));
    assert!(
        get_missing_session_cwd_issue(&manager, &JsString::from(&fallback.display().to_string()))
            .unwrap()
            .is_none()
    );
}

#[test]
fn formats_errors_and_prompts() {
    let issue = pi_coding_agent::core::session_cwd::SessionCwdIssue {
        session_file: Some(JsString::from("/sessions/a.jsonl")),
        session_cwd: JsString::from("/missing"),
        fallback_cwd: JsString::from("/current"),
    };
    assert_eq!(
        format_missing_session_cwd_error(&issue),
        "Stored session working directory does not exist: /missing\nSession file: /sessions/a.jsonl\nCurrent working directory: /current"
    );
    assert_eq!(
        format_missing_session_cwd_prompt(&issue),
        "cwd from session file does not exist\n/missing\n\ncontinue in current cwd\n/current"
    );
    let error = MissingSessionCwdError::new(issue);
    assert_eq!(
        error.to_string(),
        encode_node_utf8(&format_missing_session_cwd_error(&error.issue))
    );
    assert_eq!(MissingSessionCwdError::NAME, "MissingSessionCwdError");
}

#[test]
fn asserts_and_reopens_with_selected_cwd() {
    let fallback = temp_dir("cwd-assert");
    let missing = fallback.join("does-not-exist");
    let session_dir = temp_dir("cwd-assert-session-dir");
    let session_file = session_dir.join("session.jsonl");
    write_session_file(&session_file, &missing.display().to_string());
    let manager = SessionManager::open(&JsString::from(&session_file.display().to_string()), None, None).unwrap();

    let error = assert_session_cwd_exists(&manager, &JsString::from(&fallback.display().to_string())).unwrap_err();
    let error = error
        .original
        .as_ref()
        .unwrap()
        .downcast_ref::<MissingSessionCwdError>()
        .unwrap();
    assert_eq!(error.issue.session_cwd, missing.display().to_string());

    let control_db_path = session_dir.join("control.sqlite").display().to_string();
    let reopened = reopen_session_with_cwd(
        &error.issue,
        Some(&JsString::from(&session_dir.display().to_string())),
        &JsString::from(&fallback.display().to_string()),
        &JsString::from(&control_db_path),
    )
    .unwrap();
    assert_eq!(*reopened.get_cwd(), fallback.to_str().expect("utf-8 path"));
    assert_eq!(
        reopened.get_metadata_control_db_path(),
        Some(JsString::from(control_db_path.as_str())).as_ref()
    );
    let metadata = pi_coding_agent::core::session_control_db::read_session_metadata(
        &control_db_path,
        session_file.display().to_string(),
    )
    .unwrap()
    .expect("metadata snapshot written on reopen");
    assert_eq!(metadata.cwd, fallback.display().to_string());
}

#[test]
fn cwd_recovery_skips_empty_or_existing_inputs_before_fallback_stat() {
    use pi_coding_agent::core::session_cwd::SessionCwdSource;
    struct Source {
        file: Option<JsString>,
        cwd: JsString,
    }
    impl SessionCwdSource for Source {
        fn get_cwd(&self) -> &JsString {
            &self.cwd
        }
        fn get_session_file(&self) -> Option<&JsString> {
            self.file.as_ref()
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    let invalid_fallback = JsString::from("invalid\0path");
    for (file, cwd) in [
        (None, missing.to_str().unwrap()),
        (Some(""), missing.to_str().unwrap()),
        (Some("session.jsonl"), ""),
        (Some("session.jsonl"), dir.path().to_str().unwrap()),
    ] {
        let source = Source {
            file: file.map(JsString::from),
            cwd: cwd.into(),
        };
        assert!(
            get_missing_session_cwd_issue(&source, &invalid_fallback)
                .unwrap()
                .is_none()
        );
    }
}
