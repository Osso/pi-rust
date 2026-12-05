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

fn encode_node_path(path: &JsString) -> std::path::PathBuf {
    std::path::PathBuf::from(pi_js_compat::js_json::encode_node_utf8(path))
}
