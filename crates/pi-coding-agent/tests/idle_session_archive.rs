use pi_coding_agent::core::session_archive_storage::{IdleSessionArchiveOptions, archive_idle_session_transcripts};
use pi_coding_agent::core::session_control_db::{WritableSessionMetadata, write_session_metadata};
use pi_js_compat::js_json::JsString;
use std::time::{Duration, SystemTime};

const CONTENT: &str = "{\"type\":\"session\",\"version\":3,\"id\":\"idle-old\",\"cwd\":\"/fixture-project\",\"timestamp\":\"2020-01-01T00:00:00.000Z\"}\n{\"type\":\"message\",\"id\":\"m1\",\"parentId\":null,\"timestamp\":\"2020-01-01T00:00:00.000Z\",\"message\":{\"role\":\"user\",\"content\":\"archive fixture\",\"timestamp\":1}}\n";
const NOW: f64 = 1_800_000_000_000.0;

fn idle_fixture(root: &std::path::Path) -> (std::path::PathBuf, JsString, JsString) {
    let agent = root.join("agent");
    let directory = agent.join("sessions/project");
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join("old.jsonl");
    std::fs::write(&file, CONTENT).unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    std::fs::File::open(&file)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_accessed(old).set_modified(old))
        .unwrap();
    let db = JsString::from(root.join("control.db").to_str().unwrap());
    let now = "2020-01-01T00:00:00.000Z";
    write_session_metadata(
        &db,
        &WritableSessionMetadata {
            session_path: JsString::from(root.join("schema-only.jsonl").to_str().unwrap()),
            id: "schema-only".into(),
            cwd: "/fixture-project".into(),
            name: None,
            parent_session_path: None,
            archived_at: None,
            is_archived: Some(false),
            is_subagent: Some(false),
            subagent_name: None,
            model_provider: None,
            model_id: None,
            thinking_level: None,
            created_at: now.into(),
            modified_at: now.into(),
            message_count: 0,
            first_message: JsString::default(),
        },
    )
    .unwrap();
    (file, db, JsString::from(agent.to_str().unwrap()))
}

fn native_options(agent: &JsString) -> IdleSessionArchiveOptions {
    IdleSessionArchiveOptions {
        agent_dir: Some(agent.clone()),
        now: Some(NOW),
        current_session_path: None,
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn idle_archive_logs_top_level_scandir_error_properties() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;

    const CHILD: &str = "PI_IDLE_ARCHIVE_SCANDIR_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let (file, db, agent) = idle_fixture(Path::new(&root));
        let unreadable = file.parent().unwrap();
        let original_mode = unreadable.metadata().unwrap().permissions();
        std::fs::set_permissions(unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = pi_coding_agent::core::session_archive_storage::run_idle_session_archive(&db, &agent, None).await;
        std::fs::set_permissions(unreadable, original_mode).unwrap();
        result.expect("the archive task logs the failure and returns normally");
        return;
    }

    let root = tempfile::tempdir().expect("private archive fixture");
    let output = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "idle_archive_logs_top_level_scandir_error_properties",
            "--nocapture",
        ])
        .env(CHILD, root.path())
        .output()
        .expect("run the archive in a subprocess to capture stderr");
    assert!(output.status.success(), "{output:?}");
    let path = root.path().join("agent/sessions/project");
    let path = path.display();
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "Idle session archive failed: Error: EACCES: permission denied, scandir '{path}' {{\n  errno: -13,\n  code: 'EACCES',\n  syscall: 'scandir',\n  path: '{path}'\n}}\n"
        )
    );
}

#[tokio::test]
async fn failed_pass_releases_claim_and_vanished_root_returns_empty() {
    let temp = tempfile::tempdir().unwrap();
    let (file, db, agent) = idle_fixture(temp.path());
    let invalid = JsString::from(temp.path().join("invalid.db").to_str().unwrap());
    std::fs::write(encode_node_path(&invalid), b"not a database").unwrap();
    assert!(
        archive_idle_session_transcripts(&invalid, native_options(&agent))
            .await
            .is_err()
    );
    assert!(!temp.path().join("agent/sessions.lock").exists());
    let result = archive_idle_session_transcripts(&db, native_options(&agent))
        .await
        .unwrap();
    assert_eq!(result.errors, Vec::<JsString>::new());
    assert!(!file.exists());

    let vanished = temp.path().join("vanished");
    std::fs::create_dir(&vanished).unwrap();
    std::fs::remove_dir_all(&vanished).unwrap();
    let result = archive_idle_session_transcripts(
        &JsString::from(vanished.join("control.db").to_str().unwrap()),
        native_options(&JsString::from(vanished.to_str().unwrap())),
    )
    .await
    .unwrap();
    assert_eq!(result, Default::default());
}

#[cfg(unix)]
#[test]
fn archive_and_restore_preserve_file_mode() {
    use pi_coding_agent::core::session_archive_storage::{archive_session_file, restore_archived_session_file};
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("session.jsonl");
    std::fs::write(&file, CONTENT).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
    let path = JsString::from(file.to_str().unwrap());
    let archived = archive_session_file(&path).unwrap();
    assert_eq!(archived, path.clone() + ".zst");
    assert!(!file.exists());
    assert_eq!(
        encode_node_path(&archived).metadata().unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(restore_archived_session_file(&archived).unwrap(), path);
    assert!(!encode_node_path(&archived).exists());
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o640);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), CONTENT);
}

#[test]
fn archive_failure_rolls_back_publication() {
    use pi_coding_agent::core::session_archive_storage::archive_persisted_session;
    let temp = tempfile::tempdir().unwrap();
    let (file, _, _) = idle_fixture(temp.path());
    let blocked = temp.path().join("blocked");
    std::fs::write(&blocked, "not a directory").unwrap();
    let db = JsString::from(blocked.join("control.db").to_str().unwrap());
    let path = JsString::from(file.to_str().unwrap());
    let error = archive_persisted_session(&db, &path).unwrap_err();
    let pi_js_compat::abort::AbortReason::Error(error) =
        pi_js_compat::callback_error::CallbackError::from(error).thrown_value()
    else {
        panic!("expected Error")
    };
    assert_eq!(
        error.constructor_class(),
        pi_js_compat::node_error::NativeErrorClass::Error
    );
    assert_eq!(
        error.message,
        format!("EEXIST: file already exists, mkdir '{}'", blocked.display())
    );
    assert_eq!(error.value()["code"], pi_js_compat::js_json!("EEXIST"));
    assert_eq!(error.value()["errno"], pi_js_compat::js_json!(-17));
    assert_eq!(error.value()["syscall"], pi_js_compat::js_json!("mkdir"));
    assert_eq!(error.value()["path"], pi_js_compat::js_json!(blocked.to_str().unwrap()));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), CONTENT);
    assert!(!file.with_extension("jsonl.zst").exists());
}

#[test]
fn archive_restore_prefers_newer_plain_and_clears_metadata() {
    use pi_coding_agent::core::session_archive_storage::{archive_persisted_session, restore_archived_session};
    use pi_coding_agent::core::session_control_db::{archive_session, read_session_metadata};
    for legacy in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (file, db, _) = idle_fixture(temp.path());
        let plain = JsString::from(file.to_str().unwrap());
        let archived = plain.clone() + ".zst";
        write_session_metadata(
            &db,
            &WritableSessionMetadata {
                session_path: plain.clone(),
                id: "idle-old".into(),
                cwd: "/fixture-project".into(),
                name: None,
                parent_session_path: None,
                archived_at: None,
                is_archived: Some(false),
                is_subagent: Some(false),
                subagent_name: None,
                model_provider: None,
                model_id: None,
                thinking_level: None,
                created_at: "2020-01-01T00:00:00.000Z".into(),
                modified_at: "2020-01-01T00:00:00.000Z".into(),
                message_count: 1,
                first_message: "archive fixture".into(),
            },
        )
        .unwrap();
        if legacy {
            archive_session(&db, &plain).unwrap();
            std::fs::write(encode_node_path(&archived), b"old archive").unwrap();
        } else {
            assert_eq!(archive_persisted_session(&db, &plain).unwrap(), archived);
            assert_eq!(
                read_session_metadata(&db, &archived).unwrap().unwrap().is_archived,
                Some(true)
            );
        }
        std::fs::write(&file, b"newer transcript\n").unwrap();
        assert_eq!(restore_archived_session(&db, &archived).unwrap(), plain);
        assert_eq!(std::fs::read(&file).unwrap(), b"newer transcript\n");
        assert!(!encode_node_path(&archived).exists());
        assert_eq!(
            read_session_metadata(&db, &plain).unwrap().unwrap().is_archived,
            Some(false)
        );
        assert!(read_session_metadata(&db, &archived).unwrap().is_none());
    }
}

/// QA round 26: a directory at the restore path is not a restored transcript. Restore fails and
/// keeps the archive and its metadata for a retry (session-archive.md).
#[test]
fn restore_keeps_the_archive_when_a_directory_occupies_the_restore_path() {
    use pi_coding_agent::core::session_archive_storage::{archive_persisted_session, restore_archived_session};
    use pi_coding_agent::core::session_control_db::read_session_metadata;
    let temp = tempfile::tempdir().unwrap();
    let (file, db, _) = idle_fixture(temp.path());
    let plain = JsString::from(file.to_str().unwrap());
    write_session_metadata(
        &db,
        &WritableSessionMetadata {
            session_path: plain.clone(),
            id: "idle-old".into(),
            cwd: "/fixture-project".into(),
            name: None,
            parent_session_path: None,
            archived_at: None,
            is_archived: Some(false),
            is_subagent: Some(false),
            subagent_name: None,
            model_provider: None,
            model_id: None,
            thinking_level: None,
            created_at: "2020-01-01T00:00:00.000Z".into(),
            modified_at: "2020-01-01T00:00:00.000Z".into(),
            message_count: 1,
            first_message: "archive fixture".into(),
        },
    )
    .unwrap();
    let archived = archive_persisted_session(&db, &plain).unwrap();
    let compressed = std::fs::read(encode_node_path(&archived)).unwrap();
    std::fs::create_dir(&file).unwrap();

    let error = restore_archived_session(&db, &archived).unwrap_err();

    assert_eq!(
        error.to_string(),
        format!("Restored session file already exists: {}", file.display())
    );
    assert_eq!(std::fs::read(encode_node_path(&archived)).unwrap(), compressed);
    assert_eq!(
        read_session_metadata(&db, &archived).unwrap().unwrap().is_archived,
        Some(true)
    );
    std::fs::remove_dir(&file).unwrap();
    assert_eq!(restore_archived_session(&db, &archived).unwrap(), plain);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), CONTENT);
}

#[cfg(unix)]
#[test]
fn archive_and_restore_preserve_filesystem_and_decoder_errors() {
    use pi_coding_agent::core::session_archive_storage::{archive_session_file, restore_archived_session_file};
    use pi_js_compat::abort::AbortReason;
    use pi_js_compat::callback_error::CallbackError;
    use pi_js_compat::js_json as json;
    use pi_js_compat::node_error::NativeErrorClass;
    let temp = tempfile::tempdir().unwrap();
    for (name, archive) in [("directory.jsonl", true), ("other-directory.jsonl.zst", false)] {
        let path = temp.path().join(name);
        std::fs::create_dir(&path).unwrap();
        let source = JsString::from(path.to_str().unwrap());
        let error = if archive {
            archive_session_file(&source)
        } else {
            restore_archived_session_file(&source)
        }
        .unwrap_err();
        let AbortReason::Error(error) = CallbackError::from(error).thrown_value() else {
            panic!("expected Error")
        };
        assert_eq!(error.constructor_class(), NativeErrorClass::Error);
        assert_eq!(error.message, "EISDIR: illegal operation on a directory, read");
        assert_eq!(error.value()["errno"], json!(-21));
        assert_eq!(error.value()["code"], json!("EISDIR"));
        assert_eq!(error.value()["syscall"], json!("read"));
        assert!(path.is_dir());
    }
    let path = temp.path().join("corrupt.jsonl.zst");
    std::fs::write(&path, b"not a zstd archive").unwrap();
    let error = restore_archived_session_file(&path.to_str().unwrap().into()).unwrap_err();
    let AbortReason::Error(error) = CallbackError::from(error).thrown_value() else {
        panic!("expected Error")
    };
    assert_eq!(error.constructor_class(), NativeErrorClass::Error);
    assert_eq!(error.message, "Unknown frame descriptor");
    assert_eq!(error.value()["errno"], json!(10));
    assert_eq!(error.value()["code"], json!("ZSTD_error_prefix_unknown"));
    assert_eq!(std::fs::read(&path).unwrap(), b"not a zstd archive");
    assert!(!path.with_extension("").exists());
}

#[test]
fn archive_short_circuits_preserve_existing_files() {
    use pi_coding_agent::core::session_archive_storage::{archive_session_file, restore_archived_session_file};
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("session.jsonl");
    let plain = JsString::from(file.to_str().unwrap());
    let archived = plain.clone() + ".zst";
    assert_eq!(archive_session_file(&archived).unwrap(), archived);
    assert_eq!(restore_archived_session_file(&plain).unwrap(), plain);
    assert!(archive_session_file(&plain).is_err());
    assert!(restore_archived_session_file(&archived).is_err());
    std::fs::write(&file, b"plain").unwrap();
    assert_eq!(restore_archived_session_file(&archived).unwrap(), plain);
    std::fs::write(encode_node_path(&archived), b"archive").unwrap();
    assert!(archive_session_file(&plain).is_err());
    assert!(restore_archived_session_file(&archived).is_err());
    assert_eq!(archive_session_file(&archived).unwrap(), archived);
    assert_eq!(restore_archived_session_file(&plain).unwrap(), plain);
    assert_eq!(std::fs::read(&file).unwrap(), b"plain");
    assert_eq!(std::fs::read(encode_node_path(&archived)).unwrap(), b"archive");
}

fn encode_node_path(path: &JsString) -> std::path::PathBuf {
    std::path::PathBuf::from(pi_js_compat::js_json::encode_node_utf8(path))
}

/// Archive or delete revokes a root session's grants through pi server. With no pi server
/// running (a standalone setup) there is nothing to revoke and nothing to print: stderr lines
/// would overwrite the TUI.
#[cfg(target_os = "linux")]
#[test]
fn grant_revoke_without_a_pi_server_prints_nothing() {
    use pi_coding_agent::core::session_control_db::register_server_session;
    use pi_coding_agent::core::session_grants::revoke_session_root_before_removal;
    use std::process::Command;

    const CHILD: &str = "PI_GRANT_REVOKE_NO_SERVER_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = std::path::Path::new(&root);
        let (file, db, _agent) = idle_fixture(root);
        let path = JsString::from(file.to_str().unwrap());
        write_session_metadata(
            &db,
            &WritableSessionMetadata {
                session_path: path.clone(),
                id: "idle-old".into(),
                cwd: "/fixture-project".into(),
                name: None,
                parent_session_path: None,
                archived_at: None,
                is_archived: Some(false),
                is_subagent: Some(false),
                subagent_name: None,
                model_provider: None,
                model_id: None,
                thinking_level: None,
                created_at: "2020-01-01T00:00:00.000Z".into(),
                modified_at: "2020-01-01T00:00:00.000Z".into(),
                message_count: 1,
                first_message: "archive fixture".into(),
            },
        )
        .unwrap();
        let local_root = format!(
            "{}/idle-old",
            pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy()
        );
        register_server_session(&db, &path, Some(&local_root), false, None).unwrap();
        revoke_session_root_before_removal(&db, &path);
        return;
    }

    let root = tempfile::tempdir().expect("private fixture");
    let runtime = root.path().join("run");
    std::fs::create_dir(&runtime).unwrap();
    let output = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "grant_revoke_without_a_pi_server_prints_nothing",
            "--nocapture",
        ])
        .env(CHILD, root.path())
        .env("XDG_RUNTIME_DIR", &runtime)
        .output()
        .expect("run the revoke in a subprocess to capture stderr");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
}
