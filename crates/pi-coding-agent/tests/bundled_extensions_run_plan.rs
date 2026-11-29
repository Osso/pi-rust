//! Differential coverage for the `run-plan` bundled extension.

use pi_js_compat::js_json::JsString;
#[path = "support/bundled_extension_commands.rs"]
mod command_support;
use crate::shared_bundled_extensions as support;
use crate::shared_oracle as oracle;

use std::fs;
use std::sync::Arc;

use pi_coding_agent::core::extensions::types::{AgentSettledEvent, ExtensionContextActions};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json as json;
use pi_js_compat::process_env;
use support::{Harness, RecordingUi, calls_json};
use tempfile::TempDir;

static PLAN_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn oracle_for(module: &str) -> oracle::TsOracle {
    oracle::TsOracle::spawn("bundled-extensions-oracle.ts", module)
}

fn plan_env() -> pi_js_compat::js_json::JsValue {
    json!({
        "PLAN_FILE": process_env::get("PLAN_FILE"),
        "PLAN_PATH": process_env::get("PLAN_PATH"),
        "PI_PLAN_FILE": process_env::get("PI_PLAN_FILE"),
        "PI_PLAN_PATH": process_env::get("PI_PLAN_PATH"),
    })
}

#[tokio::test]
async fn run_plan_matches_typescript() {
    let _env_guard = PLAN_ENV_LOCK.lock().await;
    let temp = TempDir::new().expect("temp dir");
    let cwd = temp.path().to_str().expect("utf-8 test path").to_owned();
    let plan_path = temp.path().join("PLAN.md");
    let alt_path = temp.path().join("ALT.md");
    fs::write(
        &plan_path,
        "- [x] Done item\n* [X] Also done\n- [ ]   \n- [ ] First open item\n* [ ] Second open item\n",
    )
    .unwrap();
    fs::write(&alt_path, "* [ ] Alternate plan\n").unwrap();
    fs::write(temp.path().join("notes.txt"), "- [ ] Ignored\n").unwrap();

    let mut oracle = oracle_for("packages/coding-agent/extensions/run-plan/src/index.ts");
    let entries = json!([{
        "type": "custom",
        "customType": "run-plan:active",
        "data": {"file": "PLAN.md", "path": plan_path.to_str().expect("utf-8 test path")}
    }]);
    let response = oracle.request(&json!({
        "id": 1,
        "extension": "run-plan",
        "steps": [
            {"op": "registrations"},
            {"op": "event", "name": "session_start", "event": {}, "cwd": cwd},
            {"op": "env"},
            {"op": "command", "name": "run-plan", "args": "", "cwd": cwd},
            {"op": "env"},
            {"op": "event", "name": "agent_end", "event": {}, "cwd": cwd},
            {"op": "event", "name": "agent_settled", "event": {}, "cwd": cwd},
            {"op": "event", "name": "agent_end", "event": {"sessionContinuation": "cwd_relocation"}, "cwd": cwd},
            {"op": "completions", "name": "run-plan", "prefix": "", "cwd": cwd, "preserveProcessCwd": true},
            {"op": "command", "name": "run-plan", "args": "ALT.md", "cwd": cwd},
            {"op": "command", "name": "run-plan", "args": alt_path.to_str().expect("utf-8 test path"), "cwd": cwd},
            {"op": "command", "name": "run-plan", "args": "MISSING.md", "cwd": cwd},
            {"op": "command", "name": "run-plan", "args": "", "cwd": cwd, "idle": false},
            {"op": "event", "name": "session_start", "event": {}, "cwd": cwd, "entries": entries},
            {"op": "env"},
            {"op": "event", "name": "agent_end", "event": {}, "cwd": cwd},
            {"op": "event", "name": "agent_settled", "event": {}, "cwd": cwd}
        ]
    }));
    assert_eq!(
        response["ok"],
        pi_js_compat::js_json::JsValue::Bool(true),
        "{response:?}"
    );
    let steps = response["output"]["steps"].as_array().unwrap();

    let previous_dir = std::env::current_dir().unwrap();
    assert_ne!(previous_dir.to_str(), Some(cwd.as_str()));

    let harness = Harness::load_full(
        &cwd,
        Arc::new(std::sync::Mutex::new(
            SessionManager::in_memory(Some(&JsString::from(&cwd)), None).unwrap(),
        )),
        Arc::new(RecordingUi::default()),
        None,
        pi_coding_agent::bundled_extensions::run_plan::run_plan_extension,
    )
    .await;

    assert_eq!(harness.registrations(), steps[0]["result"]);
    emit_session_start(&harness).await;
    assert_eq!(calls_json(&harness.take_calls()), steps[1]["calls"]);
    assert_eq!(plan_env(), steps[2]["result"]);

    harness.run_command("run-plan", "").await.unwrap();
    assert_eq!(calls_json(&harness.take_calls()), steps[3]["calls"]);
    assert_eq!(plan_env(), steps[4]["result"]);

    emit_agent_end(&harness, json!({})).await;
    assert_eq!(calls_json(&harness.take_calls()), steps[5]["calls"]);
    emit_agent_settled(&harness).await;
    assert_eq!(calls_json(&harness.take_calls()), steps[6]["calls"]);
    emit_agent_end(&harness, json!({"sessionContinuation": "cwd_relocation"})).await;
    assert_eq!(calls_json(&harness.take_calls()), steps[7]["calls"]);

    let completions = harness
        .command("run-plan")
        .get_argument_completions
        .expect("run-plan completions");
    let completions = completions(&"".into()).unwrap().unwrap_or_default();
    assert_eq!(json!(completions), steps[8]["result"]);

    harness.run_command("run-plan", "ALT.md").await.unwrap();
    assert_eq!(calls_json(&harness.take_calls()), steps[9]["calls"]);
    harness
        .run_command("run-plan", alt_path.to_str().expect("utf-8 test path"))
        .await
        .unwrap();
    assert_eq!(calls_json(&harness.take_calls()), steps[10]["calls"]);

    let error = harness.run_command("run-plan", "MISSING.md").await.unwrap_err();
    assert_eq!(
        pi_js_compat::js_json::JsValue::String(error.message),
        steps[11]["error"]["message"]
    );

    assert_run_plan_non_idle_rejection(&harness, steps).await;

    assert_restored_run_plan(&cwd, &plan_path, steps).await;
}

async fn assert_run_plan_non_idle_rejection(harness: &Harness, steps: &[pi_js_compat::js_json::JsValue]) {
    let mut idle_runner = harness.runner.clone();
    idle_runner
        .bind_core(
            support::actions(&harness.calls),
            ExtensionContextActions {
                is_idle: Arc::new(|| false),
                ..support::context_actions(&harness.calls, None)
            },
            None,
        )
        .unwrap();
    let handler = harness.command("run-plan").handler;
    let error = handler("".to_owned().into(), idle_runner.create_command_context())
        .await
        .unwrap_err();
    assert_eq!(
        pi_js_compat::js_json::JsValue::String(error.message),
        steps[12]["error"]["message"]
    );
    assert_eq!(calls_json(&harness.take_calls()), steps[12]["calls"]);
}

async fn assert_restored_run_plan(cwd: &str, plan_path: &std::path::Path, steps: &[pi_js_compat::js_json::JsValue]) {
    process_env::clear();
    let mut restored_manager = SessionManager::in_memory(Some(&JsString::from(cwd)), None).unwrap();
    restored_manager
        .append_custom_entry(
            &JsString::from("run-plan:active"),
            Some(json!({"file": "PLAN.md", "path": plan_path.to_str().expect("utf-8 test path")})),
        )
        .unwrap();
    let restored = Harness::load_full(
        cwd,
        Arc::new(std::sync::Mutex::new(restored_manager)),
        Arc::new(RecordingUi::default()),
        None,
        pi_coding_agent::bundled_extensions::run_plan::run_plan_extension,
    )
    .await;
    emit_session_start(&restored).await;
    assert_eq!(plan_env(), steps[14]["result"]);
    emit_agent_end(&restored, json!({})).await;
    assert_eq!(calls_json(&restored.take_calls()), steps[15]["calls"]);
    emit_agent_settled(&restored).await;
    assert_eq!(calls_json(&restored.take_calls()), steps[16]["calls"]);

    process_env::clear();
}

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
async fn run_plan_persists_cleared_state_when_reused_command_finds_no_items() {
    let _env_guard = PLAN_ENV_LOCK.lock().await;
    process_env::clear();
    let temp = TempDir::new().expect("temp dir");
    let cwd_path = JsString::from(temp.path().to_str().expect("utf-8 test path"));
    let cwd = cwd_path.to_utf8().expect("scalar cwd");
    let plan_path = JsString::from(temp.path().join("PLAN.md").to_str().expect("utf-8 plan path"));
    fs::write(
        pi_js_compat::js_json::encode_node_utf8(&plan_path),
        "- [x] Original task\n",
    )
    .unwrap();
    let session_dir = JsString::from(temp.path().join("sessions").to_str().expect("utf-8 session path"));
    fs::create_dir_all(pi_js_compat::js_json::encode_node_utf8(&session_dir)).unwrap();
    let active_data = json!({"file":"PLAN.md","path":plan_path});
    let frozen_entries = json!([{
        "type":"custom",
        "customType":"run-plan:active",
        "data":active_data
    }]);

    let mut source = oracle_for("packages/coding-agent/extensions/run-plan/src/index.ts");
    let frozen = source.request(&json!({
        "id": 1,
        "extension": "run-plan",
        "steps": [
            {"op":"event","name":"session_start","event":{},"cwd":cwd,"entries":frozen_entries},
            {"op":"command","name":"run-plan","args":"","cwd":cwd}
        ]
    }));
    assert_eq!(frozen["ok"], json!(true), "{frozen:?}");
    let frozen_steps = frozen["output"]["steps"].as_array().unwrap();
    assert_eq!(
        frozen_steps[1]["calls"]["appendEntry"],
        json!([["run-plan:active", null]])
    );
    assert_eq!(
        frozen_steps[1]["calls"]["notify"],
        json!([["No unchecked items in PLAN.md", "info"]])
    );

    let mut session_manager = SessionManager::create(&cwd_path, Some(&session_dir), None).unwrap();
    session_manager
        .append_custom_entry(&JsString::from("run-plan:active"), Some(active_data))
        .unwrap();
    session_manager.persist_for_recovery().unwrap();
    let session_file = session_manager
        .get_session_file()
        .cloned()
        .expect("persisted session path");
    let shared_manager = Arc::new(std::sync::Mutex::new(session_manager));
    let harness = Harness::load_full(
        &cwd,
        Arc::clone(&shared_manager),
        Arc::new(RecordingUi::default()),
        None,
        pi_coding_agent::bundled_extensions::run_plan::run_plan_extension,
    )
    .await;
    emit_session_start(&harness).await;

    harness.run_command("run-plan", "").await.unwrap();
    let native_calls = harness.take_calls();
    assert_eq!(
        calls_json(&native_calls)["appendEntry"],
        frozen_steps[1]["calls"]["appendEntry"]
    );
    assert_eq!(calls_json(&native_calls)["notify"], frozen_steps[1]["calls"]["notify"]);
    assert!(
        calls_json(&native_calls)["sendUserMessage"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let frozen_call = &frozen_steps[1]["calls"]["appendEntry"][0];
    let frozen_type = frozen_call[0].as_string().expect("custom type").clone();
    let frozen_data = frozen_call[1].clone();
    assert_eq!(frozen_data, pi_js_compat::js_json::JsValue::Null);
    shared_manager
        .lock()
        .unwrap()
        .append_custom_entry(&frozen_type, Some(frozen_data))
        .unwrap();
    shared_manager.lock().unwrap().persist_for_recovery().unwrap();

    assert_cleared_plan_stays_inactive(
        &plan_path,
        &session_file,
        &session_dir,
        &cwd,
        &native_calls,
        &mut source,
    )
    .await;
    process_env::clear();
}

async fn assert_cleared_plan_stays_inactive(
    plan_path: &JsString,
    session_file: &JsString,
    session_dir: &JsString,
    cwd: &str,
    native_calls: &support::Calls,
    source: &mut oracle::TsOracle,
) {
    fs::write(
        pi_js_compat::js_json::encode_node_utf8(plan_path),
        "- [x] Original task\n- [ ] Newly added task\n",
    )
    .unwrap();
    let rust_reloaded = SessionManager::open(session_file, Some(session_dir), None).unwrap();
    let reloaded = load_run_plan_harness(cwd, rust_reloaded).await;
    emit_session_start(&reloaded).await;
    emit_agent_settled(&reloaded).await;
    assert!(
        calls_json(&reloaded.take_calls())["sendUserMessage"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let (native_type, native_data) = native_calls.append_entry.first().cloned().expect("native clear entry");
    let frozen_read = source.request(&json!({
        "id": 2,
        "extension": "run-plan",
        "steps": [
            {"op":"event","name":"session_start","event":{},"cwd":cwd,"entries":[{
                "type":"custom","customType":native_type,"data":native_data
            }]},
            {"op":"event","name":"agent_settled","event":{},"cwd":cwd}
        ]
    }));
    assert_eq!(frozen_read["ok"], json!(true), "{frozen_read:?}");
    assert!(
        frozen_read["output"]["steps"][1]["calls"]["sendUserMessage"]
            .as_array()
            .unwrap()
            .is_empty()
    );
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
#[path = "support/oracle.rs"]
pub mod shared_oracle;
