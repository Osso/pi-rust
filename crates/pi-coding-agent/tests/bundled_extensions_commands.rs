//! Differential and behavioral coverage for the small command/tool bundled extensions.

use pi_js_compat::js_json::JsString;
#[path = "support/bundled_extension_commands.rs"]
mod command_support;
use crate::shared_bundled_extensions as support;
#[path = "support/bundled_extension_tool.rs"]
mod tool_support;

use std::sync::{Arc, Mutex};

use pi_coding_agent::core::extensions::types::{
    BoxFuture, ExtensionEvent, ExtensionMode, HandlerError, NotifyType, SessionStartEvent, SessionStartReason,
};
use pi_coding_agent::core::session_manager::{SessionManager, SetMetadataControlDbPathOptions};
use support::{Calls, Harness, RecordingUi};
use tempfile::TempDir;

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
        "<first-party:claude-memory-enrich>",
        "<first-party:claude-memory-session-end>",
        "<first-party:codex-daybreak>",
        "<first-party:codex-fast>",
        "<first-party:codex-image-generation>",
        "<first-party:codex-usage>",
        "<first-party:web-search>",
        "<first-party:subscription-quota>",
        "<first-party:mcp-servers>",
        "<first-party:debug>",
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
    assert_eq!(extensions.len(), expected.len());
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
        "subscription_quota",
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
            "grants",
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

// Shared support is compiled once per integration target.
#[path = "support/bundled_extension_load.rs"]
pub mod shared_bundled_extension_load;
#[path = "support/bundled_extensions.rs"]
pub mod shared_bundled_extensions;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
