use super::*;
use std::process::Command;
use std::time::Duration;

const CHILD_MARKER: &str = "PI_IDLE_COMPACTION_RESTART_CHILD";
const SESSION_FILE_ENV: &str = "PI_IDLE_COMPACTION_SESSION_FILE";
const SESSION_DIR_ENV: &str = "PI_IDLE_COMPACTION_SESSION_DIR";
const CWD_ENV: &str = "PI_IDLE_COMPACTION_CWD";
const CONTROL_DB_ENV: &str = "PI_IDLE_COMPACTION_CONTROL_DB";
const PROOF_FILE_ENV: &str = "PI_IDLE_COMPACTION_PROOF_FILE";
const PRE_DEADLINE_BUFFER_MS: u64 = 60_000;
const TIMER_TASK_YIELD_COUNT: usize = 30;
const AFTER_DEADLINE_ADVANCE: Duration = Duration::from_secs(120);
const COMPACTION_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
const COMPACTION_POLL_INTERVAL: Duration = Duration::from_millis(10);

fn count_compactions(manager: &SessionManager) -> usize {
    manager
        .get_entries()
        .iter()
        .filter(|entry| entry.entry_type() == "compaction")
        .count()
}

async fn reopen_fixture(session_file: &str, session_dir: &str, cwd: &str, control_db: &str) -> Fixture {
    let session_file = JsString::from(session_file);
    let session_dir = JsString::from(session_dir);
    let cwd = JsString::from(cwd);
    let control_db = JsString::from(control_db);
    let manager = SessionManager::open(&session_file, Some(&session_dir), Some(&cwd)).expect("open saved session");
    let (context, identities) = manager.build_session_context_with_identities();
    assert!(
        context
            .messages
            .iter()
            .any(|message| matches!(message, AgentMessage::Assistant(_))),
        "restarted process must load the prior assistant response"
    );
    let settings = serde_json::from_value(super::ensure_idle_compaction_fixture_settings(json!({})))
        .expect("idle compaction settings");
    let fixture = super::fixture_with_multi_agent(
        settings,
        Vec::new(),
        None,
        None,
        super::FixtureOverrides {
            session_manager: Some(manager),
            cwd: Some(cwd),
            control_db_path: Some(control_db),
            faux_api: Some("openai-codex-responses".to_owned()),
            context_window: Some(2_000_000.0),
            ..Default::default()
        },
    )
    .await;
    fixture
        .session
        .agent()
        .set_messages_with_identities(context.messages, identities)
        .expect("restore session context");
    fixture.faux.set_responses(vec![
        faux_assistant_message("restored idle summary", Default::default()).into(),
    ]);
    fixture
}

#[tokio::test(start_paused = true)]
async fn restored_session_startup_child() {
    if std::env::var_os(CHILD_MARKER).is_none() {
        return;
    }

    let session_file = std::env::var(SESSION_FILE_ENV).expect("session file");
    let session_dir = std::env::var(SESSION_DIR_ENV).expect("session directory");
    let cwd = std::env::var(CWD_ENV).expect("session cwd");
    let control_db = std::env::var(CONTROL_DB_ENV).expect("control database");
    let proof_file = std::env::var(PROOF_FILE_ENV).expect("proof file");
    let fixture = reopen_fixture(&session_file, &session_dir, &cwd, &control_db).await;
    fixture
        .session
        .bind_extensions(ExtensionBindings::default())
        .await
        .expect("startup event");
    let session_id = encode_node_utf8(fixture.session.session_manager().get_session_id());
    assert_eq!(count_compactions(&fixture.session.session_manager()), 0);

    let before_deadline = Duration::from_millis(CODEX_IDLE_DUE_MS - PRE_DEADLINE_BUFFER_MS);
    tokio::time::advance(before_deadline).await;
    for _ in 0..TIMER_TASK_YIELD_COUNT {
        tokio::task::yield_now().await;
    }
    let compactions_before_deadline = count_compactions(&fixture.session.session_manager());
    assert_eq!(
        compactions_before_deadline, 0,
        "restored idle timer must keep its remaining delay"
    );

    tokio::time::advance(AFTER_DEADLINE_ADVANCE).await;
    tokio::time::timeout(COMPACTION_WAIT_TIMEOUT, async {
        while count_compactions(&fixture.session.session_manager()) == 0 {
            tokio::time::sleep(COMPACTION_POLL_INTERVAL).await;
        }
    })
    .await
    .expect("restored idle timer must compact at its deadline");
    let compactions_after_deadline = count_compactions(&fixture.session.session_manager());
    assert_eq!(compactions_after_deadline, 1);
    std::fs::write(
        proof_file,
        json!({
            "sessionId": session_id,
            "compactionsBeforeDeadline": compactions_before_deadline,
            "compactionsAfterDeadline": compactions_after_deadline,
        })
        .to_string(),
    )
    .expect("write child proof");
    fixture.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn persisted_session_rearms_idle_compaction_after_process_restart() {
    let settings = serde_json::from_value(super::ensure_idle_compaction_fixture_settings(json!({})))
        .expect("idle compaction settings");
    let fixture = super::fixture_with_multi_agent(
        settings,
        Vec::new(),
        None,
        None,
        super::FixtureOverrides {
            persist_session: true,
            faux_api: Some("openai-codex-responses".to_owned()),
            context_window: Some(2_000_000.0),
            ..Default::default()
        },
    )
    .await;
    super::idle_conversation(&fixture, true).await;
    assert_eq!(super::idle_compaction_count(&fixture), 0);

    let session_file = fixture.session.session_file().expect("persisted session file");
    let session_file_text = encode_node_utf8(&session_file);
    let session_id = encode_node_utf8(fixture.session.session_manager().get_session_id());
    let root = fixture._temp_dir.path();
    let session_dir = root.join("sessions");
    let cwd = root.to_str().expect("fixture cwd");
    let session_dir_text = session_dir.to_str().expect("session directory");
    let control_db = root.join("control.db");
    let control_db_text = control_db.to_str().expect("control database");
    let proof_file = root.join("idle-compaction-child-proof.json");
    assert!(std::path::Path::new(&session_file_text).exists());

    fixture.session.dispose();
    let output = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "idle_compaction_restart::restored_session_startup_child",
            "--nocapture",
        ])
        .env(CHILD_MARKER, "1")
        .env(SESSION_FILE_ENV, &session_file_text)
        .env(SESSION_DIR_ENV, session_dir_text)
        .env(CWD_ENV, cwd)
        .env(CONTROL_DB_ENV, control_db_text)
        .env(PROOF_FILE_ENV, &proof_file)
        .env_remove("PI_HEADLESS_SESSION_START_RELEASE_PATH")
        .output()
        .expect("run restored-session child");
    assert!(
        output.status.success(),
        "child failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let proof: serde_json::Value =
        serde_json::from_slice(&std::fs::read(proof_file).expect("child proof file")).expect("child proof JSON");
    assert_eq!(
        proof,
        json!({
            "sessionId": session_id.clone(),
            "compactionsBeforeDeadline": 0,
            "compactionsAfterDeadline": 1,
        })
    );

    let session_dir = JsString::from(session_dir_text);
    let reopened = SessionManager::open_read_only(&session_file, Some(&session_dir)).expect("read child session");
    assert_eq!(encode_node_utf8(reopened.get_session_id()), session_id);
    assert_eq!(count_compactions(&reopened), 1, "child compaction must persist");
}
