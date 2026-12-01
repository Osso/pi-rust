use crate::shared_oracle as oracle;

use pi_ai::request::{BoxFuture, CallbackError};
use pi_coding_agent::core::agent_session_runtime::{
    CreateAgentSessionRuntimeFactory, CreateAgentSessionRuntimeResult, create_agent_session_runtime,
};
use pi_coding_agent::core::session_archive_storage::{IdleSessionArchiveOptions, archive_idle_session_transcripts};
use pi_coding_agent::core::session_control_db::{
    WritableSessionMetadata, read_session_metadata, write_session_metadata,
};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json::JsString;
use serde_json::json;
use std::sync::Arc;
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

#[path = "support/idle_archive_cases.rs"]
mod cases;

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
async fn frozen_claim_blocks_native_pass_until_release() {
    let temp = tempfile::tempdir().unwrap();
    let (file, db, agent) = idle_fixture(temp.path());
    let archive = file.with_file_name("old.jsonl.zst");
    let mut source = oracle::TsOracle::spawn("idle-session-archive-lock-oracle.mts", "packages/coding-agent/src");
    assert_eq!(
        source.request(&json!({"id":1,"op":"hold","agentDir":agent}))["ok"],
        true
    );
    let blocked = archive_idle_session_transcripts(&db, native_options(&agent))
        .await
        .unwrap();
    assert_eq!(blocked, Default::default());
    assert!(file.exists());
    assert!(!archive.exists());
    assert_eq!(source.request(&json!({"id":2,"op":"release"}))["ok"], true);

    let result = archive_idle_session_transcripts(&db, native_options(&agent))
        .await
        .unwrap();
    assert_eq!(result.archived_paths, vec![JsString::from(archive.to_str().unwrap())]);
    assert!(result.errors.is_empty());
    assert!(!file.exists());
    assert!(archive.exists());
}

#[tokio::test]
async fn native_claim_blocks_frozen_pass_until_release() {
    let temp = tempfile::tempdir().unwrap();
    let (file, db, agent) = idle_fixture(temp.path());
    let archive = file.with_file_name("old.jsonl.zst");
    let sessions = temp.path().join("agent/sessions");
    let guard = pi_coding_agent::utils::lockfile::acquire(&sessions, &Default::default())
        .await
        .unwrap();
    let mut source = oracle::TsOracle::spawn("idle-session-archive-lock-oracle.mts", "packages/coding-agent/src");
    let request = json!({"id":1,"op":"archive","db":db,"agentDir":agent,"now":NOW});
    let blocked = source.request(&request);
    assert_eq!(blocked["ok"], true, "{blocked}");
    assert_eq!(blocked["output"], json!({"archivedPaths":[],"errors":[]}));
    assert!(file.exists());
    assert!(!archive.exists());
    guard.release().unwrap();

    let result = source.request(&request);
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["output"]["archivedPaths"], json!([archive.to_str().unwrap()]));
    assert_eq!(result["output"]["errors"], json!([]));
    assert!(!file.exists());
    assert!(archive.exists());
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

#[tokio::test]
async fn startup_archive_runs_before_factory_failure_without_blocking_the_factory_result() {
    let temp = tempfile::tempdir().unwrap();
    let source_root = temp.path().join("source");
    let native_root = temp.path().join("native");
    std::fs::create_dir(&source_root).unwrap();
    std::fs::create_dir(&native_root).unwrap();
    let mut source = oracle::TsOracle::spawn("idle-session-archive-startup-oracle.mts", "packages/coding-agent/src");
    let expected = source.request(&json!({"root":source_root,"content":CONTENT}));
    assert_eq!(
        expected,
        json!({"ok":true,"factoryError":"fixture factory stop","archived":true,"archivedMetadata":true,"content":CONTENT})
    );
    let cwd = native_root.join("work");
    let agent_dir = native_root.join("agent");
    let project = agent_dir.join("sessions/old-project");
    std::fs::create_dir(&cwd).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    let file = project.join("old.jsonl");
    std::fs::write(&file, CONTENT).unwrap();
    std::fs::File::open(&file)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1600000000))
        .unwrap();
    let db = JsString::from(native_root.join("control.db").to_str().unwrap());
    let mut manager = SessionManager::create(
        &cwd.to_str().unwrap().into(),
        Some(&native_root.join("current").to_str().unwrap().into()),
        None,
    )
    .unwrap();
    manager
        .set_metadata_control_db_path(Some(&db), Default::default())
        .unwrap();
    let factory: CreateAgentSessionRuntimeFactory = Arc::new(|_| {
        Box::pin(async { Err(CallbackError::new("fixture factory stop")) })
            as BoxFuture<'static, Result<CreateAgentSessionRuntimeResult, CallbackError>>
    });
    let factory_error = match create_agent_session_runtime(
        factory,
        &cwd.to_str().unwrap().into(),
        &agent_dir.to_str().unwrap().into(),
        manager,
        None,
        None,
    )
    .await
    {
        Err(error) => error.message,
        Ok(_) => panic!("fixture factory must reject"),
    };
    let archive = project.join("old.jsonl.zst");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while (!archive.exists() || file.exists()) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let metadata = read_session_metadata(&db, JsString::from(archive.to_str().unwrap())).unwrap();
    let content = archive.exists().then(|| {
        String::from_utf8(zstd::stream::decode_all(std::fs::read(&archive).unwrap().as_slice()).unwrap()).unwrap()
    });
    let actual = json!({"ok":true,"factoryError":factory_error,"archived":archive.exists() && !file.exists(),"archivedMetadata":metadata.and_then(|metadata|metadata.is_archived)==Some(true),"content":content});
    assert_eq!(actual, expected);
}

// Shared support is compiled once per integration target.
#[path = "support/oracle.rs"]
pub mod shared_oracle;
