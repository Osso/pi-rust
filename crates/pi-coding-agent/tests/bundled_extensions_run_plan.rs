//! Differential coverage for the `run-plan` bundled extension.

use pi_js_compat::js_json::JsString;
#[path = "support/bundled_extension_commands.rs"]
mod command_support;
use crate::shared_bundled_extensions as support;

use std::fs;
use std::sync::Arc;

use pi_coding_agent::core::extensions::types::AgentSettledEvent;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json as json;
use pi_js_compat::process_env;
use support::{Harness, RecordingUi, calls_json};
use tempfile::TempDir;

static PLAN_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn emit_agent_end(harness: &Harness, event: pi_js_compat::js_json::JsValue) {
    let event: pi_coding_agent::core::extensions::types::AgentEndEvent = pi_js_compat::js_json::from_value(
        &json!({"messages": [], "sessionContinuation": event.get("sessionContinuation")}),
    )
    .unwrap();
    let handler = harness.extension.read().handlers.agent_end.first().cloned();
    if let Some(handler) = handler {
        handler.call(event, harness.context()).await.unwrap();
    }
}

async fn emit_agent_settled(harness: &Harness) {
    let handler = harness.extension.read().handlers.agent_settled[0].clone();
    handler.call(AgentSettledEvent {}, harness.context()).await.unwrap();
}

async fn emit_session_start(harness: &Harness) {
    let event = pi_coding_agent::core::extensions::types::SessionStartEvent {
        reason: pi_coding_agent::core::extensions::types::SessionStartReason::Resume,
        previous_session_file: None,
    };
    let handler = harness.extension.read().handlers.session_start[0].clone();
    handler.call(event, harness.context()).await.unwrap();
}

async fn load_run_plan_harness(cwd: &str, session_manager: SessionManager) -> Harness {
    Harness::load_full(
        cwd,
        Arc::new(std::sync::Mutex::new(session_manager)),
        Arc::new(RecordingUi::default()),
        None,
        pi_coding_agent::bundled_extensions::run_plan::run_plan_extension,
    )
    .await
}

#[tokio::test]
async fn run_plan_prompt_names_the_selected_plan_for_initial_and_follow_up_items() {
    let _env_guard = PLAN_ENV_LOCK.lock().await;
    process_env::clear();
    let temp = TempDir::new().expect("temp dir");
    let cwd = temp.path().to_str().expect("utf-8 test path");
    let plan_path = temp.path().join("ALT.md");
    fs::write(&plan_path, "* [ ] Alternate plan\n* [ ] Second alternate\n").unwrap();
    let session_manager = SessionManager::in_memory(Some(&JsString::from(cwd)), None).unwrap();
    let harness = load_run_plan_harness(cwd, session_manager).await;
    emit_session_start(&harness).await;

    harness.run_command("run-plan", "ALT.md").await.unwrap();
    let initial = calls_json(&harness.take_calls());
    assert_eq!(
        initial["sendUserMessage"][0][0],
        json!(
            "Alternate plan\n\n[run-plan: Do not read ALT.md. Work on this selected item, then check off that exact item in ALT.md when it is resolved.]"
        )
    );

    fs::write(&plan_path, "* [x] Alternate plan\n* [ ] Second alternate\n").unwrap();
    emit_agent_settled(&harness).await;
    let settled = calls_json(&harness.take_calls());
    assert_eq!(
        settled["sendUserMessage"][0][0],
        json!(
            "Second alternate\n\n[run-plan: Do not read ALT.md. Work on this selected item, then check off that exact item in ALT.md when it is resolved.]"
        )
    );
    process_env::clear();
}

#[tokio::test]
async fn run_plan_advances_only_after_the_retry_attempt_settles() {
    let _env_guard = PLAN_ENV_LOCK.lock().await;
    process_env::clear();
    let temp = TempDir::new().expect("temp dir");
    let cwd = temp.path().to_str().expect("utf-8 test path");
    let plan_path = temp.path().join("PLAN.md");
    fs::write(&plan_path, "- [ ] First task\n- [ ] Second task\n").unwrap();
    let session_manager = SessionManager::in_memory(Some(&JsString::from(cwd)), None).unwrap();
    let harness = load_run_plan_harness(cwd, session_manager).await;
    emit_session_start(&harness).await;

    harness.run_command("run-plan", "").await.unwrap();
    let initial = calls_json(&harness.take_calls());
    assert_eq!(initial["sendUserMessage"].as_array().unwrap().len(), 1);

    emit_agent_end(&harness, json!({})).await;
    assert!(
        calls_json(&harness.take_calls())["sendUserMessage"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    fs::write(&plan_path, "- [x] First task\n- [ ] Second task\n").unwrap();

    emit_agent_settled(&harness).await;
    let settled = calls_json(&harness.take_calls());
    assert_eq!(
        settled["sendUserMessage"][0][0],
        json!(
            "Second task\n\n[run-plan: Do not read PLAN.md. Work on this selected item, then check off that exact item in PLAN.md when it is resolved.]"
        )
    );
    process_env::clear();
}

#[tokio::test]
async fn run_plan_stops_when_the_active_file_is_deleted() {
    let _env_guard = PLAN_ENV_LOCK.lock().await;
    process_env::clear();
    let temp = TempDir::new().expect("temp dir");
    let cwd = temp.path().to_str().expect("utf-8 test path");
    let plan_path = temp.path().join("PLAN.md");
    fs::write(&plan_path, "- [ ] Old task\n").unwrap();
    let session_manager = SessionManager::in_memory(Some(&JsString::from(cwd)), None).unwrap();
    let harness = load_run_plan_harness(cwd, session_manager).await;
    emit_session_start(&harness).await;
    harness.run_command("run-plan", "").await.unwrap();
    harness.take_calls();
    fs::remove_file(&plan_path).unwrap();

    emit_agent_settled(&harness).await;
    let stopped = calls_json(&harness.take_calls());
    assert_eq!(
        stopped["notify"],
        json!([["Plan file not found: PLAN.md; stopped /run-plan", "warning"]])
    );
    assert_eq!(stopped["appendEntry"], json!([["run-plan:active", null]]));

    fs::write(&plan_path, "- [ ] Unrelated replacement\n").unwrap();
    emit_agent_settled(&harness).await;
    assert!(
        calls_json(&harness.take_calls())["sendUserMessage"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    process_env::clear();
}

#[tokio::test]
async fn run_plan_restores_persisted_state_before_compacted_history_slice() {
    let _env_guard = PLAN_ENV_LOCK.lock().await;
    process_env::clear();
    let temp = TempDir::new().expect("temp dir");
    let cwd = JsString::from(temp.path().to_str().expect("utf-8 test path"));
    let plan_path_buf = temp.path().join("PLAN.md");
    let plan_path = JsString::from(plan_path_buf.to_str().expect("utf-8 plan path"));
    fs::write(&plan_path_buf, "- [ ] Keep working\n").unwrap();
    let sessions_path_buf = temp.path().join("sessions");
    fs::create_dir_all(&sessions_path_buf).unwrap();
    let sessions_path = JsString::from(sessions_path_buf.to_str().expect("utf-8 session path"));
    let mut session = SessionManager::create(&cwd, Some(&sessions_path), None).unwrap();
    let before = serde_json::from_value(serde_json::json!({
        "role": "user",
        "content": "before compacted slice",
        "timestamp": 1,
    }))
    .unwrap();
    session.append_message(before).unwrap();
    session
        .append_custom_entry(
            &JsString::from("run-plan:active"),
            Some(json!({"file": "PLAN.md", "path": plan_path.clone()})),
        )
        .unwrap();
    let retained = serde_json::from_value(serde_json::json!({
        "role": "user",
        "content": "retained in slice",
        "timestamp": 2,
    }))
    .unwrap();
    let retained_id = session.append_message(retained).unwrap();
    session
        .append_compaction(&"summary".into(), &retained_id, 100.0, Default::default())
        .unwrap();
    let after = serde_json::from_value(serde_json::json!({
        "role": "user",
        "content": "after slice",
        "timestamp": 3,
    }))
    .unwrap();
    session.append_message(after).unwrap();
    session.persist_for_recovery().unwrap();
    let session_file = session.get_session_file().cloned().expect("persisted session path");
    let reopened = SessionManager::open(&session_file, Some(&sessions_path), None).unwrap();
    let harness = load_run_plan_harness(&cwd.to_utf8().expect("utf-8 cwd"), reopened).await;
    emit_session_start(&harness).await;

    assert_eq!(
        process_env::get("PLAN_PATH").map(JsString::from),
        Some(plan_path.clone())
    );
    emit_agent_settled(&harness).await;
    let resumed = calls_json(&harness.take_calls());
    assert_eq!(
        resumed["sendUserMessage"][0][0],
        json!(
            "Keep working\n\n[run-plan: Do not read PLAN.md. Work on this selected item, then check off that exact item in PLAN.md when it is resolved.]"
        )
    );
    process_env::clear();
}

#[tokio::test]
async fn restored_run_plan_names_the_selected_nested_plan_file() {
    let _env_guard = PLAN_ENV_LOCK.lock().await;
    process_env::clear();
    let temp = TempDir::new().expect("temp dir");
    let cwd = JsString::from(temp.path().to_str().expect("utf-8 test path"));
    fs::create_dir_all(temp.path().join("plans")).unwrap();
    let plan_path = temp.path().join("plans/ALT.md");
    fs::write(&plan_path, "- [ ] restore first\n- [ ] restore second\n").unwrap();
    fs::write(temp.path().join("ALT.md"), "- [ ] ROOT DECOY\n").unwrap();
    let sessions_path_buf = temp.path().join("sessions");
    fs::create_dir_all(&sessions_path_buf).unwrap();
    let sessions_path = JsString::from(sessions_path_buf.to_str().expect("utf-8 session path"));

    let first = SessionManager::in_memory(Some(&cwd), None).unwrap();
    let harness = load_run_plan_harness(&cwd.to_utf8().expect("utf-8 cwd"), first).await;
    emit_session_start(&harness).await;
    harness.run_command("run-plan", "plans/ALT.md").await.unwrap();
    let started = calls_json(&harness.take_calls());
    let active = started["appendEntry"][0][1].clone();

    // Reopen a persisted session that holds the entry the command wrote.
    let mut session = SessionManager::create(&cwd, Some(&sessions_path), None).unwrap();
    session
        .append_custom_entry(&JsString::from("run-plan:active"), Some(active))
        .unwrap();
    session.persist_for_recovery().unwrap();
    let session_file = session.get_session_file().cloned().expect("persisted session path");
    let reopened = SessionManager::open(&session_file, Some(&sessions_path), None).unwrap();
    let harness = load_run_plan_harness(&cwd.to_utf8().expect("utf-8 cwd"), reopened).await;
    emit_session_start(&harness).await;
    fs::write(&plan_path, "- [x] restore first\n- [ ] restore second\n").unwrap();
    emit_agent_settled(&harness).await;
    let resumed = calls_json(&harness.take_calls());

    assert_eq!(
        resumed["sendUserMessage"][0][0],
        json!(
            "restore second\n\n[run-plan: Do not read plans/ALT.md. Work on this selected item, then check off that exact item in plans/ALT.md when it is resolved.]"
        )
    );
    process_env::clear();
}

#[test]
fn find_next_plan_item_skips_checked_items() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("PLAN.md");
    fs::write(
        &path,
        [
            "- [x] Done item",
            "* [X] Also done",
            "- [ ]   ",
            "- [ ] First open item",
            "* [ ] Second open item",
        ]
        .join("\n"),
    )
    .unwrap();
    assert_eq!(
        pi_coding_agent::bundled_extensions::run_plan::find_next_plan_item(&JsString::from(
            path.to_str().expect("utf-8 test path")
        ))
        .unwrap(),
        Some(JsString::from("First open item"))
    );

    fs::write(&path, "- [x] Done item\n* [X] Also done\n").unwrap();
    assert_eq!(
        pi_coding_agent::bundled_extensions::run_plan::find_next_plan_item(&JsString::from(
            path.to_str().expect("utf-8 test path")
        ))
        .unwrap(),
        None
    );
}

// Shared support is compiled once per integration target.
#[path = "support/bundled_extensions.rs"]
pub mod shared_bundled_extensions;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
