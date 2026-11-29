//! Differential and behavioral coverage for the small command/tool bundled extensions.

use pi_js_compat::js_json::JsString;
#[path = "support/bundled_extension_commands.rs"]
mod command_support;
use crate::shared_bundled_extensions as support;
use crate::shared_oracle as oracle;
#[path = "support/bundled_extension_tool.rs"]
mod tool_support;

use std::sync::{Arc, Mutex};

use pi_coding_agent::core::event_bus::EventBus;
use pi_coding_agent::core::extensions::types::{
    BoxFuture, CloseTranscriptHandler, ExtensionEvent, ExtensionMode, HandlerError, NotifyType, SessionShutdownEvent,
    SessionShutdownReason, SessionStartEvent, SessionStartReason,
};
use pi_coding_agent::core::session_control_db::{
    WritableSessionMetadata, read_session_metadata, write_session_metadata,
};
use pi_coding_agent::core::session_manager::{NewSessionOptions, SessionManager, SetMetadataControlDbPathOptions};
use pi_js_compat::js_json as json;
use support::{Calls, Harness, RecordingUi, calls_json};
use tempfile::TempDir;

fn oracle_for(module: &str) -> oracle::TsOracle {
    oracle::TsOracle::spawn("bundled-extensions-oracle.ts", module)
}

#[tokio::test]
async fn self_restart_matches_typescript() {
    let mut oracle = oracle_for("packages/coding-agent/extensions/self-restart/src/index.ts");
    let response = oracle.request(&json!({
        "id": 1,
        "extension": "self-restart",
        "steps": [
            {"op": "registrations"},
            {"op": "command", "name": "restart", "args": ""},
            {"op": "tool", "name": "restart_self", "params": {}}
        ]
    }));
    assert_eq!(
        response["ok"],
        pi_js_compat::js_json::JsValue::Bool(true),
        "{response:?}"
    );

    let harness = Harness::load("/tmp", Arc::new(RecordingUi::default()), |api| {
        pi_coding_agent::bundled_extensions::self_restart::self_restart_extension(api)
    })
    .await;

    assert_eq!(harness.registrations(), response["output"]["steps"][0]["result"]);
    harness.run_command("restart", "").await.unwrap();
    assert_eq!(
        calls_json(&harness.take_calls()),
        response["output"]["steps"][1]["calls"]
    );

    let tool = harness.tool("restart_self");
    let result = (tool.execute)("call-1".to_owned(), json!({}), None, None, Some(harness.context()))
        .await
        .unwrap();
    assert_eq!(json!(result), response["output"]["steps"][2]["result"]);
    assert_eq!(
        calls_json(&harness.take_calls()),
        response["output"]["steps"][2]["calls"]
    );
}

#[tokio::test]
async fn spec_validation_matches_typescript() {
    let mut oracle = oracle_for("packages/coding-agent/extensions/spec-validation/src/index.ts");
    let response = oracle.request(&json!({
        "id": 2,
        "extension": "spec-validation",
        "steps": [
            {"op": "registrations"},
            {"op": "command", "name": "spec-validation", "args": "", "idle": true},
            {"op": "command", "name": "spec-validation", "args": "", "idle": false}
        ]
    }));
    assert_eq!(
        response["ok"],
        pi_js_compat::js_json::JsValue::Bool(true),
        "{response:?}"
    );

    let harness = Harness::load("/tmp", Arc::new(RecordingUi::default()), |api| {
        pi_coding_agent::bundled_extensions::spec_validation::spec_validation_extension(api)
    })
    .await;

    assert_eq!(harness.registrations(), response["output"]["steps"][0]["result"]);
    harness.run_command("spec-validation", "").await.unwrap();
    assert_eq!(
        calls_json(&harness.take_calls()),
        response["output"]["steps"][1]["calls"]
    );

    let harness = Harness::load("/tmp", Arc::new(RecordingUi::default()), |api| {
        pi_coding_agent::bundled_extensions::spec_validation::spec_validation_extension(api)
    })
    .await;
    let mut runner = harness.runner.clone();
    let idle_actions = support::context_actions(&harness.calls, None);
    runner
        .bind_core(
            support::actions(&harness.calls),
            pi_coding_agent::core::extensions::types::ExtensionContextActions {
                is_idle: Arc::new(|| false),
                ..idle_actions
            },
            None,
        )
        .unwrap();
    let handler = harness.command("spec-validation").handler;
    let error = handler("".to_owned().into(), runner.create_command_context())
        .await
        .unwrap_err();
    assert_eq!(
        pi_js_compat::js_json::JsValue::String(error.message),
        response["output"]["steps"][2]["error"]["message"]
    );
    assert_eq!(
        calls_json(&harness.take_calls()),
        response["output"]["steps"][2]["calls"]
    );
}

#[tokio::test]
async fn session_id_matches_typescript() {
    let manager = Arc::new(std::sync::Mutex::new(
        SessionManager::in_memory(Some(&JsString::from("/tmp")), None).unwrap(),
    ));
    let harness = Harness::load_full(
        "/tmp",
        Arc::clone(&manager),
        Arc::new(RecordingUi::default()),
        None,
        pi_coding_agent::bundled_extensions::session_id::session_id_extension,
    )
    .await;
    let session_id = manager.lock().unwrap().get_session_id().to_owned();

    let mut oracle = oracle_for("packages/coding-agent/extensions/session-id/src/index.ts");
    let response = oracle.request(&json!({
        "id": 3,
        "extension": "session-id",
        "steps": [
            {"op": "registrations"},
            {"op": "command", "name": "session-id", "args": "", "sessionId": session_id}
        ]
    }));
    assert_eq!(
        response["ok"],
        pi_js_compat::js_json::JsValue::Bool(true),
        "{response:?}"
    );

    assert_eq!(harness.registrations(), response["output"]["steps"][0]["result"]);
    harness.run_command("session-id", "").await.unwrap();
    assert_eq!(
        calls_json(&harness.take_calls()),
        response["output"]["steps"][1]["calls"]
    );
}

#[tokio::test]
async fn session_archive_matches_typescript() {
    let temp = TempDir::new().expect("temp dir");
    let db_path = temp.path().join("control.sqlite");
    let db_path = db_path.to_str().expect("utf-8 test path").to_owned();
    let (manager, session_file) = persisted_archive_fixture(&temp, &db_path);

    let harness = Harness::load_full(
        temp.path().to_str().expect("utf-8 test path"),
        Arc::clone(&manager),
        Arc::new(RecordingUi::default()),
        Some(db_path.clone()),
        pi_coding_agent::bundled_extensions::session_archive::session_archive_extension,
    )
    .await;

    let mut oracle = oracle_for("session-names:packages/coding-agent/extensions/session-archive/src/index.ts");
    let response = oracle.request(&json!({
        "id": 4,
        "extension": "session-archive",
        "steps": [
            {"op": "registrations"},
            {"op": "command", "name": "archive", "args": "", "controlDbPath": db_path, "sessionFile": session_file},
            {"op": "command", "name": "archive", "args": "now", "controlDbPath": db_path, "sessionFile": session_file}
        ]
    }));
    assert_eq!(
        response["ok"],
        pi_js_compat::js_json::JsValue::Bool(true),
        "{response:?}"
    );
    assert_eq!(harness.registrations(), response["output"]["steps"][0]["result"]);
    for step in response["output"]["steps"].as_array().unwrap() {
        assert_eq!(step["error"], pi_js_compat::js_json::JsValue::Null, "{response:?}");
    }
    harness.run_command("archive", "").await.unwrap();
    assert_eq!(
        calls_json(&harness.take_calls()),
        response["output"]["steps"][1]["calls"]
    );
    assert_ne!(
        read_session_metadata(&db_path, &session_file)
            .unwrap()
            .unwrap()
            .is_archived,
        Some(true)
    );
    assert!(
        std::path::Path::new(&session_file.to_utf8().expect("utf-8 test path")).exists(),
        "quit action must be deferred"
    );
    harness.run_command("archive", "now").await.unwrap();
    assert_eq!(
        calls_json(&harness.take_calls()),
        response["output"]["steps"][2]["calls"]
    );
    use pi_coding_agent::core::extensions::types::{ExtensionEvent, SessionShutdownEvent, SessionShutdownReason};
    manager
        .lock()
        .unwrap()
        .append_message(
            pi_js_compat::js_json::from_value(&json!({"role":"user","content":"last write before quit","timestamp":1}))
                .unwrap(),
        )
        .unwrap();
    manager.lock().unwrap().persist_for_recovery().unwrap();
    harness
        .runner
        .emit(&mut ExtensionEvent::SessionShutdown(SessionShutdownEvent {
            reason: SessionShutdownReason::Quit,
            target_session_file: None,
            close_transcript: None,
        }))
        .await;
    let archived = format!("{}.zst", session_file.to_utf8().expect("utf-8 test path"));
    assert!(
        pi_coding_agent::core::session_transcript::read_session_transcript_text(&archived)
            .unwrap()
            .contains("last write before quit")
    );
    assert!(!std::path::Path::new(&session_file.to_utf8().expect("utf-8 test path")).exists());
    assert!(std::path::Path::new(&archived).exists());
    assert_eq!(
        read_session_metadata(&db_path, &archived).unwrap().unwrap().is_archived,
        Some(true)
    );
    harness
        .runner
        .emit(&mut ExtensionEvent::SessionShutdown(SessionShutdownEvent {
            reason: SessionShutdownReason::Quit,
            target_session_file: None,
            close_transcript: None,
        }))
        .await;
}

fn persisted_archive_fixture(temp: &TempDir, db_path: &str) -> (Arc<Mutex<SessionManager>>, JsString) {
    let mut manager = SessionManager::create(
        &JsString::from(temp.path().to_str().expect("utf-8 test path")),
        Some(&JsString::from(temp.path().to_str().expect("utf-8 test path"))),
        None,
    )
    .unwrap();
    manager.persist_for_recovery().unwrap();
    let session_file = manager.get_session_file().unwrap().to_owned();
    write_session_metadata(
        db_path,
        &WritableSessionMetadata {
            session_path: session_file.clone(),
            id: manager.get_session_id().to_owned(),
            cwd: temp.path().to_str().expect("utf-8 test path").to_owned().into(),
            name: None,
            parent_session_path: None,
            archived_at: None,
            is_archived: None,
            is_subagent: None,
            subagent_name: None,
            model_provider: None,
            model_id: None,
            thinking_level: None,
            created_at: "2026-07-11T00:00:00.000Z".to_owned().into(),
            modified_at: "2026-07-11T00:00:00.000Z".to_owned().into(),
            message_count: 1,
            first_message: "hello".to_owned().into(),
        },
    )
    .unwrap();

    manager
        .set_metadata_control_db_path(
            Some(&JsString::from(db_path)),
            SetMetadataControlDbPathOptions::default(),
        )
        .unwrap();
    let manager = Arc::new(std::sync::Mutex::new(manager));
    (manager, session_file)
}

#[tokio::test]
async fn session_archive_requires_transcript_file_before_handling_commands() {
    let temp = TempDir::new().unwrap();
    let cwd = temp.path().to_str().expect("utf-8 test path").to_owned();
    let cwd_value = JsString::from(&cwd);
    let manager = SessionManager::create(&cwd_value, Some(&cwd_value), None).unwrap();
    let session_file = manager.get_session_file().unwrap().to_owned();
    let encoded_session_file = pi_js_compat::js_json::encode_node_utf8(&session_file);
    assert!(
        !std::path::Path::new(&encoded_session_file).exists(),
        "new session should have a path before its first transcript write"
    );
    let db_path = temp.path().join("control.sqlite").to_str().unwrap().to_owned();

    let harness = Harness::load_full(
        &cwd,
        Arc::new(Mutex::new(manager)),
        Arc::new(RecordingUi::default()),
        Some(db_path),
        pi_coding_agent::bundled_extensions::session_archive::session_archive_extension,
    )
    .await;

    for command in ["archive", "delete", "unarchive"] {
        harness.run_command(command, "").await.unwrap();
        let calls = harness.take_calls();
        assert_eq!(
            calls.notify,
            vec![(
                JsString::from("The current session is not persisted."),
                Some(NotifyType::Warning)
            )],
            "{command}"
        );
        assert_eq!(calls.shutdown, 0, "{command}");
        assert!(calls.confirms.is_empty(), "{command}");
    }
    assert!(
        !std::path::Path::new(&encoded_session_file).exists(),
        "commands must not create the transcript"
    );
}

#[tokio::test]
async fn session_archive_delete_waits_for_transcript_close_before_deleting() {
    use pi_coding_agent::core::extensions::types::{ExtensionEvent, SessionShutdownEvent, SessionShutdownReason};

    let temp = TempDir::new().unwrap();
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let cwd_text = cwd.to_utf8().unwrap();
    let session_dir = JsString::from(temp.path().join("sessions").to_str().unwrap());
    let db_path = temp.path().join("control.sqlite").to_str().unwrap().to_owned();
    let db = JsString::from(&db_path);
    let mut manager = SessionManager::create(&cwd, Some(&session_dir), None).unwrap();
    manager.persist_for_recovery().unwrap();
    let session_file = manager.get_session_file().unwrap().clone();
    manager
        .set_metadata_control_db_path(Some(&db), SetMetadataControlDbPathOptions::default())
        .unwrap();
    let session_manager = Arc::new(Mutex::new(manager));
    let ui = Arc::new(RecordingUi::default());
    *ui.confirmed.lock().unwrap() = true;
    let harness = Harness::load_full(
        &cwd_text,
        session_manager,
        ui,
        Some(db_path),
        pi_coding_agent::bundled_extensions::session_archive::session_archive_extension,
    )
    .await;
    harness.run_command("delete", "").await.unwrap();

    let close_started = Arc::new(tokio::sync::Notify::new());
    let close_release = Arc::new(tokio::sync::Notify::new());
    let callback_started = Arc::clone(&close_started);
    let callback_release = Arc::clone(&close_release);
    let close_transcript: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync> = Arc::new(move || {
        let started = Arc::clone(&callback_started);
        let release = Arc::clone(&callback_release);
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
        })
    });
    let mut event = ExtensionEvent::SessionShutdown(SessionShutdownEvent {
        reason: SessionShutdownReason::Quit,
        target_session_file: None,
        close_transcript: Some(close_transcript),
    });
    let runner = harness.runner.clone();
    let shutdown = tokio::spawn(async move { runner.emit(&mut event).await });
    let close_started_before_timeout =
        tokio::time::timeout(std::time::Duration::from_secs(2), close_started.notified())
            .await
            .is_ok();
    let file_exists_while_closing = std::path::Path::new(&session_file.to_utf8().unwrap()).exists();
    close_release.notify_one();
    shutdown.await.unwrap();
    let file_exists_after_shutdown = std::path::Path::new(&session_file.to_utf8().unwrap()).exists();

    assert!(close_started_before_timeout, "delete must invoke closeTranscript");
    assert!(file_exists_while_closing, "delete must wait for closeTranscript");
    assert!(!file_exists_after_shutdown, "delete follows transcript closure");
}

#[tokio::test]
async fn debug_matches_typescript() {
    let ui = Arc::new(RecordingUi::default());
    let controller_calls: Arc<Mutex<Calls>> = ui.calls();
    let manager = Arc::new(std::sync::Mutex::new(
        SessionManager::in_memory(Some(&JsString::from("/tmp")), None).unwrap(),
    ));
    let harness = Harness::load_full("/tmp", Arc::clone(&manager), Arc::clone(&ui), None, move |api| {
        pi_coding_agent::bundled_extensions::debug::debug_extension(
            api,
            Arc::new(move || Arc::new(RecordingDebugRepl(Arc::clone(&controller_calls)))),
        )
    })
    .await;
    let session_id = manager.lock().unwrap().get_session_id().to_owned();

    let mut oracle = oracle_for("packages/coding-agent/extensions/debug/src/index.ts");
    let response = oracle.request(&json!({
        "id": 5,
        "extension": "debug",
        "steps": [
            {"op": "registrations"},
            {"op": "command", "name": "debug", "args": "", "sessionId": session_id},
            {"op": "command", "name": "debug", "args": "off"},
            {"op": "command", "name": "debug", "args": "attach"}
        ]
    }));
    assert_eq!(
        response["ok"],
        pi_js_compat::js_json::JsValue::Bool(true),
        "{response:?}"
    );

    assert_eq!(harness.registrations(), response["output"]["steps"][0]["result"]);
    for (index, args) in ["", "off", "attach"].iter().enumerate() {
        harness.run_command("debug", args).await.unwrap();
        assert_eq!(
            calls_json(&harness.take_calls()),
            response["output"]["steps"][index + 1]["calls"],
            "step {index}"
        );
    }
}

#[tokio::test]
async fn t3_code_delegates_approval_only_in_rpc_mode() {
    const ENV_NAME: &str = "T3_PI_MCP_EXTENSION_PATH";
    const EXTENSION_PATH: &str = "/repo/extensions/t3-mcp";

    let previous = pi_js_compat::process_env::get(ENV_NAME);
    pi_js_compat::process_env::set(ENV_NAME, EXTENSION_PATH);

    let ui = Arc::new(RecordingUi::default());
    let tui_harness = Harness::load("/tmp", Arc::clone(&ui), |api| {
        pi_coding_agent::bundled_extensions::t3_code::t3_code_extension(api)
    })
    .await;
    let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Startup,
        previous_session_file: None,
    });
    tui_harness.runner.emit(&mut event).await;
    assert_eq!(tui_harness.extension.read().tool_approval_authority, None);

    let mut rpc_harness = Harness::load("/tmp", ui, |api| {
        pi_coding_agent::bundled_extensions::t3_code::t3_code_extension(api)
    })
    .await;
    rpc_harness.runner.set_ui_context(None, ExtensionMode::Rpc);
    let mut event = ExtensionEvent::SessionStart(SessionStartEvent {
        reason: SessionStartReason::Startup,
        previous_session_file: None,
    });
    rpc_harness.runner.emit(&mut event).await;
    assert_eq!(
        rpc_harness.extension.read().tool_approval_authority,
        Some(EXTENSION_PATH.into())
    );

    match previous {
        Some(value) => pi_js_compat::process_env::set(ENV_NAME, &value),
        None => pi_js_compat::process_env::remove(ENV_NAME),
    }
}

#[tokio::test]
async fn registers_all_small_extensions_under_source_ids() {
    let mut registry = pi_coding_agent::core::extensions::loader::ExtensionRegistry::new();
    pi_coding_agent::bundled_extensions::register_small_extensions(
        &mut registry,
        &pi_coding_agent::bundled_extensions::SmallExtensionsOptions {
            get_debug_repl: Arc::new(|| Arc::new(RecordingDebugRepl(Arc::new(Mutex::new(Calls::default()))))),
            multi_agent_store: None,
            fast_mode_authority: pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority::new(),
            fetch: None,
        },
    );
    // Registration order follows `main.ts` `createFirstPartyExtensionFactories`.
    let actual = registry
        .ids()
        .iter()
        .map(|id| id.to_utf8().expect("UTF-8 extension id"))
        .collect::<Vec<_>>();
    let expected = vec![
        "<first-party:approval-controls>",
        "<first-party:ask-secret>",
        "<first-party:browser-cli>",
        "<first-party:claude-bash-hook>",
        "<first-party:claude-memory-enrich>",
        "<first-party:claude-memory-session-end>",
        "<first-party:codex-daybreak>",
        "<first-party:codex-fast>",
        "<first-party:codex-image-generation>",
        "<first-party:codex-usage>",
        "<first-party:codex-web-search>",
        "<first-party:debug>",
        "<first-party:docs-tree-context>",
        "<first-party:default-footer>",
        "<first-party:effort>",
        "<first-party:exit-command>",
        "<first-party:loop>",
        "<first-party:periodic-checks>",
        "<first-party:supervisor-session>",
        "<first-party:run-plan>",
        "<first-party:safe>",
        "<first-party:spec-validation>",
        "<first-party:session-archive>",
        "<first-party:session-autoname>",
        "<first-party:self-restart>",
        "<first-party:session-id>",
        "<first-party:t3-code>",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    assert_eq!(actual, expected);
    let (extensions, errors) = registry
        .load_registered(
            &[],
            &JsString::from("/tmp"),
            Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
            pi_coding_agent::core::extensions::create_extension_runtime(),
        )
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(extensions.len(), 27);
    assert_small_extension_tools_and_commands(&extensions);
}

fn assert_small_extension_tools_and_commands(extensions: &[pi_coding_agent::core::extensions::Extension]) {
    let tool_names: Vec<String> = extensions
        .iter()
        .flat_map(|extension| extension.read().tools.keys().cloned().collect::<Vec<_>>())
        .collect();
    let browser_available =
        pi_coding_agent::utils::executable::is_executable_available(&"browser-cli".into(), &Default::default())
            .expect("executable lookup");
    let expected_tools: Vec<&str> = [
        "ask_secret",
        "browser-cli",
        "image_gen",
        "web_search",
        "loop",
        "set_session_name",
        "restart_self",
    ]
    .into_iter()
    .filter(|name| *name != "browser-cli" || browser_available)
    .collect();
    assert_eq!(tool_names, expected_tools);
    let command_names: Vec<JsString> = extensions
        .iter()
        .flat_map(|extension| extension.read().commands.keys().cloned().collect::<Vec<_>>())
        .collect();
    assert_eq!(
        command_names,
        vec![
            "approvals",
            "sandbox",
            "daybreak",
            "fast",
            "usage",
            "debug",
            "multi-agent",
            "effort",
            "exit",
            "loop",
            "periodic-checks",
            "ask",
            "run-plan",
            "safe",
            "spec-validation",
            "unarchive",
            "archive",
            "delete",
            "restart",
            "session-id",
        ]
    );
}

struct RecordingDebugRepl(Arc<Mutex<Calls>>);

impl pi_coding_agent::bundled_extensions::debug::DebugReplController for RecordingDebugRepl {
    fn enable(&self, session_id: &JsString) -> BoxFuture<'static, Result<JsString, HandlerError>> {
        let session_id = session_id.to_owned();
        let calls = Arc::clone(&self.0);
        Box::pin(async move {
            calls
                .lock()
                .unwrap()
                .debug
                .push(("enable".to_owned().into(), Some(session_id.clone())));
            Ok(JsString::join([JsString::from("debug "), session_id], ""))
        })
    }

    fn disable(&self) -> BoxFuture<'static, Result<(), HandlerError>> {
        let calls = Arc::clone(&self.0);
        Box::pin(async move {
            calls.lock().unwrap().debug.push(("disable".to_owned().into(), None));
            Ok(())
        })
    }
}

#[test]
fn archive_command_rejects_missing_control_db() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let harness = Harness::load("/tmp", Arc::new(RecordingUi::default()), |api| {
            pi_coding_agent::bundled_extensions::session_archive::session_archive_extension(api)
        })
        .await;
        harness.run_command("archive", "").await.unwrap();
        let calls = harness.take_calls();
        assert_eq!(
            calls.notify,
            vec![(
                JsString::from("Session archive requires a control database."),
                Some(NotifyType::Error)
            )]
        );
    });
}

#[tokio::test]
async fn session_archive_delete_closes_transcript_child_before_quit() {
    use pi_coding_agent::core::extensions::types::ExtensionContextActions;
    use pi_coding_agent::core::multi_agent_store::{AgentLifecycle, AgentSnapshot, MultiAgentStore};

    let temp = TempDir::new().unwrap();
    let cwd = temp.path().to_str().unwrap();
    let db = temp.path().join("control.sqlite").display().to_string();
    let mut manager = SessionManager::create(&JsString::from(cwd), Some(&JsString::from(cwd)), None).unwrap();
    manager.persist_for_recovery().unwrap();
    manager
        .set_metadata_control_db_path(Some(&JsString::from(&db)), SetMetadataControlDbPathOptions::default())
        .unwrap();
    let session_path = manager.get_session_file().unwrap().clone();
    let session_id = manager.get_session_id().to_owned();
    let (child_session_path, child_session_id) = persist_archive_child(cwd, &db, &session_path);
    let child_session_path_value = JsString::from(child_session_path.as_str());
    let manager = Arc::new(Mutex::new(manager));

    let store = Arc::new(MultiAgentStore::new(Default::default()));
    let child: AgentSnapshot = pi_js_compat::js_json::from_value(&json!({
        "id":"worker","displayName":"Worker","agentType":"explore","lifecycle":"running","revision":1,
        "createdAt":"2026-10-21T00:00:00.000Z","updatedAt":"2026-10-21T00:00:00.000Z","cwd":"/tmp",
        "permission":{"policy":"on-request","narrowed":true},
        "transcript":{"sessionId":child_session_id,"path":child_session_path}
    }))
    .unwrap();
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    let child_json = pi_js_compat::js_json::to_value(&child).unwrap();
    let mut oracle = oracle_for("packages/coding-agent/extensions/session-archive/src/index.ts");
    let frozen = oracle.request(&json!({
        "id":5,"extension":"session-archive","steps":[{
            "op":"command","name":"delete","args":"","controlDbPath":db,
            "sessionFile":session_path,"sessionId":session_id,"activeAgents":[child_json],
            "confirmed":true,"closeAllResponse":[]
        }]
    }));
    assert_eq!(frozen["ok"], pi_js_compat::js_json::JsValue::Bool(true), "{frozen:?}");
    assert!(std::path::Path::new(&child_session_path).exists());
    assert!(read_session_metadata(&db, &child_session_path_value).unwrap().is_some());

    let ui = Arc::new(RecordingUi::default());
    *ui.confirmed.lock().unwrap() = true;
    let harness = Harness::load_full(
        cwd,
        Arc::clone(&manager),
        ui,
        Some(db.clone()),
        pi_coding_agent::bundled_extensions::session_archive::session_archive_extension,
    )
    .await;
    let store_for_context = Arc::clone(&store);
    let mut runner = harness.runner.clone();
    runner
        .bind_core(
            support::actions(&harness.calls),
            ExtensionContextActions {
                get_multi_agent_store: Some(Arc::new(move || Some(Arc::clone(&store_for_context)))),
                ..support::context_actions(&harness.calls, Some(db.clone()))
            },
            None,
        )
        .unwrap();

    let request_data = Arc::new(Mutex::new(None));
    let observed_request = Arc::clone(&request_data);
    let store_for_close = Arc::clone(&store);
    let subscription = register_archive_close_request(&harness, observed_request, store_for_close);

    let handler = harness.command("delete").handler;
    handler("".into(), runner.create_command_context()).await.unwrap();

    let calls = harness.take_calls();
    assert_eq!(calls_json(&calls), frozen["output"]["steps"][0]["calls"]);
    assert_eq!(
        calls.confirms,
        vec![(
            "Delete session?".into(),
            "Close the 1 running child agent, delete the current session and its child agent sessions, then quit."
                .into()
        )]
    );
    assert_eq!(calls.shutdown, 1);
    assert_eq!(
        request_data.lock().unwrap().as_ref(),
        Some(&frozen["output"]["steps"][0]["closeRequests"][0])
    );
    assert_eq!(store.get_agent(&child.id).unwrap().lifecycle, AgentLifecycle::Aborted);
    assert!(std::path::Path::new(&session_path.to_utf8().unwrap()).exists());
    assert!(std::path::Path::new(&child_session_path).exists());

    let close_transcript: CloseTranscriptHandler = Arc::new(|| Box::pin(async {}));
    let mut event = ExtensionEvent::SessionShutdown(SessionShutdownEvent {
        reason: SessionShutdownReason::Quit,
        target_session_file: None,
        close_transcript: Some(close_transcript),
    });
    runner.emit(&mut event).await;
    drop(subscription);
    assert!(!std::path::Path::new(&session_path.to_utf8().unwrap()).exists());
    assert!(!std::path::Path::new(&child_session_path).exists());
    assert!(read_session_metadata(&db, &session_path).unwrap().is_none());
    assert!(read_session_metadata(&db, &child_session_path_value).unwrap().is_none());
}

fn persist_archive_child(cwd: &str, db: &str, session_path: &JsString) -> (String, String) {
    let mut child_manager = SessionManager::create(
        &JsString::from(cwd),
        Some(&JsString::from(cwd)),
        Some(NewSessionOptions {
            parent_session: Some(session_path.clone()),
            is_subagent: true,
            subagent_name: Some("Worker".into()),
            ..Default::default()
        }),
    )
    .unwrap();
    child_manager
        .set_metadata_control_db_path(Some(&JsString::from(db)), SetMetadataControlDbPathOptions::default())
        .unwrap();
    child_manager.persist_for_recovery().unwrap();
    let child_session_path = child_manager.get_session_file().unwrap().to_utf8().unwrap();
    let child_session_id = child_manager.get_session_id().to_utf8().unwrap();
    drop(child_manager);
    (child_session_path, child_session_id)
}

fn register_archive_close_request(
    harness: &Harness,
    observed_request: Arc<Mutex<Option<pi_js_compat::js_json::JsValue>>>,
    store_for_close: Arc<pi_coding_agent::core::multi_agent_store::MultiAgentStore>,
) -> pi_coding_agent::core::event_bus::Subscription {
    use pi_coding_agent::core::multi_agent_store::AgentLifecycle;
    harness.event_bus.on_request(
        &"agents:close-all".into(),
        Arc::new(move |request| {
            *observed_request.lock().unwrap() = Some(request.data.clone());
            if let Some(mut child) = store_for_close.get_agent(&"worker".into()) {
                child.lifecycle = AgentLifecycle::Aborted;
                child.revision += 1;
                store_for_close
                    .publish_lifecycle_coordinator_snapshot(&child)
                    .map_err(|error| pi_js_compat::callback_error::CallbackError::new(error.message))?;
            }
            request.response = Some(Box::pin(async {
                Ok(pi_js_compat::js_json::JsValue::Array(Vec::new()))
            }));
            Ok(())
        }),
    )
}

#[tokio::test]
async fn session_archive_keeps_session_when_closed_children_still_run() {
    use pi_coding_agent::core::extensions::types::ExtensionContextActions;
    use pi_coding_agent::core::multi_agent_store::{AgentSnapshot, MultiAgentStore};

    let temp = TempDir::new().unwrap();
    let cwd = temp.path().to_str().unwrap();
    let db = temp.path().join("control.sqlite").display().to_string();
    let mut manager = SessionManager::create(&JsString::from(cwd), Some(&JsString::from(cwd)), None).unwrap();
    manager.persist_for_recovery().unwrap();
    manager
        .set_metadata_control_db_path(Some(&JsString::from(&db)), SetMetadataControlDbPathOptions::default())
        .unwrap();
    let session_path = manager.get_session_file().unwrap().clone();
    let manager = Arc::new(Mutex::new(manager));
    let session_id = manager.lock().unwrap().get_session_id().to_owned();

    let child: AgentSnapshot = pi_js_compat::js_json::from_value(&json!({
        "id":"worker","displayName":"Worker","agentType":"explore","lifecycle":"running","revision":1,
        "createdAt":"2026-10-21T00:00:00.000Z","updatedAt":"2026-10-21T00:00:00.000Z","cwd":"/tmp",
        "permission":{"policy":"on-request","narrowed":true},
        "transcript":{"sessionId":"worker-session","path":"/tmp/worker-session.jsonl"}
    }))
    .unwrap();
    let store = Arc::new(MultiAgentStore::new(Default::default()));
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    let child_json = pi_js_compat::js_json::to_value(&child).unwrap();
    let mut oracle = oracle_for("packages/coding-agent/extensions/session-archive/src/index.ts");
    let frozen = oracle.request(&json!({
        "id":6,"extension":"session-archive","steps":[{
            "op":"command","name":"delete","args":"","controlDbPath":db,
            "sessionFile":session_path,"sessionId":session_id,"activeAgents":[child_json],
            "confirmed":true,"closeAllResponse":[{"id":"worker","displayName":"Worker"}]
        }]
    }));
    assert_eq!(frozen["ok"], pi_js_compat::js_json::JsValue::Bool(true), "{frozen:?}");

    let ui = Arc::new(RecordingUi::default());
    *ui.confirmed.lock().unwrap() = true;
    let harness = Harness::load_full(
        cwd,
        Arc::clone(&manager),
        ui,
        Some(db.clone()),
        pi_coding_agent::bundled_extensions::session_archive::session_archive_extension,
    )
    .await;
    let store_for_context = Arc::clone(&store);
    let mut runner = harness.runner.clone();
    runner
        .bind_core(
            support::actions(&harness.calls),
            ExtensionContextActions {
                get_multi_agent_store: Some(Arc::new(move || Some(Arc::clone(&store_for_context)))),
                ..support::context_actions(&harness.calls, Some(db.clone()))
            },
            None,
        )
        .unwrap();
    let response = pi_js_compat::js_json::to_value(&vec![child]).unwrap();
    let request_data = Arc::new(Mutex::new(None));
    let observed_request = Arc::clone(&request_data);
    let _subscription = harness.event_bus.on_request(
        &"agents:close-all".into(),
        Arc::new(move |request| {
            *observed_request.lock().unwrap() = Some(request.data.clone());
            let response = response.clone();
            request.response = Some(Box::pin(async move { Ok(response) }));
            Ok(())
        }),
    );

    let handler = harness.command("delete").handler;
    handler("".into(), runner.create_command_context()).await.unwrap();

    let calls = harness.take_calls();
    assert_eq!(calls_json(&calls), frozen["output"]["steps"][0]["calls"]);
    assert_eq!(calls.shutdown, 0);
    assert_eq!(
        calls.notify,
        vec![(
            "Could not close Worker; the session was not deleted.".into(),
            Some(NotifyType::Error)
        )]
    );
    assert_eq!(
        request_data.lock().unwrap().as_ref(),
        Some(&frozen["output"]["steps"][0]["closeRequests"][0])
    );
    assert!(std::path::Path::new(&session_path.to_utf8().unwrap()).exists());
}

#[tokio::test]
async fn session_archive_command_branches_match_frozen() {
    use pi_coding_agent::core::extensions::types::{ExtensionEvent, SessionShutdownEvent, SessionShutdownReason};
    use pi_coding_agent::core::session_control_db::archive_session;
    let temp = TempDir::new().unwrap();
    let db = temp.path().join("control.sqlite").display().to_string();
    let mut manager = SessionManager::create(
        &JsString::from(temp.path().to_str().unwrap()),
        Some(&JsString::from(temp.path().to_str().unwrap())),
        None,
    )
    .unwrap();
    manager.persist_for_recovery().unwrap();
    manager
        .set_metadata_control_db_path(Some(&JsString::from(&db)), Default::default())
        .unwrap();
    let path = manager.get_session_file().unwrap().to_owned();
    let manager = Arc::new(Mutex::new(manager));
    assert_archive_command_modes(&manager, &db, &path).await;
    archive_session(&db, &path).unwrap();
    let harness = Harness::load_full(
        "/tmp",
        Arc::clone(&manager),
        Arc::new(RecordingUi::default()),
        Some(db.clone()),
        pi_coding_agent::bundled_extensions::session_archive::session_archive_extension,
    )
    .await;
    let mut oracle = oracle_for("packages/coding-agent/extensions/session-archive/src/index.ts");
    let response = oracle.request(&json!({"id":2,"extension":"session-archive","steps":[{"op":"command","name":"unarchive","controlDbPath":db,"sessionFile":path}]}));
    archive_session(&db, &path).unwrap();
    harness.run_command("unarchive", "").await.unwrap();
    assert_eq!(
        calls_json(&harness.take_calls()),
        response["output"]["steps"][0]["calls"]
    );
    assert_eq!(
        read_session_metadata(&db, &path).unwrap().unwrap().is_archived,
        Some(false)
    );
    assert_delete_child_counts(&manager, &db, &path, &mut oracle).await;
    let ui = Arc::new(RecordingUi::default());
    *ui.confirmed.lock().unwrap() = true;
    let harness = Harness::load_full(
        "/tmp",
        Arc::clone(&manager),
        ui,
        Some(db.clone()),
        pi_coding_agent::bundled_extensions::session_archive::session_archive_extension,
    )
    .await;
    let response = oracle.request(&json!({"id":4,"extension":"session-archive","steps":[{"op":"command","name":"delete","controlDbPath":db,"sessionFile":path,"confirmed":true}]}));
    harness.run_command("delete", "").await.unwrap();
    assert_eq!(
        calls_json(&harness.take_calls()),
        response["output"]["steps"][0]["calls"]
    );
    assert!(std::path::Path::new(&path.to_utf8().expect("utf-8 test path")).exists());
    harness
        .runner
        .emit(&mut ExtensionEvent::SessionShutdown(SessionShutdownEvent {
            reason: SessionShutdownReason::Quit,
            target_session_file: None,
            close_transcript: Some(Arc::new(|| Box::pin(async {}))),
        }))
        .await;
    assert!(!std::path::Path::new(&path.to_utf8().expect("utf-8 test path")).exists());
    assert!(read_session_metadata(&db, &path).unwrap().is_none());
}

async fn assert_archive_command_modes(manager: &Arc<Mutex<SessionManager>>, db: &str, path: &JsString) {
    for command in ["archive", "delete", "unarchive"] {
        for mode in ["usage", "no-db", "unpersisted", "valid"] {
            let persisted = mode != "unpersisted";
            let db_path = (mode != "no-db").then(|| db.to_owned());
            let args = if mode == "usage" { "now" } else { "" };
            let session = if persisted {
                Arc::clone(manager)
            } else {
                Arc::new(Mutex::new(
                    SessionManager::in_memory(Some(&JsString::from("/tmp")), None).unwrap(),
                ))
            };
            let harness = Harness::load_full(
                "/tmp",
                session,
                Arc::new(RecordingUi::default()),
                db_path.clone(),
                pi_coding_agent::bundled_extensions::session_archive::session_archive_extension,
            )
            .await;
            let mut oracle = oracle_for("packages/coding-agent/extensions/session-archive/src/index.ts");
            let response = oracle.request(&json!({"id":1,"extension":"session-archive","steps":[{"op":"command","name":command,"args":args,"controlDbPath":db_path,"sessionFile":persisted.then_some(path)}]}));
            assert_eq!(
                response["output"]["steps"][0]["error"],
                pi_js_compat::js_json::JsValue::Null,
                "{response:?}"
            );
            harness.run_command(command, args).await.unwrap();
            assert_eq!(
                calls_json(&harness.take_calls()),
                response["output"]["steps"][0]["calls"],
                "{command}/{mode}"
            );
            if command == "archive" && mode == "valid" {
                harness
                    .runner
                    .emit(&mut ExtensionEvent::SessionShutdown(SessionShutdownEvent {
                        reason: SessionShutdownReason::Reload,
                        target_session_file: None,
                        close_transcript: None,
                    }))
                    .await;
                harness
                    .runner
                    .emit(&mut ExtensionEvent::SessionShutdown(SessionShutdownEvent {
                        reason: SessionShutdownReason::Quit,
                        target_session_file: None,
                        close_transcript: None,
                    }))
                    .await;
                assert!(
                    std::path::Path::new(&path.to_utf8().expect("utf-8 test path")).exists(),
                    "non-quit consumes pending action"
                );
            }
        }
    }
}

async fn assert_delete_child_counts(
    manager: &Arc<Mutex<SessionManager>>,
    db: &str,
    path: &JsString,
    oracle: &mut oracle::TsOracle,
) {
    use pi_coding_agent::core::multi_agent_store::{AgentSnapshot, MultiAgentStore};
    for (count, has_path) in [(1, true), (2, true), (1, false)] {
        let store = Arc::new(MultiAgentStore::new(Default::default()));
        let agents:Vec<_> = (0..count).map(|index| json!({"id":format!("agent-{index}"),"displayName":"child","agentType":"worker","lifecycle":"running","revision":1,"createdAt":"2026-10-21T00:00:00.000Z","updatedAt":"2026-10-21T00:00:00.000Z","cwd":"/tmp","permission":{"policy":"on-request","narrowed":true},"transcript":{"sessionId":"child","path":has_path.then_some("/tmp/child.jsonl")}})).collect();
        for agent in &agents {
            store
                .publish_lifecycle_coordinator_snapshot(
                    &pi_js_compat::js_json::from_value::<AgentSnapshot>(&agent.clone()).unwrap(),
                )
                .unwrap();
        }
        let ui = Arc::new(RecordingUi::default());
        *ui.confirmed.lock().unwrap() = true;
        let harness = Harness::load_full(
            "/tmp",
            Arc::clone(manager),
            ui,
            Some(db.to_owned()),
            pi_coding_agent::bundled_extensions::session_archive::session_archive_extension,
        )
        .await;
        let mut runner = harness.runner.clone();
        runner
            .bind_core(
                support::actions(&harness.calls),
                pi_coding_agent::core::extensions::types::ExtensionContextActions {
                    get_multi_agent_store: Some(Arc::new(move || Some(Arc::clone(&store)))),
                    ..support::context_actions(&harness.calls, Some(db.to_owned()))
                },
                None,
            )
            .unwrap();
        let response = oracle.request(&json!({"id":3,"extension":"session-archive","steps":[{"op":"command","name":"delete","controlDbPath":db,"sessionFile":path,"activeAgents":agents,"confirmed":true}]}));
        (harness.command("delete").handler)("".to_owned().into(), runner.create_command_context())
            .await
            .unwrap();
        assert_eq!(
            calls_json(&harness.take_calls()),
            response["output"]["steps"][0]["calls"]
        );
    }
}

#[tokio::test]
async fn session_archive_error_worker() {
    use pi_coding_agent::core::extensions::types::{ExtensionEvent, SessionShutdownEvent, SessionShutdownReason};
    let Ok(mode) = std::env::var("ARCHIVE_ERROR_MODE") else {
        return;
    };
    let dir = std::env::var("ARCHIVE_ERROR_DIR").unwrap();
    let db = format!("{dir}/control.sqlite");
    let mut manager = SessionManager::create(&JsString::from(&dir), Some(&JsString::from(&dir)), None).unwrap();
    manager.persist_for_recovery().unwrap();
    manager
        .set_metadata_control_db_path(Some(&JsString::from(&db)), Default::default())
        .unwrap();
    let path = manager.get_session_file().unwrap().to_owned();
    std::fs::remove_file(path.to_utf8().expect("utf-8 test path")).unwrap();
    std::fs::create_dir(path.to_utf8().expect("utf-8 test path")).unwrap();
    std::fs::write(
        format!("{dir}/paths.json"),
        pi_js_compat::js_json::stringify_lossless(&json!({"path":path,"db":db})),
    )
    .unwrap();
    let ui = Arc::new(RecordingUi::default());
    *ui.confirmed.lock().unwrap() = true;
    let harness = Harness::load_full(
        &dir,
        Arc::new(Mutex::new(manager)),
        ui,
        Some(db),
        pi_coding_agent::bundled_extensions::session_archive::session_archive_extension,
    )
    .await;
    harness.run_command(&mode, "").await.unwrap();
    harness
        .runner
        .emit(&mut ExtensionEvent::SessionShutdown(SessionShutdownEvent {
            reason: SessionShutdownReason::Quit,
            target_session_file: None,
            close_transcript: (mode == "delete").then(|| {
                Arc::new(|| Box::pin(async {}) as BoxFuture<'static, ()>)
                    as pi_coding_agent::core::extensions::types::CloseTranscriptHandler
            }),
        }))
        .await;
}

#[test]
fn session_archive_shutdown_errors_match_frozen_stderr() {
    for mode in ["archive", "delete"] {
        let dir = TempDir::new().unwrap();
        let missing_bin = dir.path().join("missing-bin");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "session_archive_error_worker", "--nocapture"])
            .env("ARCHIVE_ERROR_MODE", mode)
            .env("ARCHIVE_ERROR_DIR", dir.path())
            .env("PATH", &missing_bin)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let paths: pi_js_compat::js_json::JsValue =
            serde_json::from_slice(&std::fs::read(dir.path().join("paths.json")).unwrap()).unwrap();
        let mut oracle = oracle_for("packages/coding-agent/extensions/session-archive/src/index.ts");
        let response=oracle.request(&json!({"id":1,"extension":"session-archive","steps":[{"op":"command","name":mode,"confirmed":true,"controlDbPath":paths["db"],"sessionFile":paths["path"],"env":{"PATH":missing_bin}},{"op":"archiveShutdownStderr"}]}));
        assert_eq!(
            response["ok"],
            pi_js_compat::js_json::JsValue::Bool(true),
            "{response:?}"
        );
        for step in response["output"]["steps"].as_array().unwrap() {
            assert_eq!(step["error"], pi_js_compat::js_json::JsValue::Null, "{response:?}");
        }
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.starts_with(&format!("Failed to {mode} session:")), "{stderr}");
        assert_eq!(
            JsString::from(stderr),
            *response["output"]["steps"][1]["result"].as_string().unwrap()
        );
    }
}

// Shared support is compiled once per integration target.
#[path = "support/bundled_extension_load.rs"]
pub mod shared_bundled_extension_load;
#[path = "support/bundled_extensions.rs"]
pub mod shared_bundled_extensions;
#[path = "support/oracle.rs"]
pub mod shared_oracle;
