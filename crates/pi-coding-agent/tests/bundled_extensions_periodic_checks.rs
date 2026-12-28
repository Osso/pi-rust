//! Runtime coverage for the manually installed `periodic-checks` extension.

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_coding_agent::core::extensions::types::{
    AgentToolResult, ExtensionApi, ExtensionMode, SessionShutdownEvent, SessionShutdownReason, SessionStartEvent,
    SessionStartReason,
};
use pi_coding_agent::core::extensions::{Extension, ExtensionRunner};
use pi_coding_agent::core::multi_agent_store::{
    AgentLifecycle, AgentSnapshot, MultiAgentStore, MultiAgentStoreOptions,
};
use pi_coding_agent::core::session_manager::SharedSessionManager;
use pi_js_compat::js_json::{JsString, JsValue};
use tempfile::TempDir;

#[path = "support/extensions.rs"]
mod shared_extensions;
#[path = "support/bundled.rs"]
mod support;

struct PeriodicHarness {
    extension: Extension,
    runner: ExtensionRunner,
    ui: Arc<support::RecordingUi>,
    tool_calls: Arc<Mutex<Vec<JsValue>>>,
    session: SharedSessionManager,
}

impl PeriodicHarness {
    async fn load(root: &Path, mode: ExtensionMode, store: Option<Arc<MultiAgentStore>>, tools: &[&str]) -> Self {
        let harness = Self::load_with_dispatch_result(root, mode, store, tools, true).await;
        harness.add_user_message();
        harness
    }

    async fn load_unused(root: &Path) -> Self {
        let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
        let tools = ["spawn_agent", "send_agent_message"];
        Self::load_with_dispatch_result(root, ExtensionMode::Rpc, Some(store), &tools, true).await
    }

    fn add_user_message(&self) {
        let message = serde_json::json!({"role": "user", "content": "Hello", "timestamp": 1});
        let message = serde_json::from_value(message).unwrap();
        self.session.lock().unwrap().append_message(message).unwrap();
    }

    async fn load_with_dispatch_result(
        root: &Path,
        mode: ExtensionMode,
        store: Option<Arc<MultiAgentStore>>,
        tools: &[&str],
        dispatched: bool,
    ) -> Self {
        let cwd = root.to_str().expect("UTF-8 test path");
        let runtime = shared_extensions::runtime();
        let extension = shared_extensions::extension(&runtime, cwd, "<test:periodic-checks>", |api: &ExtensionApi| {
            pi_coding_agent::bundled_extensions::periodic_checks::periodic_checks_extension(api)
                .expect("periodic-checks registration");
        })
        .await;
        let tool_calls = Arc::new(Mutex::new(Vec::new()));
        let mut actions = shared_extensions::actions();
        let active_tools = tools.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        actions.get_active_tools = Arc::new(move || Ok(active_tools.clone()));
        let recorded_calls = Arc::clone(&tool_calls);
        let spawned_agents = store.clone();
        actions.call_tool = Arc::new(move |name, params, _, _| {
            if name == "spawn_agent" {
                let ordinal = {
                    let mut calls = recorded_calls.lock().unwrap();
                    calls.push(params);
                    calls.len() - 1
                };
                if dispatched && let Some(store) = &spawned_agents {
                    publish_audit_agent(store, AgentLifecycle::Running, ordinal);
                }
            }
            Box::pin(async move { Ok(spawn_agent_tool_result(dispatched)) })
        });
        let mut context = shared_extensions::context_actions();
        let context_store = store.clone();
        context.get_multi_agent_store = context_store.map(|store| {
            Arc::new(move || Some(Arc::clone(&store))) as Arc<dyn Fn() -> Option<Arc<MultiAgentStore>> + Send + Sync>
        });
        let ui = Arc::new(support::RecordingUi::default());
        let session = shared_extensions::session_manager(cwd);
        let mut runner = ExtensionRunner::new(
            vec![extension.clone()],
            runtime,
            cwd,
            Arc::clone(&session),
            shared_extensions::model_registry().await,
            None,
        );
        runner.bind_core(actions, context, None).unwrap();
        runner.bind_command_context(None);
        runner.set_ui_context(Some(ui.clone()), mode);
        Self {
            extension,
            runner,
            ui,
            tool_calls,
            session,
        }
    }

    async fn start(
        &self,
        reason: SessionStartReason,
    ) -> Result<(), pi_coding_agent::core::extensions::types::HandlerError> {
        let handler = self.extension.read().handlers.session_start[0].clone();
        handler
            .call(
                SessionStartEvent {
                    reason,
                    previous_session_file: None,
                },
                self.runner.create_context(),
            )
            .await?;
        Ok(())
    }

    async fn command(&self, args: &str) -> Result<(), pi_coding_agent::core::extensions::types::HandlerError> {
        let command = self
            .extension
            .read()
            .commands
            .get(&JsString::from("periodic-checks"))
            .expect("periodic-checks command")
            .handler
            .clone();
        command(args.into(), self.runner.create_command_context()).await
    }

    async fn advance(&self, millis: u64) {
        tokio::time::advance(Duration::from_millis(millis)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    fn last_notice(&self) -> String {
        self.ui
            .last_notification()
            .expect("notification")
            .0
            .to_utf8()
            .expect("UTF-8 notification")
    }

    fn call_count(&self) -> usize {
        self.tool_calls.lock().unwrap().len()
    }
}

async fn assert_checklist_arms(root: &Path, content: &str) {
    std::fs::write(root.join("periodic-checks.md"), content).unwrap();
    let harness = PeriodicHarness::load(
        root,
        ExtensionMode::Tui,
        Some(Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()))),
        &["spawn_agent", "send_agent_message"],
    )
    .await;
    harness.start(SessionStartReason::Startup).await.unwrap();
    harness.command("status").await.unwrap();
    assert!(
        harness
            .last_notice()
            .ends_with("interval_seconds: 60\nNext run: in 1 minute")
    );
    harness.advance(60_000).await;
    assert_eq!(harness.call_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn session_start_arms_checklist_with_bom_frontmatter() {
    let directory = project_with_checklist(60);
    assert_checklist_arms(
        directory.path(),
        "\u{feff}---\ntype: Periodic Checks\ninterval_seconds: 60\n---\nReport only.\n",
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn session_start_arms_checklist_with_whitespace_delimiters() {
    let directory = project_with_checklist(60);
    assert_checklist_arms(
        directory.path(),
        "--- \ntype: Periodic Checks\ninterval_seconds: 60\n---\t\nReport only.\n",
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn status_keeps_its_deadline_and_live_audits_block_overlap() {
    let directory = project_with_checklist(60);
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let harness = PeriodicHarness::load(
        directory.path(),
        ExtensionMode::Tui,
        Some(store.clone()),
        &["spawn_agent", "send_agent_message"],
    )
    .await;
    harness.start(SessionStartReason::Startup).await.unwrap();

    harness.command("status").await.unwrap();
    assert_eq!(
        harness.last_notice(),
        format!(
            "Periodic checks: armed\nChecklist: {}\ninterval_seconds: 60\nNext run: in 1 minute",
            directory.path().join("periodic-checks.md").display()
        )
    );
    harness.advance(59_999).await;
    assert_eq!(harness.call_count(), 0);
    harness.command("status").await.unwrap();
    assert!(harness.last_notice().ends_with("Next run: in less than a minute"));
    harness.advance(1).await;
    assert_eq!(harness.call_count(), 1);

    let params = harness.tool_calls.lock().unwrap()[0].clone();
    assert_eq!(
        params.get("agentType").and_then(JsValue::as_string),
        Some(&JsString::from("explore"))
    );
    assert_eq!(
        params.get("context").and_then(JsValue::as_string),
        Some(&JsString::from("fresh"))
    );
    assert_eq!(
        params.get("displayName").and_then(JsValue::as_string),
        Some(&JsString::from("periodic-checks-audit"))
    );
    let prompt = params.get("prompt").and_then(JsValue::as_string).expect("audit prompt");
    let parent_session_id = harness
        .runner
        .create_context()
        .session_manager()
        .unwrap()
        .get_session_id();
    let parent_session_id = pi_js_compat::js_json::stringify_lossless(&JsValue::String(parent_session_id));
    let prompt = prompt.to_utf8().expect("UTF-8 audit prompt");
    assert!(prompt.contains(&format!("toSessionId {parent_session_id}")));
    assert!(prompt.contains("Monitor report only: no nested spawn, no cleanup, no blocking"));
    assert!(prompt.contains("Check the tool result and confirm successful delivery"));
    assert!(prompt.contains("search_parent_session_history"));

    harness.advance(60_000).await;
    assert_eq!(harness.call_count(), 1, "the running audit prevents overlap");
    let mut completed = store.list_agents().into_iter().next().expect("spawned audit");
    completed.lifecycle = AgentLifecycle::Completed;
    completed.revision += 1;
    store.publish_lifecycle_coordinator_snapshot(&completed).unwrap();
    harness.advance(60_000).await;
    assert_eq!(harness.call_count(), 2, "a terminal audit allows the next tick");
}

#[tokio::test(start_paused = true)]
async fn status_discovers_a_late_checklist_and_waits_a_full_interval() {
    let directory = TempDir::new().unwrap();
    init_git(directory.path());
    let harness = PeriodicHarness::load(
        directory.path(),
        ExtensionMode::Tui,
        Some(Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()))),
        &["spawn_agent", "send_agent_message"],
    )
    .await;
    harness.start(SessionStartReason::Startup).await.unwrap();
    harness.command("status").await.unwrap();
    assert_eq!(
        harness.last_notice(),
        format!(
            "Periodic checks: disabled\nChecklist: {}\nReason: No checklist",
            directory.path().join("periodic-checks.md").display()
        )
    );

    write_checklist(directory.path(), 60);
    harness.command("status").await.unwrap();
    assert!(
        harness
            .last_notice()
            .ends_with("interval_seconds: 60\nNext run: in 1 minute")
    );
    harness.advance(59_999).await;
    assert_eq!(harness.call_count(), 0);
    harness.advance(1).await;
    assert_eq!(harness.call_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn invalid_late_metadata_stays_disabled_after_repair() {
    let directory = TempDir::new().unwrap();
    init_git(directory.path());
    let harness = PeriodicHarness::load(
        directory.path(),
        ExtensionMode::Tui,
        Some(Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()))),
        &["spawn_agent", "send_agent_message"],
    )
    .await;
    harness.start(SessionStartReason::Startup).await.unwrap();
    std::fs::write(
        directory.path().join("periodic-checks.md"),
        "---\ntype: checks\ninterval_seconds: 0\n---\n",
    )
    .unwrap();
    let error = harness.command("status").await.unwrap_err();
    assert!(
        error
            .message
            .to_utf8()
            .unwrap()
            .contains("Invalid periodic checks metadata")
    );
    write_checklist(directory.path(), 60);
    harness.command("status").await.unwrap();
    assert!(
        harness
            .last_notice()
            .contains("Reason: Invalid periodic checks metadata")
    );
    harness.advance(120_000).await;
    assert_eq!(harness.call_count(), 0);
}

#[tokio::test]
async fn checklist_directory_reports_the_node_read_error() {
    let directory = TempDir::new().unwrap();
    init_git(directory.path());
    let harness = PeriodicHarness::load(
        directory.path(),
        ExtensionMode::Tui,
        Some(Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()))),
        &["spawn_agent", "send_agent_message"],
    )
    .await;
    harness.start(SessionStartReason::Startup).await.unwrap();
    std::fs::create_dir(directory.path().join("periodic-checks.md")).unwrap();
    let message = harness.command("status").await.unwrap_err().message.to_utf8().unwrap();
    assert!(
        message.ends_with("periodic-checks.md: EISDIR: illegal operation on a directory, read"),
        "{message}"
    );
}

#[tokio::test(start_paused = true)]
async fn only_supported_main_runtime_with_store_and_both_tools_arms() {
    let directory = project_with_checklist(60);
    let store = Some(Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())));
    let harness = PeriodicHarness::load(
        directory.path(),
        ExtensionMode::Print,
        store.clone(),
        &["spawn_agent", "send_agent_message"],
    )
    .await;
    harness.start(SessionStartReason::Startup).await.unwrap();
    harness.command("status").await.unwrap();
    assert!(
        harness
            .last_notice()
            .contains("Reason: Unsupported runtime mode: print")
    );
    harness.command("run").await.unwrap();
    assert_eq!(
        harness.last_notice(),
        "Cannot run periodic audit: Unsupported runtime mode: print"
    );
    harness.advance(120_000).await;
    assert_eq!(harness.call_count(), 0);

    let missing_tool = PeriodicHarness::load(directory.path(), ExtensionMode::Tui, store, &["spawn_agent"]).await;
    missing_tool.start(SessionStartReason::Startup).await.unwrap();
    missing_tool.command("status").await.unwrap();
    assert!(
        missing_tool
            .last_notice()
            .contains("Reason: Missing required tools: send_agent_message")
    );
}

#[tokio::test(start_paused = true)]
async fn failed_manual_spawn_reports_context_and_releases_the_lock_without_moving_deadline() {
    let directory = project_with_checklist(60);
    let harness = PeriodicHarness::load_with_dispatch_result(
        directory.path(),
        ExtensionMode::Tui,
        Some(Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()))),
        &["spawn_agent", "send_agent_message"],
        false,
    )
    .await;
    harness.start(SessionStartReason::Startup).await.unwrap();
    harness.command("status").await.unwrap();
    let original_status = harness.last_notice();

    harness.command("run").await.unwrap();
    assert_eq!(harness.call_count(), 1, "manual dispatch starts before yielding");
    assert_eq!(harness.last_notice(), "Periodic audit starting");
    harness.advance(0).await;
    let error = harness.last_notice();
    let parent_session_id = harness
        .runner
        .create_context()
        .session_manager()
        .unwrap()
        .get_session_id()
        .clone();
    assert!(error.contains("spawn_agent failed"));
    assert!(error.contains(&pi_js_compat::js_json::encode_node_utf8(&parent_session_id)));
    assert!(error.contains(&directory.path().join("periodic-checks.md").display().to_string()));
    assert!(error.contains("Policy refused audit"));

    harness.command("status").await.unwrap();
    assert_eq!(harness.last_notice(), original_status);
    harness.command("run").await.unwrap();
    assert_eq!(harness.call_count(), 2, "a failed spawn releases the pending lock");
}

#[tokio::test(start_paused = true)]
async fn restart_keeps_the_countdown_from_the_latest_audit_start() {
    let directory = project_with_checklist(1800);
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let ten_minutes_ago = (pi_js_compat::date::js_now_millis() as i64) - 10 * 60_000;
    let created_at = pi_coding_agent::utils::iso_time::format_iso_millis(ten_minutes_ago);
    publish_agent(
        &store,
        "periodic-checks-audit",
        AgentLifecycle::Completed,
        &created_at,
        1,
    );
    let harness = PeriodicHarness::load(
        directory.path(),
        ExtensionMode::Tui,
        Some(store),
        &["spawn_agent", "send_agent_message"],
    )
    .await;
    harness.start(SessionStartReason::Startup).await.unwrap();
    harness.command("status").await.unwrap();
    assert!(
        harness
            .last_notice()
            .ends_with("interval_seconds: 1800\nNext run: in 20 minutes")
    );

    harness.advance(10 * 60_000).await;
    harness.start(SessionStartReason::Restart).await.unwrap();
    harness.command("status").await.unwrap();
    assert!(
        harness
            .last_notice()
            .ends_with("interval_seconds: 1800\nNext run: in 10 minutes")
    );
}

#[tokio::test(start_paused = true)]
async fn scheduled_audits_wait_for_the_first_message_but_a_manual_audit_does_not() {
    let directory = project_with_checklist(60);
    let harness = PeriodicHarness::load_unused(directory.path()).await;
    harness.start(SessionStartReason::Startup).await.unwrap();
    harness.advance(120_000).await;
    assert_eq!(harness.call_count(), 0, "nobody has used this session");
    harness.add_user_message();
    harness.advance(60_000).await;
    assert_eq!(harness.call_count(), 1);

    let manual = PeriodicHarness::load_unused(directory.path()).await;
    manual.start(SessionStartReason::Startup).await.unwrap();
    manual.command("run").await.unwrap();
    assert_eq!(manual.call_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn one_open_session_per_project_runs_the_scheduled_audits() {
    let directory = project_with_checklist(60);
    let first = PeriodicHarness::load_unused(directory.path()).await;
    let second = PeriodicHarness::load_unused(directory.path()).await;
    first.add_user_message();
    first.start(SessionStartReason::Startup).await.unwrap();
    first.advance(60_000).await;
    assert_eq!(first.call_count(), 1);

    second.add_user_message();
    second.start(SessionStartReason::Startup).await.unwrap();
    second.advance(120_000).await;
    assert_eq!(second.call_count(), 0, "the first session runs the audits");

    let shutdown = first.extension.read().handlers.session_shutdown[0].clone();
    let event = SessionShutdownEvent {
        reason: SessionShutdownReason::Quit,
        target_session_file: None,
        close_transcript: None,
    };
    shutdown.call(event, first.runner.create_context()).await.unwrap();
    second.advance(60_000).await;
    assert_eq!(
        second.call_count(),
        1,
        "another session continues after the first one closed"
    );
}

fn project_with_checklist(seconds: u64) -> TempDir {
    let directory = TempDir::new().unwrap();
    init_git(directory.path());
    write_checklist(directory.path(), seconds);
    directory
}

fn init_git(path: &Path) {
    let output = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn write_checklist(path: &Path, seconds: u64) {
    std::fs::write(
        path.join("periodic-checks.md"),
        format!("---\ntype: Periodic Checks\ninterval_seconds: {seconds}\n---\nReport only.\n"),
    )
    .unwrap();
}

fn publish_audit_agent(store: &MultiAgentStore, lifecycle: AgentLifecycle, ordinal: usize) {
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    publish_agent(store, &format!("audit-{ordinal}"), lifecycle, &now, ordinal as i64 + 1);
}

fn publish_agent(store: &MultiAgentStore, id: &str, lifecycle: AgentLifecycle, created_at: &str, revision: i64) {
    let lifecycle = match lifecycle {
        AgentLifecycle::Running => "running",
        AgentLifecycle::WaitingForInput => "waiting_for_input",
        AgentLifecycle::SteeringPending => "steering_pending",
        AgentLifecycle::Cancelling => "cancelling",
        AgentLifecycle::Completed => "completed",
        AgentLifecycle::Failed => "failed",
        AgentLifecycle::Aborted => "aborted",
    };
    let agent: AgentSnapshot = serde_json::from_value(serde_json::json!({
        "id": id,
        "displayName": "periodic-checks-audit",
        "agentType": "explore",
        "origin": "attached",
        "lifecycle": lifecycle,
        "revision": revision,
        "createdAt": created_at,
        "updatedAt": created_at,
        "cwd": "/repo",
        "permission": {"policy": "read-only", "narrowed": true}
    }))
    .unwrap();
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
}

fn spawn_agent_tool_result(dispatched: bool) -> AgentToolResult {
    AgentToolResult {
        content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
            if dispatched {
                "Spawned audit"
            } else {
                "Policy refused audit"
            },
        ))],
        details: Some(pi_js_compat::js_json!({"dispatched":dispatched})),
        is_error: (!dispatched).then_some(true),
        terminate: None,
    }
}
