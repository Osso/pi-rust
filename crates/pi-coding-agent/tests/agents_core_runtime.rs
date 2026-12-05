//! Behavioral tests for agents-core runtime, registration, and mailbox flows.

#[cfg(unix)]
#[path = "support/remote_child_grants.rs"]
mod remote_child_grants;

use crate::shared_oracle as oracle;
use pi_js_compat::js_json::JsString;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use pi_agent_core::AgentMessage;
use pi_agent_core::agent::types::AgentToolResult;
use pi_ai::request::BoxFuture;
use pi_coding_agent::bundled_extensions::agents_core::agent_name_tool::{RenameAgentParams, rename_agent};
use pi_coding_agent::bundled_extensions::agents_core::control_runtime::{
    AgentSteeringRequest, AgentSteeringRuntimeBinding, CancelAgentParams, cancel_agent, request_agent_steering,
    steer_agent,
};
use pi_coding_agent::bundled_extensions::agents_core::dispatch_runtime::WaitingDesktopNotificationHandles;
use pi_coding_agent::bundled_extensions::agents_core::mailbox_runtime::{
    ContactParentParams, SendAgentMessageParams, contact_parent, send_agent_message,
};
use pi_coding_agent::bundled_extensions::agents_core::runtime::{
    MultiAgentExtensionOptions, create_multi_agent_pi_request_handler, create_multi_agent_runtime_handles,
    multi_agent_extension, wait_agents,
};
use pi_coding_agent::bundled_extensions::agents_core::shared::{
    ChildAgentDispatchInput, ChildAgentSession, ChildAgentSessionFactory, empty_agent,
};
use pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::{SpawnAgentRuntimeInput, spawn_agent};
use pi_coding_agent::bundled_extensions::agents_core::viewer::{ListAgentsParams, list_agents};
use pi_coding_agent::core::desktop_notification::{DesktopNotification, DesktopNotificationHandle, DesktopNotifier};
use pi_coding_agent::core::event_bus::{EventBus, EventBusController, EventRequest};
use pi_coding_agent::core::extensions::types::{
    ExtensionActions, ExtensionContext, ExtensionContextActions, ExtensionMode, ExtensionUiContext, NotifyType,
};
use pi_coding_agent::core::extensions::{ExtensionRunner, create_extension_runtime, load_extension_from_factory};
use pi_coding_agent::core::multi_agent_store::{
    AgentLifecycle, AgentResult, AgentSnapshot, AgentTranscriptCommandResult, LifecycleNotificationLifecycle,
    MultiAgentStore, MultiAgentStoreOptions, SessionPersistence,
};
use pi_coding_agent::core::session_control_db::{
    bootstrap_multi_agent_agent, get_control_db_path, list_runtime_mailbox_messages, read_multi_agent_agent,
    write_session_metadata,
};
use pi_coding_agent::core::session_manager::{SessionManager, SharedSessionManager};
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsValue as Value;

struct TestPersistence {
    control_db_path: String,
    session_path: JsString,
}

impl SessionPersistence for TestPersistence {
    fn metadata_control_db_path(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.control_db_path.as_str().into())
    }

    fn session_file(&self) -> Option<pi_js_compat::js_json::JsString> {
        Some(self.session_path.clone())
    }
}

struct TestDir {
    _dir: tempfile::TempDir,
    control_db_path: String,
    session_path: JsString,
    session_id: JsString,
    cwd: String,
}

fn test_dir() -> TestDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let cwd = dir.path().join("repo").display().to_string();
    std::fs::create_dir_all(&cwd).expect("cwd");
    let control_db_path = get_control_db_path(pi_js_compat::node_fs::decode_node_path((dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    let session_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&session_dir).expect("session dir");
    let session_manager = SessionManager::create(
        &JsString::from(&cwd),
        Some(&JsString::from(session_dir.display().to_string())),
        None,
    )
    .expect("session manager");
    let session_path = session_manager.get_session_file().expect("session file").to_owned();
    let session_id = session_manager.get_session_id().to_owned();
    TestDir {
        _dir: dir,
        control_db_path,
        session_path,
        session_id,
        cwd,
    }
}

fn store_with_persistence(test: &TestDir) -> Arc<MultiAgentStore> {
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions {
        // Frozen multi-agent-store.ts:939-945 persists before enqueue; DB expiry uses Date.now().
        now: Some(Arc::new(|| {
            Ok(pi_coding_agent::utils::iso_time::now_iso_string().into())
        })),
    }));
    store.set_persistence_session_manager(Some(&TestPersistence {
        control_db_path: test.control_db_path.clone(),
        session_path: test.session_path.clone(),
    }));
    store
}

#[derive(Default)]
struct RecordingNotifier {
    notifications: Mutex<Vec<JsString>>,
}

impl DesktopNotifier for RecordingNotifier {
    fn notify(
        &self,
        notification: &DesktopNotification,
    ) -> Result<Option<Box<dyn DesktopNotificationHandle>>, pi_js_compat::callback_error::CallbackError> {
        self.notifications.lock().expect("notifications").push(JsString::join(
            [notification.title.clone(), notification.body.clone()],
            "|",
        ));
        Ok(None)
    }
}

#[derive(Default)]
struct RecordingUi {
    notifications: Mutex<Vec<(JsString, Option<NotifyType>)>>,
    editor_text: Mutex<JsString>,
}

impl ExtensionUiContext for RecordingUi {
    fn notify(
        &self,
        message: &JsString,
        notify_type: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.notifications
            .lock()
            .expect("notifications")
            .push((message.to_owned(), notify_type));
        Ok(())
    }

    fn set_editor_text(&self, text: &JsString) -> Result<(), pi_ai::request::CallbackError> {
        *self.editor_text.lock().expect("editor text") = text.to_owned();
        Ok(())
    }
}

fn actions() -> ExtensionActions {
    ExtensionActions {
        send_message: Arc::new(|_, _| Ok(())),
        send_user_message: Arc::new(|_, _| Ok(())),
        append_entry: Arc::new(|_, _| Ok(())),
        request_resume_continuation: Arc::new(|| Ok(())),
        set_session_name: Arc::new(|_, _| {
            Ok(pi_coding_agent::core::session_control_db::SessionNameWriteResult {
                name: None,
                has_stored_value: false,
                written: false,
                revision: None,
            })
        }),
        get_session_name: Arc::new(|| Ok(None)),
        set_label: Arc::new(|_, _| Ok(())),
        get_active_tools: Arc::new(|| Ok(Vec::new())),
        get_all_tools: Arc::new(|| Ok(Vec::new())),
        set_active_tools: Arc::new(|_| Ok(())),
        call_tool: Arc::new(|_, _, _, _| {
            Box::pin(async {
                Ok(AgentToolResult {
                    content: Vec::new(),
                    details: None,
                    is_error: None,
                    terminate: None,
                })
            })
        }),
        call_command: Arc::new(|_, _| Box::pin(async { Ok(None) })),
        refresh_tools: Arc::new(|| Ok(())),
        get_commands: Arc::new(|| Ok(Vec::new())),
        set_model: Arc::new(|_| Box::pin(async { Ok(false) })),
        get_thinking_level: Arc::new(|| Ok(pi_agent_core::harness::ThinkingLevel::Off)),
        set_thinking_level: Arc::new(|_| Ok(())),
    }
}

fn context_actions(
    control_db_path: String,
    agent_id: Option<String>,
    requires_agent_id: bool,
    store: Option<Arc<MultiAgentStore>>,
) -> ExtensionContextActions {
    let mut actions = ExtensionContextActions {
        get_model: Arc::new(|| None),
        get_thinking_level: None,
        set_thinking_level: None,
        get_scoped_models: None,
        get_footer_data: None,
        is_idle: Arc::new(|| true),
        has_active_retry: Arc::new(|| false),
        is_project_trusted: Arc::new(|| true),
        get_signal: Arc::new(|| None),
        abort: Arc::new(|| {}),
        has_pending_messages: Arc::new(|| false),
        shutdown: Arc::new(|| {}),
        restart: Arc::new(|_| Box::pin(async { Ok(()) })),
        get_control_db_path: Some(Arc::new(move || Some(control_db_path.clone().into()))),
        get_context_usage: Arc::new(|| None),
        get_multi_agent_agent_id: None,
        get_multi_agent_parent_session_id: None,
        register_supervisor_review_cancellation: None,
        get_no_supervisor: None,
        get_multi_agent_requires_agent_id: None,
        get_multi_agent_store: None,
        get_tool_detach_registry: None,
        compact: Arc::new(|_| {}),
        get_system_prompt: Arc::new(JsString::default),
        get_system_prompt_options: None,
    };
    if let Some(store) = store {
        actions.get_multi_agent_store = Some(Arc::new(move || Some(Arc::clone(&store))));
    }
    if let Some(agent_id) = agent_id {
        actions.get_multi_agent_agent_id = Some(Arc::new(move || Some(agent_id.clone().into())));
    }
    if requires_agent_id {
        actions.get_multi_agent_requires_agent_id = Some(Arc::new(|| true));
    }
    actions
}

async fn test_context(
    test: &TestDir,
    ui: Option<Arc<dyn ExtensionUiContext>>,
    agent_id: Option<String>,
    requires_agent_id: bool,
) -> (ExtensionRunner, ExtensionContext) {
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session"),
    ));
    test_context_with(test, session_manager, ui, agent_id, requires_agent_id).await
}

async fn test_context_with(
    test: &TestDir,
    session_manager: SharedSessionManager,
    ui: Option<Arc<dyn ExtensionUiContext>>,
    agent_id: Option<String>,
    requires_agent_id: bool,
) -> (ExtensionRunner, ExtensionContext) {
    test_context_with_extensions(test, session_manager, ui, agent_id, requires_agent_id, Vec::new(), None).await
}

async fn test_context_with_extensions(
    test: &TestDir,
    session_manager: SharedSessionManager,
    ui: Option<Arc<dyn ExtensionUiContext>>,
    agent_id: Option<String>,
    requires_agent_id: bool,
    extensions: Vec<pi_coding_agent::core::extensions::Extension>,
    store: Option<Arc<MultiAgentStore>>,
) -> (ExtensionRunner, ExtensionContext) {
    let runtime = create_extension_runtime();
    let storage = pi_coding_agent::core::auth_storage::AuthStorage::in_memory(pi_js_compat::js_json::JsObject::new());
    let model_registry = pi_coding_agent::core::model_registry::ModelRegistry::in_memory(storage).unwrap();
    let registry = Arc::new(model_registry);
    let mut runner = ExtensionRunner::new(extensions, runtime, &test.cwd, session_manager, registry, None);
    runner
        .bind_core(
            actions(),
            context_actions(test.control_db_path.clone(), agent_id, requires_agent_id, store),
            None,
        )
        .unwrap();
    if let Some(ui) = ui {
        runner.set_ui_context(Some(ui), ExtensionMode::Rpc);
    }
    let ctx = runner.create_context();
    (runner, ctx)
}

async fn test_context_with_store(
    test: &TestDir,
    store: Option<Arc<MultiAgentStore>>,
    agent_id: Option<String>,
    requires_agent_id: bool,
) -> (ExtensionRunner, ExtensionContext) {
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session"),
    ));
    test_context_with_extensions(
        test,
        session_manager,
        None,
        agent_id,
        requires_agent_id,
        Vec::new(),
        store,
    )
    .await
}

fn seed_child(store: &Arc<MultiAgentStore>, test: &TestDir, id: &str, transcript_session: &str) -> AgentSnapshot {
    seed_child_named(store, test, id, transcript_session, "Child")
}

fn seed_child_named(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    id: &str,
    transcript_session: &str,
    display_name: &str,
) -> AgentSnapshot {
    seed_child_named_under_parent(store, test, id, transcript_session, display_name, "main".into(), false)
}

fn seed_consultation(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    id: &str,
    transcript_session: &str,
    parent_id: JsString,
) -> AgentSnapshot {
    seed_child_named_under_parent(store, test, id, transcript_session, "Consultation", parent_id, true)
}

fn seed_child_named_under_parent(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    id: &str,
    transcript_session: &str,
    display_name: &str,
    parent_id: JsString,
    explore_consultation: bool,
) -> AgentSnapshot {
    let coordinator =
        pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator(store)
            .expect("coordinator");
    let mut prepared = coordinator
        .prepare_child(
            &pi_coding_agent::core::lifecycle_coordinator::PrepareChildCommandInput {
                spawn: pi_coding_agent::core::multi_agent_store::SpawnAgent {
                    parent_id: Some(parent_id),
                    display_name: display_name.to_owned().into(),
                    agent_type: "explore".into(),
                    origin: None,
                    cwd: test.cwd.clone().into(),
                    permission: pi_coding_agent::core::multi_agent_store::AgentPermission {
                        policy: "on-request".into(),
                        inherited_from: None,
                        narrowed: true,
                    },
                    worktree: None,
                    model: None,
                    account: None,
                    slot: None,
                    transcript: Some(pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata {
                        session_id: transcript_session.to_owned().into(),
                        path: Some(format!("/tmp/{transcript_session}.jsonl").into()),
                        host: None,
                    }),
                    event_stream: None,
                    worker: None,
                },
                agent_id: Some(id.to_owned().into()),
                detached: None,
                result: None,
            },
        )
        .unwrap();
    if explore_consultation {
        pi_coding_agent::bundled_extensions::agents_core::shared::mark_explore_consultation(&mut prepared);
    }
    let created = coordinator
        .commit_running_child(
            &prepared,
            &test.session_id,
            pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity(),
            None,
        )
        .expect("commit child");
    let agent = match created {
        pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Ok {
            agent,
            ..
        } => *agent,
        other => panic!("unexpected child creation: {other:?}"),
    };
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    agent
}

fn seed_explore_consultation_under_parent(
    store: &Arc<MultiAgentStore>,
    parent_id: &JsString,
    id: &str,
    owner_session_id: &JsString,
    cwd: &str,
) -> AgentSnapshot {
    let coordinator =
        pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator(store)
            .expect("coordinator");
    let mut prepared = coordinator
        .prepare_child(
            &pi_coding_agent::core::lifecycle_coordinator::PrepareChildCommandInput {
                spawn: pi_coding_agent::core::multi_agent_store::SpawnAgent {
                    parent_id: Some(parent_id.clone()),
                    display_name: "Consultation".into(),
                    agent_type: "explore".into(),
                    origin: None,
                    cwd: cwd.into(),
                    permission: pi_coding_agent::core::multi_agent_store::AgentPermission {
                        policy: "on-request".into(),
                        inherited_from: None,
                        narrowed: true,
                    },
                    worktree: None,
                    model: None,
                    account: None,
                    slot: None,
                    transcript: None,
                    event_stream: None,
                    worker: None,
                },
                agent_id: Some(id.into()),
                detached: None,
                result: None,
            },
        )
        .expect("prepare consultation");
    pi_coding_agent::bundled_extensions::agents_core::shared::mark_explore_consultation(&mut prepared);
    let created = coordinator
        .commit_running_child(
            &prepared,
            owner_session_id,
            pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity(),
            None,
        )
        .expect("commit consultation");
    let agent = match created {
        pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Ok {
            agent,
            ..
        } => *agent,
        other => panic!("unexpected consultation creation: {other:?}"),
    };
    store
        .publish_lifecycle_coordinator_snapshot(&agent)
        .expect("publish consultation");
    agent
}

fn seed_parked_child(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    id: &str,
    transcript_session: &str,
) -> AgentSnapshot {
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &test.control_db_path,
        &pi_coding_agent::core::session_control_db::RuntimeMailboxAddress {
            session_id: test.session_id.clone(),
            agent_id: None,
        },
        identity.pid,
        Some(&test.session_path),
        Default::default(),
    )
    .unwrap();
    let mut child = seed_child_named(store, test, id, transcript_session, "Idle child");
    child.lifecycle = AgentLifecycle::WaitingForInput;
    child.revision += 1;
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    child
}

struct FakeSession {
    messages: Arc<Mutex<Vec<Arc<AgentMessage>>>>,
    transcript: Option<pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata>,
    summary: String,
    abort_calls: Arc<Mutex<usize>>,
    on_prompt: Option<Arc<dyn Fn() + Send + Sync>>,
    prompt_gate: Option<Arc<tokio::sync::Notify>>,
    drain_calls: Option<Arc<std::sync::atomic::AtomicUsize>>,
    response_error: Option<JsString>,
}

impl FakeSession {
    fn new(summary: &str, transcript_session: Option<&str>) -> Self {
        Self {
            messages: Arc::new(Mutex::new(Vec::new())),
            transcript: transcript_session.map(|session_id| {
                pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata {
                    session_id: session_id.to_owned().into(),
                    path: Some(format!("/tmp/{session_id}.jsonl").into()),
                    host: None,
                }
            }),
            summary: summary.to_owned(),
            abort_calls: Arc::new(Mutex::new(0)),
            on_prompt: None,
            prompt_gate: None,
            drain_calls: None,
            response_error: None,
        }
    }
}

impl ChildAgentSession for FakeSession {
    fn abort(&self) {
        *self.abort_calls.lock().expect("abort") += 1;
    }

    fn drain_runtime_coordination(&self) -> Option<BoxFuture<'static, Result<(), JsString>>> {
        let calls = self.drain_calls.clone()?;
        Some(Box::pin(async move {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }))
    }

    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        self.messages.lock().expect("messages").clone()
    }

    fn prompt(&self, text: JsString, _expand_prompt_templates: bool) -> BoxFuture<'static, Result<(), JsString>> {
        if let Some(on_prompt) = &self.on_prompt {
            on_prompt();
        }
        let summary = self.summary.clone();
        let prompt_gate = self.prompt_gate.clone();
        let user: AgentMessage = pi_js_compat::js_json::from_value(&json!({
            "role": "user",
            "content": text,
            "timestamp": 0
        }))
        .expect("user message");
        let mut assistant = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux", 1.0);
        assistant
            .content
            .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
                summary,
            )));
        if let Some(error) = &self.response_error {
            assistant.stop_reason = pi_ai::types::StopReason::Error;
            assistant.error_message = Some(error.clone());
        }
        let session_messages = Arc::clone(&self.messages);
        Box::pin(async move {
            if let Some(prompt_gate) = prompt_gate {
                prompt_gate.notified().await;
            }
            session_messages.lock().expect("messages").push(Arc::new(user));
            session_messages
                .lock()
                .expect("messages")
                .push(Arc::new(AgentMessage::Assistant(Box::new(assistant))));
            Ok(())
        })
    }

    fn transcript(&self) -> Option<pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata> {
        self.transcript.clone()
    }
}

fn fake_factory(summary: &'static str, transcript: bool) -> ChildAgentSessionFactory {
    ChildAgentSessionFactory::new(move |_input: ChildAgentDispatchInput| {
        Box::pin(async move {
            Ok(
                Arc::new(FakeSession::new(summary, transcript.then_some("child-session")))
                    as Arc<dyn ChildAgentSession>,
            )
        })
    })
}

fn spawn_runtime_input(
    store: Arc<MultiAgentStore>,
    ctx: ExtensionContext,
    runtime_handles: &pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    factory: ChildAgentSessionFactory,
    params: Value,
) -> SpawnAgentRuntimeInput<'static> {
    SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(factory),
        ctx,
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&runtime_handles.dispatches),
        handles: Some(Arc::clone(&runtime_handles.sessions)),
        ownerships: Arc::clone(&runtime_handles.ownerships),
        params,
        store,
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    }
}

#[tokio::test]
async fn spawn_agent_persists_child_without_legacy_journal_or_transcript_requirement() {
    let mut ts = repin_oracle::TsOracle::spawn(
        "agents-core-drift-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src/runtime.ts",
    );
    let expected = ts.request(&json!({"kind":"spawnWithoutJournal"}));
    assert_eq!(
        expected,
        json!({"dispatched":true,"lifecycle":"completed","hasTranscript":false,"customEntries":0})
    );
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let notifier: Arc<dyn DesktopNotifier> = Arc::new(RecordingNotifier::default());
    let waiting: WaitingDesktopNotificationHandles = Arc::new(Mutex::new(HashMap::new()));

    let result = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: Some("tool-1".to_owned()),
        signal: None,
        create_child_session: Some(fake_factory("child done", false)),
        ctx: ctx.clone(),
        desktop_notifier: notifier,
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt": "do work", "agentType": "explore"}),
        store: Arc::clone(&store),
        waiting_desktop_notifications: waiting,
        _marker: std::marker::PhantomData,
    })
    .await
    .expect("spawn");

    let details = result.details.clone().expect("details");
    let agent_id = details["agent"]["id"].as_string().expect("agent id").to_owned();
    assert_eq!(
        text(&result),
        JsString::join(
            [
                JsString::from("Spawned explore ("),
                agent_id.clone(),
                JsString::from(") [type: explore, context: inherit]")
            ],
            ""
        )
    );
    assert_eq!(details["dispatched"], json!(true));
    assert_eq!(details["prompt"], json!("do work"));

    assert!(
        ctx.session_manager()
            .unwrap()
            .get_branch(None)
            .iter()
            .all(|entry| entry.entry_type() != "custom")
    );

    let dispatch = handles
        .dispatches
        .lock()
        .expect("dispatches")
        .get(&agent_id)
        .cloned()
        .expect("dispatch");
    let completed = dispatch.await.expect("dispatch result");
    assert_eq!(completed.lifecycle, AgentLifecycle::Completed);
    assert_eq!(
        completed.result.as_ref().and_then(|result| result.summary.as_ref()),
        Some(&JsString::from("child done"))
    );
    let persisted = read_multi_agent_agent(&test.control_db_path, &test.session_path, &agent_id)
        .expect("read agent")
        .expect("persisted agent");
    assert_eq!(persisted.lifecycle, AgentLifecycle::Completed);
    assert!(persisted.transcript.is_none());
}

#[tokio::test]
async fn spawn_agent_fails_if_parent_turn_aborts_during_child_construction() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let parent_abort = pi_js_compat::abort::AbortController::new();
    let construction_started = Arc::new(tokio::sync::Notify::new());
    let release_construction = Arc::new(tokio::sync::Notify::new());
    let prompt_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let child_abort_reason = Arc::new(Mutex::new(None));
    let factory = {
        let construction_started = Arc::clone(&construction_started);
        let release_construction = Arc::clone(&release_construction);
        let prompt_calls = Arc::clone(&prompt_calls);
        let child_abort_reason = Arc::clone(&child_abort_reason);
        ChildAgentSessionFactory::new(move |input| {
            let construction_started = Arc::clone(&construction_started);
            let release_construction = Arc::clone(&release_construction);
            let prompt_calls = Arc::clone(&prompt_calls);
            let child_abort_reason = Arc::clone(&child_abort_reason);
            let signal = input.signal.expect("child construction signal");
            Box::pin(async move {
                construction_started.notify_one();
                let reason = tokio::time::timeout(std::time::Duration::from_secs(1), signal.wait())
                    .await
                    .expect("parent abort must reach the child factory");
                *child_abort_reason.lock().expect("child abort reason") = Some(reason);
                release_construction.notified().await;
                let mut child = FakeSession::new("must not prompt", None);
                child.on_prompt = Some(Arc::new(move || {
                    prompt_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }));
                Ok(Arc::new(child) as Arc<dyn ChildAgentSession>)
            })
        })
    };
    let mut input = spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"prompt":"write the report","agentType":"explore"}),
    );
    input.signal = Some(parent_abort.signal());
    let spawn = tokio::spawn(spawn_agent(input));

    construction_started.notified().await;
    parent_abort.abort(Some(pi_js_compat::abort::AbortReason::Value(json!("cancelled"))));
    release_construction.notify_one();
    let result = spawn.await.expect("spawn task").expect("spawn result");
    assert_eq!(
        text(&result),
        "spawn_agent failed to construct child session: spawn_agent was interrupted while the child session was being built"
    );
    let details = result.details.expect("spawn details");
    assert_eq!(details["dispatched"], json!(false));
    assert_eq!(details["agent"]["lifecycle"], json!("failed"));
    assert_eq!(
        child_abort_reason.lock().expect("child abort reason").as_ref(),
        Some(&pi_js_compat::abort::AbortReason::Value(json!("cancelled")))
    );
    assert_eq!(prompt_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn pyrun_bridge_spawn_dispatches_after_eval_abort_during_child_construction() {
    use std::time::Duration;
    use tokio::sync::Notify;

    const TIMEOUT: Duration = Duration::from_secs(5);
    const REPORT: &str = "The child report is ready.";
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let construction_started = Arc::new(Notify::new());
    let release_construction = Arc::new(Notify::new());
    let release_prompt = Arc::new(Notify::new());
    let factory = ChildAgentSessionFactory::new({
        let started = Arc::clone(&construction_started);
        let release = Arc::clone(&release_construction);
        let prompt_gate = Arc::clone(&release_prompt);
        move |_| {
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            let prompt_gate = Arc::clone(&prompt_gate);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                let mut child = FakeSession::new(REPORT, None);
                child.prompt_gate = Some(prompt_gate);
                Ok(Arc::new(child) as Arc<dyn ChildAgentSession>)
            })
        }
    });
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(store),
        runtime_handles: Some(handles.clone()),
        create_child_session: Some(factory),
        desktop_notifier: Some(Arc::new(RecordingNotifier::default())),
        ..Default::default()
    });
    let eval_abort = pi_js_compat::abort::AbortController::new();
    let signal = eval_abort.signal();
    let bridge_spawn = tokio::spawn(async move {
        handler
            .handle(
                &json!({"method":"agents.spawn","params":{"prompt":"Write the report","context":"fresh"}}),
                &ctx,
                Some(signal),
                None,
            )
            .await
    });
    tokio::time::timeout(TIMEOUT, construction_started.notified())
        .await
        .expect("child construction starts before eval abort");
    eval_abort.abort(None);
    release_construction.notify_one();

    let details = tokio::time::timeout(TIMEOUT, bridge_spawn)
        .await
        .expect("bridge spawn settles")
        .expect("bridge task joins")
        .expect("bridge spawn result");
    assert_eq!(details["dispatched"], json!(true), "{details:?}");
    let agent_id = details["agent"]["id"].as_string().expect("agent id");
    let dispatch = handles
        .dispatches
        .lock()
        .unwrap()
        .get(agent_id)
        .cloned()
        .expect("child dispatch");
    release_prompt.notify_one();
    tokio::time::timeout(TIMEOUT, dispatch)
        .await
        .expect("child dispatch settles")
        .expect("child dispatch succeeds");
    let persisted = read_multi_agent_agent(&test.control_db_path, &test.session_path, agent_id)
        .expect("read persisted child")
        .expect("child persisted after interrupted eval");
    assert_eq!(persisted.lifecycle, AgentLifecycle::Completed);
    assert_eq!(persisted.result.expect("child report").summary, Some(REPORT.into()));
}

#[tokio::test]
async fn spawn_agent_rejects_missing_runtime_and_invalid_prompts() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let notifier: Arc<dyn DesktopNotifier> = Arc::new(RecordingNotifier::default());

    let missing_runtime = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: None,
        ctx: ctx.clone(),
        desktop_notifier: Arc::clone(&notifier),
        dispatches: Arc::clone(&handles.dispatches),
        handles: None,
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt": "work"}),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    })
    .await
    .expect("spawn");
    assert_eq!(
        text(&missing_runtime),
        "spawn_agent is unavailable: no child session runtime is configured."
    );

    let without_transcript = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(fake_factory("x", false)),
        ctx: ctx.clone(),
        desktop_notifier: Arc::clone(&notifier),
        dispatches: Arc::clone(&handles.dispatches),
        handles: None,
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt": "work"}),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    })
    .await
    .expect("spawn");
    assert_eq!(without_transcript.details.unwrap()["dispatched"], json!(true));

    let invalid_context = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(fake_factory("x", false)),
        ctx,
        desktop_notifier: notifier,
        dispatches: Arc::clone(&handles.dispatches),
        handles: None,
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt": "work", "context": "shared"}),
        store,
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    })
    .await;
    assert_eq!(
        invalid_context.expect_err("invalid context").message,
        "spawn_agent context must be \"fresh\" or \"inherit\""
    );
}

#[tokio::test]
async fn spawn_agent_validates_remote_host_cwd_and_context() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    for (params, message) in [
        (
            json!({"prompt":"work", "host":"  "}),
            "spawn_agent host must be a non-empty pi server host ID",
        ),
        (
            json!({"prompt":"work", "cwd":"/remote"}),
            "spawn_agent cwd requires host",
        ),
        (
            json!({"prompt":"work", "host":"spoke", "context":"inherit"}),
            "spawn_agent on another host starts a fresh session; context \"inherit\" is unavailable",
        ),
    ] {
        let error = spawn_agent(spawn_runtime_input(
            Arc::clone(&store),
            ctx.clone(),
            &handles,
            fake_factory("not dispatched", false),
            params,
        ))
        .await
        .expect_err("invalid placement must fail before starting a child");
        assert_eq!(error.message, message);
    }
    assert!(store.list_active_agents().is_empty());
}

#[tokio::test]
async fn spawn_agent_uses_local_factory_for_local_host_with_cwd_and_inherit_context() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let observed = Arc::new(Mutex::new(Vec::<(String, JsString)>::new()));
    let factory = {
        let observed = Arc::clone(&observed);
        ChildAgentSessionFactory::new(move |input| {
            let context = match input.context {
                pi_coding_agent::bundled_extensions::agents_core::shared::SpawnContext::Fresh => "fresh",
                pi_coding_agent::bundled_extensions::agents_core::shared::SpawnContext::Inherit => "inherit",
            };
            observed
                .lock()
                .expect("factory observations")
                .push((context.to_owned(), input.agent.cwd.clone()));
            Box::pin(async {
                Ok(Arc::new(FakeSession::new("local child", Some("local-child-session")))
                    as Arc<dyn ChildAgentSession>)
            })
        })
    };
    let host = pi_coding_agent::core::remote_host::server_host_id();
    let result = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"prompt":"Inspect the local checkout.", "host":host, "cwd":test.cwd, "context":"inherit", "grantHostAccess":false}),
    ))
    .await
    .expect("local host must use the local child factory");
    let details = result.details.as_ref().expect("spawn details");
    assert_eq!(details["dispatched"], json!(true));
    assert!(
        !text(&result)
            .to_utf8()
            .expect("spawn result is UTF-8")
            .contains(", host:")
    );
    assert_eq!(
        *observed.lock().expect("factory observations"),
        vec![("inherit".to_owned(), JsString::from(test.cwd.as_str()))]
    );

    let agent_id = details["agent"]["id"].as_string().expect("agent ID").to_owned();
    let dispatch = handles
        .dispatches
        .lock()
        .expect("dispatches")
        .get(&agent_id)
        .cloned()
        .expect("dispatch");
    let completed = dispatch.await.expect("dispatch result");
    assert_eq!(completed.lifecycle, AgentLifecycle::Completed);
}

#[tokio::test]
async fn child_spawn_requires_a_stored_active_requester() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) =
        test_context_with_store(&test, Some(Arc::clone(&store)), Some("child-agent".to_owned()), true).await;
    let handles = create_multi_agent_runtime_handles();
    let error = spawn_agent(spawn_runtime_input(
        store,
        ctx,
        &handles,
        fake_factory("x", false),
        json!({"agentType": "explore", "prompt": "work"}),
    ))
    .await
    .expect_err("unknown child identity must not spawn");
    assert_eq!(
        error.message,
        "Agent orchestration is unavailable from child agent runtimes."
    );
}

#[tokio::test]
async fn cancelling_child_cannot_start_explore_consultation() {
    let test = test_dir();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let mut requester = empty_agent("cancelling-requester");
    requester.lifecycle = AgentLifecycle::Cancelling;
    store
        .publish_lifecycle_coordinator_snapshot(&requester)
        .expect("publish cancelling requester");

    let (_runner, ctx) = test_context_with_store(
        &test,
        Some(Arc::clone(&store)),
        Some(requester.id.to_utf8().expect("requester ID")),
        true,
    )
    .await;
    let handles = create_multi_agent_runtime_handles();
    let factory_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let factory = ChildAgentSessionFactory::new({
        let factory_calls = Arc::clone(&factory_calls);
        move |_| {
            factory_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                Ok(Arc::new(FakeSession::new("unexpected", Some("unexpected-session"))) as Arc<dyn ChildAgentSession>)
            })
        }
    });

    let error = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"agentType": "explore", "prompt": "inspect the source"}),
    ))
    .await
    .expect_err("cancelling requester cannot start a consultation");

    assert_eq!(
        error.message,
        "Agent orchestration is unavailable from child agent runtimes."
    );
    assert_eq!(factory_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(store.list_agents().len(), 1);
}

#[tokio::test]
async fn terminal_child_cannot_start_explore_consultation() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let requester = seed_child(&store, &test, "completed-requester", "completed-requester-session");
    let completed = finalize_test_child_without_projecting_terminal_outbox(&test, &store, &requester, "completed");
    assert_eq!(completed.lifecycle, AgentLifecycle::Completed);
    store
        .restore_from_session_manager(&TestPersistence {
            control_db_path: test.control_db_path.clone(),
            session_path: test.session_path.clone(),
        })
        .expect("restore completed requester");

    let (_runner, ctx) = test_context_with_store(
        &test,
        Some(Arc::clone(&store)),
        Some(requester.id.to_utf8().expect("requester ID")),
        true,
    )
    .await;
    let handles = create_multi_agent_runtime_handles();
    let factory_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let factory = ChildAgentSessionFactory::new({
        let factory_calls = Arc::clone(&factory_calls);
        move |_| {
            factory_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                Ok(Arc::new(FakeSession::new("unexpected", Some("unexpected-session"))) as Arc<dyn ChildAgentSession>)
            })
        }
    });

    let error = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"agentType": "explore", "prompt": "inspect the source"}),
    ))
    .await
    .expect_err("terminal requester cannot start a consultation");

    assert_eq!(
        error.message,
        "Agent orchestration is unavailable from child agent runtimes."
    );
    assert_eq!(factory_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(store.list_agents().len(), 1);
}

#[tokio::test]
async fn child_can_start_one_explore_consultation_and_retry_after_it_finishes() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let requester = seed_child(&store, &test, "requester", "requester-session");
    let (_runner, requester_ctx) = test_context_with_store(
        &test,
        Some(Arc::clone(&store)),
        Some(requester.id.to_utf8().expect("requester ID")),
        true,
    )
    .await;
    let handles = create_multi_agent_runtime_handles();
    let factory_started = Arc::new(tokio::sync::Notify::new());
    let factory_release = Arc::new(tokio::sync::Notify::new());
    let prompt_release = Arc::new(tokio::sync::Notify::new());
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let created = Arc::new(Mutex::new(Vec::<(
        AgentSnapshot,
        pi_coding_agent::bundled_extensions::agents_core::shared::SpawnContext,
    )>::new()));
    let factory = delayed_consultation_factory(&factory_started, &factory_release, &prompt_release, &calls, &created);

    let first = tokio::spawn(spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        requester_ctx.clone(),
        &handles,
        factory.clone(),
        json!({"agentType": "explore", "prompt": "inspect the source"}),
    )));
    tokio::time::timeout(std::time::Duration::from_secs(2), factory_started.notified())
        .await
        .expect("first consultation entered session creation");

    assert_pending_consultation_rejections(&store, &requester_ctx, &handles, &factory, &calls).await;

    factory_release.notify_one();
    let (first_agent, first_context) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some((agent, context)) = created.lock().expect("created consultation inputs").first().cloned() {
                let dispatch_started = handles.dispatches.lock().expect("dispatches").contains_key(&agent.id);
                if dispatch_started {
                    return (agent, context);
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("consultation dispatch started");
    assert!(
        !first.is_finished(),
        "consultation spawn must await child dispatch settlement"
    );
    assert_eq!(
        first_context,
        pi_coding_agent::bundled_extensions::agents_core::shared::SpawnContext::Fresh
    );
    assert!(pi_coding_agent::bundled_extensions::agents_core::shared::is_explore_consultation(&first_agent));
    assert_eq!(first_agent.parent_id, Some(requester.id.clone()));

    let (_consultation_runner, consultation_ctx) = test_context_with_store(
        &test,
        Some(Arc::clone(&store)),
        Some(first_agent.id.to_utf8().expect("consultation ID")),
        true,
    )
    .await;
    assert_active_consultation_rejections(&store, consultation_ctx, &requester_ctx, &handles, &factory, &calls).await;

    prompt_release.notify_one();
    let first_result = tokio::time::timeout(std::time::Duration::from_secs(2), first)
        .await
        .expect("consultation must finish")
        .expect("spawn task")
        .expect("consultation spawn result");
    let first_details = first_result.details.expect("first consultation details");
    assert_eq!(first_details["dispatched"], json!(true));
    assert_eq!(first_details["agent"]["id"], json!(first_agent.id));
    let completed = read_multi_agent_agent(&test.control_db_path, &test.session_path, &first_agent.id)
        .expect("read consultation")
        .expect("persisted consultation");
    assert_eq!(completed.lifecycle, AgentLifecycle::Completed);
    assert!(pi_coding_agent::bundled_extensions::agents_core::shared::is_explore_consultation(&completed));

    let second_result = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        requester_ctx,
        &handles,
        factory,
        json!({"agentType": "explore", "prompt": "inspect again"}),
    ))
    .await
    .expect("a later consultation is allowed");
    let second_details = second_result.details.expect("second consultation details");
    assert_eq!(second_details["dispatched"], json!(true));
    assert_ne!(second_details["agent"]["id"], json!(first_agent.id));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

type ConsultationInputs = Arc<
    Mutex<
        Vec<(
            AgentSnapshot,
            pi_coding_agent::bundled_extensions::agents_core::shared::SpawnContext,
        )>,
    >,
>;

fn delayed_consultation_factory(
    factory_started: &Arc<tokio::sync::Notify>,
    factory_release: &Arc<tokio::sync::Notify>,
    prompt_release: &Arc<tokio::sync::Notify>,
    calls: &Arc<std::sync::atomic::AtomicUsize>,
    created: &ConsultationInputs,
) -> ChildAgentSessionFactory {
    ChildAgentSessionFactory::new({
        let factory_started = Arc::clone(factory_started);
        let factory_release = Arc::clone(factory_release);
        let prompt_release = Arc::clone(prompt_release);
        let calls = Arc::clone(calls);
        let created = Arc::clone(created);
        move |input| {
            let call = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            created
                .lock()
                .expect("created consultation inputs")
                .push((input.agent.clone(), input.context));
            if call == 0 {
                factory_started.notify_one();
            }
            let factory_release = Arc::clone(&factory_release);
            let prompt_release = Arc::clone(&prompt_release);
            Box::pin(async move {
                if call == 0 {
                    factory_release.notified().await;
                }
                let mut session = FakeSession::new("consultation report", Some("consultation-session"));
                if call == 0 {
                    session.prompt_gate = Some(prompt_release);
                }
                Ok(Arc::new(session) as Arc<dyn ChildAgentSession>)
            })
        }
    })
}

async fn assert_pending_consultation_rejections(
    store: &Arc<MultiAgentStore>,
    requester_ctx: &ExtensionContext,
    handles: &pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    factory: &ChildAgentSessionFactory,
    calls: &std::sync::atomic::AtomicUsize,
) {
    for (params, expected) in [
        (
            json!({"prompt": "missing type"}),
            "Child agents can only spawn explore consultations.",
        ),
        (
            json!({"agentType": "implement", "prompt": "wrong type"}),
            "Child agents can only spawn explore consultations.",
        ),
        (
            json!({"agentType": "explore", "parentId": "someone-else", "prompt": "wrong parent"}),
            "Explore consultations must belong to the requesting child.",
        ),
        (
            json!({"agentType": "explore", "prompt": "duplicate while starting"}),
            "This child already has an active explore consultation.",
        ),
    ] {
        let error = spawn_agent(spawn_runtime_input(
            Arc::clone(store),
            requester_ctx.clone(),
            handles,
            factory.clone(),
            params,
        ))
        .await
        .expect_err("invalid or duplicate consultation must fail");
        assert_eq!(error.message, expected);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    assert_eq!(store.list_agents().len(), 1);
}

async fn assert_active_consultation_rejections(
    store: &Arc<MultiAgentStore>,
    consultation_ctx: ExtensionContext,
    requester_ctx: &ExtensionContext,
    handles: &pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    factory: &ChildAgentSessionFactory,
    calls: &std::sync::atomic::AtomicUsize,
) {
    let nested_error = spawn_agent(spawn_runtime_input(
        Arc::clone(store),
        consultation_ctx,
        handles,
        factory.clone(),
        json!({"agentType": "explore", "prompt": "recursive"}),
    ))
    .await
    .expect_err("consultations cannot delegate");
    assert_eq!(
        nested_error.message,
        "Agent orchestration is unavailable from child agent runtimes."
    );

    let active_error = spawn_agent(spawn_runtime_input(
        Arc::clone(store),
        requester_ctx.clone(),
        handles,
        factory.clone(),
        json!({"agentType": "explore", "prompt": "duplicate while running"}),
    ))
    .await
    .expect_err("an active consultation blocks a second one");
    assert_eq!(
        active_error.message,
        "This child already has an active explore consultation."
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn parent_child_drains_runtime_coordination_after_a_consultation_finishes() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let drain_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let factory = consultation_completion_factory(&store, &test, &drain_calls);
    let result = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"agentType": "implement", "prompt": "wait for consultation"}),
    ))
    .await
    .expect("spawn requester");
    let parent_id = result.details.expect("spawn details")["agent"]["id"]
        .as_string()
        .expect("requester ID")
        .to_owned();
    let dispatch = handles
        .dispatches
        .lock()
        .expect("dispatches")
        .get(&parent_id)
        .cloned()
        .expect("requester dispatch");
    let parent = dispatch.await.expect("requester completion");

    assert_eq!(parent.lifecycle, AgentLifecycle::Completed);
    assert_eq!(drain_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let consultation = store
        .get_agent(&"completed-consultation".into())
        .expect("consultation row");
    assert!(pi_coding_agent::bundled_extensions::agents_core::shared::is_explore_consultation(&consultation));
    let notices = store
        .list_pending_lifecycle_notifications_for_agent(
            &consultation.id,
            pi_coding_agent::core::multi_agent_store::LifecycleNotificationLifecycle::Completed,
        )
        .expect("consultation notification");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].to_agent_id, parent.id);
}

fn consultation_completion_factory(
    store: &Arc<MultiAgentStore>,
    test: &TestDir,
    drain_calls: &Arc<std::sync::atomic::AtomicUsize>,
) -> ChildAgentSessionFactory {
    use pi_coding_agent::core::lifecycle_coordinator::{FinalizeChildCommandInput, LifecycleCommandResult};

    ChildAgentSessionFactory::new({
        let store = Arc::clone(store);
        let cwd = test.cwd.clone();
        let owner_session_id = test.session_id.clone();
        let control_db_path = test.control_db_path.clone();
        let session_path = test.session_path.clone();
        let drain_calls = Arc::clone(drain_calls);
        move |input| {
            let parent_id = input.agent.id.clone();
            let store = Arc::clone(&store);
            let cwd = cwd.clone();
            let owner_session_id = owner_session_id.clone();
            let control_db_path = control_db_path.clone();
            let session_path = session_path.clone();
            let drain_calls = Arc::clone(&drain_calls);
            Box::pin(async move {
                let mut session = FakeSession::new("requester completed", Some("requester-session"));
                session.drain_calls = Some(drain_calls);
                session.on_prompt = Some(Arc::new(move || {
                    let consultation = seed_explore_consultation_under_parent(
                        &store,
                        &parent_id,
                        "completed-consultation",
                        &owner_session_id,
                        &cwd,
                    );
                    let ownership = pi_coding_agent::core::session_control_db::read_multi_agent_runtime_ownership(
                        &control_db_path,
                        &session_path,
                        &consultation.id,
                    )
                    .expect("read consultation ownership")
                    .expect("consultation ownership");
                    let coordinator =
                        pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator(
                            &store,
                        )
                        .expect("coordinator");
                    let completed = coordinator
                        .finalize_child(&FinalizeChildCommandInput {
                            agent: consultation,
                            ownership,
                            error: None,
                            result: Some(AgentResult {
                                summary: Some("consultation report".into()),
                                file_refs: None,
                                duration_ms: None,
                                tool_call_id: None,
                            }),
                            terminal_lifecycle: "completed".into(),
                        })
                        .expect("finalize consultation");
                    let LifecycleCommandResult::Ok { agent: completed } = completed else {
                        panic!("consultation completion failed: {completed:?}");
                    };
                    store
                        .publish_terminal_outbox_snapshot(&completed)
                        .expect("publish completed consultation");
                }));
                Ok(Arc::new(session) as Arc<dyn ChildAgentSession>)
            })
        }
    })
}

use crate::shared_oracle as repin_oracle;

#[tokio::test]
async fn child_response_ignores_inherited_text_and_fails_terminal_model_error() {
    for response_error in [None, Some(JsString::from("model rejected")), Some(JsString::default())] {
        let test = test_dir();
        let store = store_with_persistence(&test);
        let (_runner, ctx) = test_context(&test, None, None, false).await;
        let handles = create_multi_agent_runtime_handles();
        let expected_error = response_error.clone();
        let factory = ChildAgentSessionFactory::new(move |_| {
            let response_error = response_error.clone();
            Box::pin(async move {
                let mut session = FakeSession::new("current report", Some("child-session"));
                let mut old = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux", 0.0);
                old.content
                    .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
                        "inherited answer",
                    )));
                session
                    .messages
                    .lock()
                    .unwrap()
                    .push(Arc::new(AgentMessage::Assistant(Box::new(old))));
                session.response_error = response_error;
                Ok(Arc::new(session) as Arc<dyn ChildAgentSession>)
            })
        });
        let result = spawn_agent(SpawnAgentRuntimeInput {
            active_tool_call_id: None,
            signal: None,
            create_child_session: Some(factory),
            ctx,
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            ownerships: Arc::clone(&handles.ownerships),
            params: json!({"prompt":"work"}),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
            _marker: std::marker::PhantomData,
        })
        .await
        .unwrap();
        let details = result.details.unwrap();
        assert_eq!(details["dispatched"], json!(true));
        let id = details["agent"]["id"].as_string().unwrap();
        let terminal = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let current = store.get_agent(id).unwrap();
                if !pi_coding_agent::core::multi_agent_store::is_active_lifecycle(current.lifecycle) {
                    break current;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if let Some(error) = expected_error {
            assert_eq!(terminal.lifecycle, AgentLifecycle::Failed);
            let expected = if error.is_empty() {
                JsString::from("Child model request ended with error")
            } else {
                error
            };
            assert_eq!(terminal.error.unwrap().message, expected);
        } else {
            assert_eq!(terminal.lifecycle, AgentLifecycle::Completed);
            assert_eq!(
                terminal.result.as_ref().and_then(|result| result.summary.as_ref()),
                Some(&JsString::from("current report")),
                "Current report must be used instead of inherited answer"
            );
        }
    }
}

#[test]
fn frozen_child_response_matrix_preserves_identity_errors_and_utf16() {
    use pi_coding_agent::bundled_extensions::agents_core::child_response::read_current_child_assistant_text;
    let mut ts = repin_oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    let assistant = |text: JsString, error: Option<JsString>| {
        let mut message = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux", 1.0);
        message
            .content
            .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
                text,
            )));
        if error.is_some() {
            message.stop_reason = pi_ai::types::StopReason::Error;
            message.error_message = error;
        }
        json!(AgentMessage::Assistant(Box::new(message)))
    };
    let old = assistant("old".into(), None);
    let empty = assistant("".into(), None);
    let raw = assistant(JsString::from_utf16(vec![0xD800, 0x78, 0xDC00]), None);
    let failed = assistant("do not use".into(), Some("raw error".into()));
    let fallback = assistant("".into(), Some("".into()));
    let narration = {
        let mut message = assistant("".into(), None);
        message["content"] = json!([
            {"type":"thinking","thinking":"private thoughts","thinkingSignature":"invalid"},
            {"type":"thinking","thinking":"Public narration report","thinkingSignature":"CAQSEwoRCBIYAjgBQgluYXJyYXRpb24="}
        ]);
        message
    };
    let private_thinking = {
        let mut message = assistant("".into(), None);
        message["content"] = json!([{"type":"thinking","thinking":"Private only","thinkingSignature":"invalid"}]);
        message
    };
    let mut cases = vec![
        (vec![], 0),
        (vec![old.clone()], 1),
        (vec![old.clone(), empty.clone()], 1),
        (vec![old.clone(), old.clone()], 1),
        (vec![old.clone(), raw.clone(), empty.clone()], 1),
        (vec![old.clone(), failed.clone()], 1),
        (vec![fallback], 0),
        (vec![failed, raw.clone()], 1),
        (vec![raw], 0),
        (vec![narration], 0),
        (vec![private_thinking], 0),
    ];
    cases.extend(parent_contact_response_cases(assistant));
    for (messages, previous_count) in cases {
        let source =
            ts.request(&json!({"id":3,"op":"childResponse","messages":messages,"previousCount":previous_count}));
        let native: Vec<Arc<AgentMessage>> = messages
            .iter()
            .map(|value| Arc::new(pi_js_compat::js_json::from_value(value).unwrap()))
            .collect();
        let actual = read_current_child_assistant_text(&native, &native[..previous_count]);
        let response = match actual {
            Ok(output) => json!({"id":3,"ok":true,"output":output}),
            Err(message) => json!({"id":3,"ok":false,"error":{"name":"Error","message":message}}),
        };
        assert_eq!(source, response, "messages={messages:?}; previous={previous_count}");
    }
}

fn parent_contact_response_cases(assistant: impl Fn(JsString, Option<JsString>) -> Value) -> Vec<(Vec<Value>, usize)> {
    let contact_call = {
        let mut message = assistant("".into(), None);
        message["content"] = json!([{
            "type":"toolCall","id":"parent-report","name":"contact_parent",
            "arguments":{"body":"Current child report"}
        }]);
        message
    };
    let parent_result = |status: &str, is_error: bool, call_id: &str, message_id: &str| {
        json!({
            "role":"toolResult","toolCallId":call_id,"toolName":"contact_parent",
            "content":[{"type":"text","text":"Contacted parent."}],"isError":is_error,"timestamp":2,
            "details":{"message":{"id":message_id,"status":status}}
        })
    };
    vec![
        (vec![contact_call.clone()], 0),
        (vec![parent_result("pending", false, "parent-report", "message-1")], 0),
        (
            vec![
                parent_result("pending", false, "parent-report", "message-1"),
                contact_call.clone(),
            ],
            0,
        ),
        (
            vec![
                contact_call.clone(),
                parent_result("pending", false, "parent-report", "message-1"),
            ],
            0,
        ),
        (
            vec![
                contact_call.clone(),
                parent_result("claimed", false, "parent-report", "message-1"),
            ],
            0,
        ),
        (
            vec![
                contact_call.clone(),
                parent_result("accepted", false, "parent-report", "message-1"),
            ],
            0,
        ),
        (
            vec![
                contact_call.clone(),
                parent_result("failed", false, "parent-report", "message-1"),
            ],
            0,
        ),
        (
            vec![
                contact_call.clone(),
                parent_result("pending", true, "parent-report", "message-1"),
            ],
            0,
        ),
        (
            vec![
                contact_call.clone(),
                parent_result("pending", false, "other-call", "message-1"),
            ],
            0,
        ),
        (
            vec![
                contact_call.clone(),
                parent_result("pending", false, "parent-report", ""),
            ],
            0,
        ),
        (
            {
                let mut blank = contact_call.clone();
                blank["content"] = json!([{
                    "type":"toolCall","id":"parent-report","name":"contact_parent","arguments":{"body":" \t "}
                }]);
                vec![blank, parent_result("pending", false, "parent-report", "message-1")]
            },
            0,
        ),
    ]
}

#[tokio::test]
async fn child_shutdown_does_not_invalidate_shared_parent_dispatches() {
    use pi_coding_agent::core::extensions::types::{SessionShutdownEvent, SessionShutdownReason};
    let mut ts = repin_oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    for (child, reason, label) in [
        (true, SessionShutdownReason::Quit, "quit"),
        (false, SessionShutdownReason::Reload, "reload"),
        (false, SessionShutdownReason::Quit, "quit"),
    ] {
        let test = test_dir();
        let store = store_with_persistence(&test);
        let options = MultiAgentExtensionOptions {
            store: Some(Arc::clone(&store)),
            runtime_handles: Some(create_multi_agent_runtime_handles()),
            ..Default::default()
        };
        let extension = load_extension_from_factory(
            Arc::new(move |pi| {
                let result = multi_agent_extension(pi, &options);
                Box::pin(async move { result })
            }),
            &test.cwd.clone().into(),
            Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
            create_extension_runtime(),
            &"<core>".into(),
        )
        .await
        .unwrap();
        let hooks = extension.read().handlers.session_shutdown.clone();
        let (_runner, ctx) = test_context(&test, None, child.then(|| "child".to_owned()), child).await;
        let before = store.get_restore_generation();
        for hook in hooks {
            hook.call(
                SessionShutdownEvent {
                    reason,
                    target_session_file: None,
                    close_transcript: None,
                },
                ctx.clone(),
            )
            .await
            .unwrap();
        }
        let source = ts.request(&json!({"id":7,"op":"shutdownScope","child":child,"reason":label}));
        assert_eq!(source["ok"], json!(true), "{source:?}");
        assert_eq!(
            source["output"],
            json!({"invalidations":store.get_restore_generation()-before}),
            "child={child}, reason={label}"
        );
    }
}

#[test]
fn explore_consultation_marker_round_trips_through_frozen_typescript() {
    use pi_coding_agent::bundled_extensions::agents_core::shared::is_explore_consultation;

    let test = test_dir();
    let store = store_with_persistence(&test);
    let requester = seed_child(&store, &test, "requester", "requester-session");
    let native = seed_consultation(
        &store,
        &test,
        "native-consultation",
        "native-consultation-session",
        requester.id.clone(),
    );

    let mut ts = repin_oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    let source_read = ts.request(&json!({
        "op": "exploreConsultationMarker",
        "action": "read",
        "db": test.control_db_path,
        "sessionPath": test.session_path,
        "agentId": native.id,
    }));
    assert_eq!(source_read["ok"], json!(true), "{source_read:?}");
    assert_eq!(source_read["output"]["exploreConsultation"], json!(true));

    let serialized_agent = pi_js_compat::js_json::to_value(&native).expect("source agent JSON");
    let mut source_agent: serde_json::Value =
        serde_json::from_str(&pi_js_compat::js_json::stringify_lossless(&serialized_agent))
            .expect("JSON-compatible source agent");
    let serde_json::Value::Object(source_agent) = &mut source_agent else {
        panic!("agent serialization must produce an object");
    };
    source_agent.remove("exploreConsultation");
    source_agent.insert("exploreConsultation".into(), serde_json::Value::Bool(true));
    source_agent.insert("id".into(), serde_json::json!("typescript-consultation"));
    source_agent.insert("parentId".into(), serde_json::json!(requester.id));
    let source_write = ts.request(&json!({
        "op": "exploreConsultationMarker",
        "action": "write",
        "db": test.control_db_path,
        "sessionPath": test.session_path,
        "ownerSessionId": test.session_id,
        "agent": source_agent,
    }));
    assert_eq!(source_write["ok"], json!(true), "{source_write:?}");
    assert_eq!(source_write["output"]["exploreConsultation"], json!(true));
    let restored = read_multi_agent_agent(
        &test.control_db_path,
        &test.session_path,
        JsString::from("typescript-consultation"),
    )
    .expect("read TypeScript consultation")
    .expect("persisted TypeScript consultation");
    assert!(is_explore_consultation(&restored));
    assert_eq!(restored.parent_id, Some(requester.id));
}

#[test]
fn detached_memory_selection_and_cleanup_failures_match_frozen() {
    use pi_coding_agent::bundled_extensions::agents_core::control_runtime::{
        read_detached_runtime_agent_ids, request_direct_detached_runtime_cancellations,
    };
    use pi_coding_agent::bundled_extensions::agents_core::shared::empty_agent;
    let mut ts = repin_oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    let mut active = json!(empty_agent("detached"));
    active["agentType"] = json!("background");
    active["parentId"] = json!("parent");
    active["lifecycle"] = json!("running");
    active["detached"] = json!(true);
    active["worker"] = json!({"adapter":"runtime","handleId":"job"});
    active["result"] = json!({"fileRefs":[{"path":"/tmp/output","label":"Pyrun output"}]});
    let mut terminal = active.clone();
    terminal["lifecycle"] = json!("completed");
    let mut other_parent = active.clone();
    other_parent["parentId"] = json!("other");
    let mut other_worker = active.clone();
    other_worker["worker"] = json!({"adapter":"terminal","handleId":"job"});
    for agents in [
        vec![],
        vec![active],
        vec![terminal],
        vec![other_parent],
        vec![other_worker],
    ] {
        let source = ts.request(
            &json!({"id":4,"op":"detachedMemory","agents":agents,"ids":["detached","unknown"],"parent":"parent"}),
        );
        assert_eq!(source["ok"], json!(true), "{source:?}");
        let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
        for value in &agents {
            store
                .publish_lifecycle_coordinator_snapshot(&pi_js_compat::js_json::from_value(value).unwrap())
                .unwrap();
        }
        let ids = read_detached_runtime_agent_ids(&store, &["detached".into(), "unknown".into()]).unwrap();
        let direct_error = request_direct_detached_runtime_cancellations(&store, &"parent".into(), &"cleanup".into())
            .err()
            .map(|error| error.message);
        assert_eq!(
            source["output"],
            json!({"ids":ids.into_iter().collect::<Vec<_>>(),"directError":direct_error})
        );
    }
}

#[test]
fn detached_cancellation_treats_absent_persisted_state_as_empty() {
    use pi_coding_agent::bundled_extensions::agents_core::control_runtime::{
        read_detached_runtime_agent_ids, request_direct_detached_runtime_cancellations,
    };

    let test = test_dir();
    let store = store_with_persistence(&test);
    assert!(
        pi_coding_agent::core::session_control_db::read_multi_agent_state(&test.control_db_path, &test.session_path)
            .unwrap()
            .is_none()
    );

    let detached_ids = read_detached_runtime_agent_ids(&store, &["detached".into()]).unwrap();
    assert!(detached_ids.is_empty());
    assert!(request_direct_detached_runtime_cancellations(&store, &"parent".into(), &"cleanup".into()).is_ok());
    assert!(
        pi_coding_agent::core::session_control_db::read_multi_agent_state(&test.control_db_path, &test.session_path)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn frozen_settlement_abort_and_detached_predicate_match() {
    use pi_coding_agent::bundled_extensions::agents_core::control_runtime::is_detached_runtime_agent;
    use pi_coding_agent::bundled_extensions::agents_core::shared::empty_agent;
    let mut ts = repin_oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    for cancelling in [false, true] {
        let source = ts.request(&json!({"id":1,"op":"settlementAbort","cancelling":cancelling}));
        assert_eq!(source["ok"], json!(true), "{source:?}");
        assert_eq!(
            source["output"],
            json!({"settledBeforeUpdate":!cancelling,"listenersAfterFinish":0})
        );
    }
    let mut agent = json!(empty_agent("runtime"));
    agent["agentType"] = json!("background");
    agent["lifecycle"] = json!("running");
    agent["detached"] = json!(true);
    agent["worker"] = json!({"adapter":"runtime","handleId":"job"});
    agent["result"] = json!({"fileRefs":[{"path":"output","label":"Bash output"}]});
    let mut cases = vec![agent.clone()];
    for (key, value) in [
        ("detached", json!(false)),
        ("worker", json!({"adapter":"terminal","handleId":"job"})),
        ("agentType", json!("worker")),
        ("result", json!({"fileRefs":[{"path":"output","label":"Other output"}]})),
        ("result", Value::Null),
    ] {
        let mut other = agent.clone();
        other[key] = value;
        cases.push(other);
    }
    agent["result"] = json!({"fileRefs":[{"path":"first"},{"path":"output","label":"Pyrun output"}]});
    cases.push(agent);
    for agent in cases {
        let source = ts.request(&json!({"id":2,"op":"isDetached","agent":agent}));
        assert_eq!(source["ok"], json!(true), "{source:?}");
        let native: AgentSnapshot = pi_js_compat::js_json::from_value(&agent).unwrap();
        assert_eq!(source["output"], json!(is_detached_runtime_agent(&native)), "{agent:?}");
    }
}

#[tokio::test]
async fn child_terminal_path_cancels_detached_runtime_before_settling() {
    use pi_coding_agent::core::lifecycle_coordinator::{LifecycleCommandResult, OwnedLifecycleCommandInput};
    use pi_coding_agent::core::session_control_db::{
        RuntimeMailboxAddress, RuntimeMailboxRegistrationOptions, register_runtime_mailbox_listener,
    };
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    let owner_id = ctx.session_manager().unwrap().get_session_id().to_owned();
    register_runtime_mailbox_listener(
        &test.control_db_path,
        &RuntimeMailboxAddress {
            session_id: owner_id.clone(),
            agent_id: None,
        },
        identity.pid,
        Some(&test.session_path),
        RuntimeMailboxRegistrationOptions::default(),
    )
    .unwrap();
    let detached = Arc::new(Mutex::new(None));
    let captured = Arc::clone(&detached);
    let factory_store = Arc::clone(&store);
    let factory = detached_child_parent_factory(factory_store, captured, identity, owner_id);
    let result = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(factory),
        ctx,
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt":"work"}),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    })
    .await
    .unwrap();
    assert_eq!(
        result.details.as_ref().unwrap()["dispatched"],
        json!(true),
        "{result:?}"
    );
    let parent_id = result.details.unwrap()["agent"]["id"].as_string().unwrap().clone();
    let (coordinator, child, ownership) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(detached) = detached.lock().unwrap().take() {
                break detached;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let cancelling = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let current = read_multi_agent_agent(&test.control_db_path, &test.session_path, &child.id)
                .unwrap()
                .unwrap();
            if current.lifecycle == AgentLifecycle::Cancelling {
                break current;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("terminal cleanup must cancel direct detached child");
    assert_eq!(cancelling.extra.get("suppressTerminalNotification"), Some(&json!(true)));
    assert_eq!(store.get_agent(&parent_id).unwrap().lifecycle, AgentLifecycle::Running);
    let LifecycleCommandResult::Ok { agent: aborted } = coordinator
        .acknowledge_cancellation(&OwnedLifecycleCommandInput {
            agent: cancelling,
            ownership,
        })
        .unwrap()
    else {
        panic!("acknowledge")
    };
    store.publish_lifecycle_coordinator_snapshot(&aborted).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while store.get_agent(&parent_id).unwrap().lifecycle == AgentLifecycle::Running {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        store.get_agent(&parent_id).unwrap().lifecycle,
        AgentLifecycle::Completed
    );
}

type DetachedChildCapture = Arc<
    Mutex<
        Option<(
            Arc<pi_coding_agent::core::lifecycle_coordinator::LifecycleCoordinator>,
            AgentSnapshot,
            pi_coding_agent::core::session_control_db::MultiAgentRuntimeOwnership,
        )>,
    >,
>;

fn detached_child_parent_factory(
    factory_store: Arc<MultiAgentStore>,
    captured: DetachedChildCapture,
    identity: pi_coding_agent::core::runtime_process::ProcessIdentity,
    owner_id: JsString,
) -> ChildAgentSessionFactory {
    use pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator;
    use pi_coding_agent::core::lifecycle_coordinator::PrepareChildCommandInput;
    use pi_coding_agent::core::multi_agent_store::SpawnAgent;
    use pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult;

    ChildAgentSessionFactory::new(move |input| {
        let store = Arc::clone(&factory_store);
        let captured = Arc::clone(&captured);
        let identity = identity.clone();
        let owner_id = owner_id.clone();
        Box::pin(async move {
            let mut session = FakeSession::new("parent done", Some("parent-session"));
            session.on_prompt = Some(Arc::new(move || {
                let coordinator = create_lifecycle_coordinator(&store).unwrap();
                let spawn: SpawnAgent = pi_js_compat::js_json::from_value(&json!({
                    "parentId":input.agent.id,"displayName":"background-job","agentType":"background","cwd":"/tmp",
                    "permission":{"policy":"on-request","narrowed":true},"worker":{"adapter":"runtime","handleId":"job"}
                }))
                .unwrap();
                let prepared = coordinator
                    .prepare_child(&PrepareChildCommandInput {
                        spawn,
                        agent_id: None,
                        detached: Some(true),
                        result: Some(
                            pi_js_compat::js_json::from_value(
                                &json!({"fileRefs":[{"path":"/tmp/job","label":"Bash output"}]}),
                            )
                            .unwrap(),
                        ),
                    })
                    .unwrap();
                let result = coordinator
                    .commit_running_child(&prepared, &owner_id, &identity, None)
                    .unwrap();
                let CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, ownership } = result else {
                    panic!("child commit {result:?}")
                };
                store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
                *captured.lock().unwrap() = Some((coordinator, *agent, *ownership));
            }));
            Ok(Arc::new(session) as Arc<dyn ChildAgentSession>)
        })
    })
}

#[tokio::test]
async fn cancelling_parent_waits_for_descendants_even_after_abort() {
    use pi_coding_agent::bundled_extensions::agents_core::dispatch_runtime::wait_for_active_descendants;
    use pi_coding_agent::bundled_extensions::agents_core::shared::empty_agent;
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let mut parent = empty_agent("parent");
    parent.lifecycle = AgentLifecycle::Cancelling;
    let mut child = empty_agent("child");
    child.parent_id = Some(parent.id.clone());
    child.lifecycle = AgentLifecycle::Running;
    store.publish_lifecycle_coordinator_snapshot(&parent).unwrap();
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    let controller = pi_js_compat::abort::AbortController::new();
    controller.abort(None);
    let signal = controller.signal();
    let waiting = wait_for_active_descendants(&store, &parent.id, Some(&signal));
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut waiting)
            .await
            .is_err()
    );
    child.lifecycle = AgentLifecycle::Completed;
    child.revision += 1;
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn descendant_settlement_reconciles_persisted_newer_revision_without_local_event() {
    use pi_coding_agent::bundled_extensions::agents_core::dispatch_runtime::wait_for_active_descendants;
    use pi_coding_agent::bundled_extensions::agents_core::shared::empty_agent;
    use pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent;
    let test = test_dir();
    let store = store_with_persistence(&test);
    let recent_update = pi_coding_agent::utils::iso_time::now_iso_string();
    let mut child = empty_agent("child");
    child.parent_id = Some("parent".into());
    child.lifecycle = AgentLifecycle::Running;
    child.revision = 3;
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    let mut stale = child.clone();
    stale.revision = 2;
    stale.lifecycle = AgentLifecycle::Completed;
    stale.updated_at = recent_update.clone().into();
    bootstrap_multi_agent_agent(&test.control_db_path, &test.session_path, &child.id, &json!(stale)).unwrap();
    let mut grandchild = child.clone();
    grandchild.id = "grandchild".into();
    grandchild.parent_id = Some(child.id.clone());
    grandchild.revision = 1;
    bootstrap_multi_agent_agent(
        &test.control_db_path,
        &test.session_path,
        &grandchild.id,
        &json!(grandchild),
    )
    .unwrap();
    let mut unrelated = child.clone();
    unrelated.id = "unrelated".into();
    unrelated.parent_id = None;
    bootstrap_multi_agent_agent(
        &test.control_db_path,
        &test.session_path,
        &unrelated.id,
        &json!(unrelated),
    )
    .unwrap();
    let parent_id = JsString::from("parent");
    let waiting = wait_for_active_descendants(&store, &parent_id, None);
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut waiting)
            .await
            .is_err()
    );
    assert_eq!(
        store.get_agent(&child.id).unwrap().revision,
        3,
        "stale persisted state must not replace newer local state"
    );
    assert!(
        store.get_agent(&grandchild.id).is_some(),
        "missing persisted descendants must be published"
    );
    assert!(store.get_agent(&unrelated.id).is_none());
    child.lifecycle = AgentLifecycle::Completed;
    child.revision = 4;
    child.updated_at = recent_update.clone().into();
    grandchild.lifecycle = AgentLifecycle::Completed;
    grandchild.revision = 2;
    grandchild.updated_at = recent_update.into();
    bootstrap_multi_agent_agent(&test.control_db_path, &test.session_path, &child.id, &json!(child)).unwrap();
    bootstrap_multi_agent_agent(
        &test.control_db_path,
        &test.session_path,
        &grandchild.id,
        &json!(grandchild),
    )
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
        .await
        .expect("250ms persisted poll")
        .unwrap();
    assert_eq!(store.get_agent(&child.id).unwrap().revision, 4);
    assert_eq!(store.get_agent(&child.id).unwrap().lifecycle, AgentLifecycle::Completed);
    assert_eq!(
        store.get_agent(&grandchild.id).unwrap().lifecycle,
        AgentLifecycle::Completed
    );
}

#[tokio::test]
async fn cancel_agent_requests_cancellation_for_owned_runtime() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let result = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(ChildAgentSessionFactory::new(|_input| {
            Box::pin(async {
                Ok(Arc::new(FakeSession::new("running", Some("child-session"))) as Arc<dyn ChildAgentSession>)
            })
        })),
        ctx,
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt": "work"}),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    })
    .await
    .expect("spawn");
    let agent_id = result.details.expect("details")["agent"]["id"]
        .as_string()
        .expect("id")
        .to_owned();

    let cancelled = cancel_agent(
        &store,
        &handles,
        &CancelAgentParams {
            agent_id: agent_id.clone(),
            reason: Some("done".to_owned().into()),
        },
        &"owner-session".into(),
    )
    .await
    .expect("cancel");
    assert!(
        text(&cancelled).starts_with("Cancellation requested for ") || text(&cancelled).starts_with("Cancelled "),
        "unexpected text: {:?}",
        text(&cancelled)
    );
    let agent = store.get_agent(&agent_id).expect("agent");
    assert!(matches!(
        agent.lifecycle,
        AgentLifecycle::Cancelling | AgentLifecycle::Aborted
    ));
}

#[tokio::test]
async fn cancel_agent_reports_finished_agent_without_mutating_it() {
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let mut finished = empty_agent("finished");
    finished.display_name = "Finished worker".into();
    finished.lifecycle = AgentLifecycle::Completed;
    store.publish_lifecycle_coordinator_snapshot(&finished).unwrap();

    let result = cancel_agent(
        &store,
        &create_multi_agent_runtime_handles(),
        &CancelAgentParams {
            agent_id: finished.id.clone(),
            reason: None,
        },
        &"owner-session".into(),
    )
    .await
    .unwrap();

    assert_eq!(text(&result), "Finished worker already completed; nothing to cancel.");
    let details = result.details.as_ref().expect("details");
    assert!(details.get("agent").is_some());
    assert!(details.get("reason").is_none(), "{details:?}");
    assert_eq!(
        store.get_agent(&finished.id).unwrap().lifecycle,
        AgentLifecycle::Completed
    );
}

#[tokio::test]
async fn close_all_agents_event_claim_closes_idle_transcript_child() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_parked_child(&store, &test, "idle-child", "idle-child-session");
    let options = Arc::new(MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        runtime_handles: Some(create_multi_agent_runtime_handles()),
        ..Default::default()
    });
    let factory = Arc::new(move |pi: &pi_coding_agent::core::extensions::types::ExtensionApi| {
        let result = multi_agent_extension(pi, &options);
        Box::pin(async move { result })
            as BoxFuture<'static, Result<(), pi_coding_agent::core::extensions::types::HandlerError>>
    });
    let event_bus = Arc::new(EventBusController::new());
    let runtime = create_extension_runtime();
    let _extension = load_extension_from_factory(
        factory,
        &JsString::from(&test.cwd),
        event_bus.clone(),
        runtime,
        &"<agents-core-close-all>".into(),
    )
    .await
    .unwrap();

    let mut request = EventRequest::new(json!({
        "ownerSessionId": test.session_id,
        "reason": "closed by /delete",
    }));
    assert!(
        event_bus
            .emit_request(&"agents:close-all".into(), &mut request)
            .is_empty()
    );
    let response = request
        .response
        .expect("agents runtime claims close request")
        .await
        .unwrap();
    let still_running: Vec<AgentSnapshot> = pi_js_compat::js_json::from_value(&response).unwrap();

    assert!(
        still_running.is_empty(),
        "still running: {still_running:?}; stored: {:?}",
        store.get_agent(&child.id)
    );
    assert_eq!(store.get_agent(&child.id).unwrap().lifecycle, AgentLifecycle::Aborted);
}

#[tokio::test]
async fn cancel_agent_closes_parked_child_without_runtime() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_parked_child(&store, &test, "idle-child", "idle-child-session");
    let result = cancel_agent(
        &store,
        &create_multi_agent_runtime_handles(),
        &CancelAgentParams {
            agent_id: child.id.clone(),
            reason: Some("superseded".into()),
        },
        &test.session_id,
    )
    .await
    .unwrap();

    assert_eq!(text(&result), "Cancelled Idle child.");
    assert_eq!(result.is_error, None);
    assert_eq!(store.get_agent(&child.id).unwrap().lifecycle, AgentLifecycle::Aborted);
}

#[tokio::test(start_paused = true)]
async fn cancellation_uses_configured_timeout_and_propagates_dispatch_failure() {
    use futures_util::FutureExt;
    use pi_coding_agent::bundled_extensions::agents_core::control_runtime::{
        OwnedAgentRuntime, cancel_owned_agent_runtime,
    };
    use pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator;
    use pi_coding_agent::core::lifecycle_coordinator::OwnedLifecycleCommandInput;
    use pi_coding_agent::core::session_control_db::read_multi_agent_runtime_ownership;
    for failure in [None, Some(JsString::from("dispatch settlement failed"))] {
        let test = test_dir();
        let store = store_with_persistence(&test);
        let agent = seed_child(&store, &test, "owned", "owned-transcript");
        let mut handles = create_multi_agent_runtime_handles();
        handles.cancellation_settlement_timeout_ms = Some(17);
        let ownership = read_multi_agent_runtime_ownership(&test.control_db_path, &test.session_path, &agent.id)
            .unwrap()
            .unwrap();
        handles.ownerships.lock().unwrap().insert(
            agent.id.clone(),
            Arc::new(OwnedAgentRuntime {
                abort_controller: pi_js_compat::abort::AbortController::new(),
                coordinator: create_lifecycle_coordinator(&store).unwrap(),
                lifecycle: OwnedLifecycleCommandInput {
                    agent: agent.clone(),
                    ownership,
                },
            }),
        );
        let dispatch_error = failure.clone();
        handles.dispatches.lock().unwrap().insert(
            agent.id.clone(),
            async move {
                if let Some(error) = dispatch_error {
                    Err(error)
                } else {
                    std::future::pending().await
                }
            }
            .boxed()
            .shared(),
        );
        let start = tokio::time::Instant::now();
        let result = cancel_owned_agent_runtime(&store, &handles, &agent.id, &"owner-session".into(), None).await;
        if let Some(error) = failure {
            let Err(actual) = result else {
                panic!("source rejects failed dispatch");
            };
            assert_eq!(actual.message, error);
        } else {
            assert!(result.is_ok());
            assert_eq!(start.elapsed(), std::time::Duration::from_millis(17));
            assert_eq!(
                store.get_agent(&agent.id).unwrap().lifecycle,
                AgentLifecycle::Cancelling
            );
            assert!(
                handles.dispatches.lock().unwrap().contains_key(&agent.id),
                "timeout must not cancel the dispatch"
            );
        }
    }
}

#[tokio::test]
async fn recovery_resumes_explore_consultation_with_persisted_marker() {
    use pi_coding_agent::bundled_extensions::agents_core::shared::{AttachedSessionFactory, is_explore_consultation};
    use pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::{RecoverAgentsInput, recover_agents};

    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let agent = seed_consultation(&store, &test, "consultation", "saved-consultation", "main".into());
    let identity = pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity();
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &test.control_db_path,
        &pi_coding_agent::core::session_control_db::RuntimeMailboxAddress {
            session_id: ctx.session_manager().unwrap().get_session_id().clone(),
            agent_id: None,
        },
        identity.pid,
        Some(&test.session_path),
        pi_coding_agent::core::session_control_db::RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(pi_coding_agent::core::session_control_db::serialize_process_identity(
                identity,
            )),
            ..Default::default()
        },
    )
    .unwrap();
    let db = pi_coding_agent::core::sqlite::create_sqlite_database(&test.control_db_path).unwrap();
    db.execute(
        "UPDATE multi_agent_runtime_owners SET process_identity = NULL WHERE agent_id = 'consultation'",
        [],
    )
    .unwrap();
    drop(db);

    let handles = create_multi_agent_runtime_handles();
    let observed_marker = Arc::new(Mutex::new(None));
    let observed = Arc::clone(&observed_marker);
    recover_agents(&RecoverAgentsInput {
        create_attached_session: Some(AttachedSessionFactory::new(move |input| {
            *observed.lock().unwrap() = Some(is_explore_consultation(&input.agent));
            let session = FakeSession::new("recovered consultation", None);
            Box::pin(async { Ok(Arc::new(session) as Arc<dyn ChildAgentSession>) })
        })),
        ctx,
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Default::default(),
    })
    .unwrap();

    let dispatch = handles
        .dispatches
        .lock()
        .unwrap()
        .get(&agent.id)
        .cloned()
        .expect("consultation dispatch");
    assert_eq!(dispatch.await.unwrap().lifecycle, AgentLifecycle::Completed);
    assert_eq!(*observed_marker.lock().unwrap(), Some(true));
}

#[tokio::test]
async fn recovery_resumes_unjournaled_child_transcript() {
    assert_recovery_dispatch(false).await;
}

#[tokio::test]
async fn recovery_child_transcript_error_fails_before_prompting() {
    assert_recovery_dispatch(true).await;
}

async fn assert_recovery_dispatch(invalid_transcript: bool) {
    use pi_coding_agent::bundled_extensions::agents_core::shared::AttachedSessionFactory;
    use pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::{RecoverAgentsInput, recover_agents};
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let agent = seed_child(&store, &test, "unjournaled", "saved-transcript");
    let identity = pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity();
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &test.control_db_path,
        &pi_coding_agent::core::session_control_db::RuntimeMailboxAddress {
            session_id: ctx.session_manager().unwrap().get_session_id().clone(),
            agent_id: None,
        },
        identity.pid,
        Some(&test.session_path),
        pi_coding_agent::core::session_control_db::RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(pi_coding_agent::core::session_control_db::serialize_process_identity(
                identity,
            )),
            ..Default::default()
        },
    )
    .unwrap();
    let db = pi_coding_agent::core::sqlite::create_sqlite_database(&test.control_db_path).unwrap();
    db.execute(
        "UPDATE multi_agent_runtime_owners SET process_identity = NULL WHERE agent_id = 'unjournaled'",
        [],
    )
    .unwrap();
    drop(db);
    let handles = create_multi_agent_runtime_handles();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&calls);
    let prompts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed_prompts = Arc::clone(&prompts);
    recover_agents(&RecoverAgentsInput {
        create_attached_session: Some(AttachedSessionFactory::new(move |input| {
            observed.lock().unwrap().push((input.agent.id, input.prompt));
            let mut session = FakeSession::new("recovered", None);
            if invalid_transcript {
                session.transcript = Some(pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata {
                    path: Some("relative".into()),
                    session_id: "invalid".into(),
                    host: None,
                });
            }
            let prompts = Arc::clone(&observed_prompts);
            session.on_prompt = Some(Arc::new(move || {
                prompts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }));
            Box::pin(async { Ok(Arc::new(session) as Arc<dyn ChildAgentSession>) })
        })),
        ctx,
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Default::default(),
    })
    .unwrap();
    let dispatch = handles
        .dispatches
        .lock()
        .unwrap()
        .get(&agent.id)
        .cloned()
        .expect("must dispatch without journal");
    let outcome = dispatch.await.unwrap();
    if invalid_transcript {
        let mut ts = repin_oracle::TsOracle::spawn(
            "agents-core-repin-oracle.ts",
            "packages/coding-agent/extensions/agents-core/src",
        );
        let source = ts.request(&json!({"id":40,"op":"transcriptValidation","agent":agent}));
        assert_eq!(source["ok"], json!(false));
        assert_eq!(outcome.lifecycle, AgentLifecycle::Failed);
        assert_eq!(json!(outcome.error.unwrap().message), source["error"]["message"]);
        assert_eq!(prompts.load(std::sync::atomic::Ordering::SeqCst), 0);
    } else {
        assert_eq!(outcome.lifecycle, AgentLifecycle::Completed);
        assert_eq!(prompts.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    assert_eq!(
        *calls.lock().unwrap(),
        vec![(
            agent.id,
            JsString::from(
                "Continue the conversation from where it left off without asking the user any further questions. Resume directly from the saved session context."
            )
        )]
    );
}

#[tokio::test]
async fn steer_without_runtime_identity_reports_unavailable_identity() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, true).await;
    let handles = create_multi_agent_runtime_handles();
    let result = steer_agent(
        &store,
        &handles,
        &pi_coding_agent::bundled_extensions::agents_core::control_runtime::SteerAgentParams {
            agent_id: "missing".to_owned().into(),
            message: "hello".to_owned().into(),
            ..Default::default()
        },
        Some(&ctx),
    )
    .expect("steer");
    assert_eq!(
        text(&result),
        "Could not steer agent: subagent runtime identity is unavailable."
    );
    // Frozen runtime.ts:2801 uses errorResult (402-412), without an isError flag.
    assert_eq!(result.is_error, None);
}

#[tokio::test]
async fn steering_requests_reject_unknown_agents() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let result = request_agent_steering(
        &store,
        &AgentSteeringRequest {
            agent_id: "missing".to_owned().into(),
            message: "hello".to_owned().into(),
            file_refs: None,
            from_user: None,
            target_checkpoint: None,
        },
        &AgentSteeringRuntimeBinding {
            actor_agent_id: None,
            control_db_path: test.control_db_path.clone().into(),
            session_id: test.session_path.clone(),
        },
        None,
    )
    .expect("steering");
    match result {
        pi_coding_agent::bundled_extensions::agents_core::control_runtime::AgentSteeringRequestResult::Err {
            error,
            ..
        } => assert_eq!(error, "Could not steer missing: not_found"),
        other => panic!("unexpected steering result: {other:?}"),
    }
}

#[tokio::test]
async fn federation_tool_rejects_unlisted_and_malformed_addresses_without_queueing() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    for host in ["unlisted-federation-user@remote", "@remote", "user@@remote", "user@"] {
        let result = send_agent_message(
            &store,
            &SendAgentMessageParams {
                message: "private message".into(),
                to_agent_id: "main".into(),
                to_session_id: Some("remote-session".into()),
                to_host: Some(host.into()),
                ..Default::default()
            },
            Some(&ctx),
            None,
        )
        .unwrap();
        assert_eq!(result.is_error, Some(true), "{host}: {:?}", text(&result));
        assert!(store.list_mailbox_messages().unwrap().is_empty());
        assert!(list_runtime_mailbox_messages(&test.control_db_path).unwrap().is_empty());
    }
}

#[tokio::test]
async fn federation_tool_queues_allowlisted_address_and_normalizes_own_user() {
    use pi_coding_agent::core::federation::{federated_identity, local_federation_user};
    use pi_coding_agent::core::host_relay_store::{MailboxLinkKind, next_relay_mailbox_for_link};
    use pi_coding_agent::core::settings_manager::{
        InMemorySettingsStorage, SettingsManager, SettingsManagerCreateOptions, SettingsScope,
    };

    let test = test_dir();
    let store = store_with_persistence(&test);
    let user = local_federation_user();
    let peer = if user == "allison" { "osso" } else { "allison" };
    let peer = federated_identity(&peer.into(), &"remote".into());
    // A peer user's daemon on this host relays to that user's other hosts.
    let local_host = JsString::from(gethostname::gethostname().to_str().unwrap());
    let local_peer = federated_identity(&"relaying-peer".into(), &local_host);
    let settings = json!({"server":{"federation":{"allow":[peer.clone(), local_peer.clone()]}}});
    let mut settings_storage = InMemorySettingsStorage::new();
    settings_storage.set(SettingsScope::Global, Some(json::stringify_lossless(&settings)));
    settings_storage.set(
        SettingsScope::Project,
        Some(json::stringify_lossless(&json!({"server":{"federation":{"allow":[]}}}))),
    );
    let settings = SettingsManager::from_storage(Box::new(settings_storage), SettingsManagerCreateOptions::default());
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).unwrap(),
    ));
    let auth = pi_coding_agent::core::auth_storage::AuthStorage::in_memory(json::JsObject::new());
    let registry = Arc::new(pi_coding_agent::core::model_registry::ModelRegistry::in_memory(auth).unwrap());
    let mut runner = ExtensionRunner::new(
        Vec::new(),
        create_extension_runtime(),
        &test.cwd,
        session_manager,
        registry,
        Some(Arc::new(Mutex::new(settings))),
    );
    runner
        .bind_core(
            actions(),
            context_actions(test.control_db_path.clone(), None, false, None),
            None,
        )
        .unwrap();
    let ctx = runner.create_context();
    let path = JsString::from(&test.control_db_path);
    let empty = send_agent_message(
        &store,
        &SendAgentMessageParams {
            to_agent_id: "main".into(),
            to_session_id: Some("remote-session".into()),
            to_host: Some(peer.clone()),
            ..Default::default()
        },
        Some(&ctx),
        None,
    )
    .unwrap();
    assert_eq!(empty.is_error, Some(true));
    assert!(list_runtime_mailbox_messages(&path).unwrap().is_empty());
    let peer_elsewhere = federated_identity(&"relaying-peer".into(), &"elsewhere".into());
    for (target, expected, link_peer) in [
        (peer.clone(), peer.clone(), peer),
        (
            federated_identity(&user, &"own-remote".into()),
            "own-remote".into(),
            "own-remote".into(),
        ),
        (peer_elsewhere.clone(), peer_elsewhere, local_peer),
    ] {
        let result = send_agent_message(
            &store,
            &SendAgentMessageParams {
                message: "approved message".into(),
                to_agent_id: "main".into(),
                to_session_id: Some("remote-session".into()),
                to_host: Some(target),
                ..Default::default()
            },
            Some(&ctx),
            None,
        )
        .unwrap();
        assert_eq!(result.is_error, None);
        let link = if expected == "own-remote" {
            MailboxLinkKind::Host
        } else {
            MailboxLinkKind::Federation
        };
        let mailbox = next_relay_mailbox_for_link(&path, &link_peer, None, link)
            .unwrap()
            .unwrap();
        assert_eq!(mailbox.data.get("recipientHost"), Some(&Value::String(expected)));
        pi_coding_agent::core::host_relay_store::ack_relay_mailbox(&path, &mailbox).unwrap();
    }
}

#[tokio::test]
async fn mailbox_delivers_to_child_session_and_records_outbound_message() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");

    pi_coding_agent::core::session_control_db::write_session_metadata(&test.control_db_path, &pi_js_compat::js_json::from_value(&json!({"sessionPath":format!("{}/child.jsonl",test.cwd),"id":"child-session","cwd":test.cwd,"createdAt":pi_coding_agent::utils::iso_time::now_iso_string(),"modifiedAt":pi_coding_agent::utils::iso_time::now_iso_string(),"messageCount":0,"firstMessage":""})).unwrap()).unwrap();
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let result = send_agent_message(
        &store,
        &SendAgentMessageParams {
            file_refs: None,
            message: "hello".to_owned().into(),
            thread_id: None,
            to_agent_id: "child".to_owned().into(),
            to_session_id: Some("child-session".to_owned().into()),
            to_host: None,
        },
        Some(&ctx),
        None,
    )
    .expect("send");
    assert_eq!(text(&result), "Sent message to child in session child-session.");
    let details = result.details.expect("details");
    assert_eq!(details["message"]["fromAgentId"], json!("main"));
    assert_eq!(details["message"]["toAgentId"], json!("child"));

    let runtime_rows = list_runtime_mailbox_messages(&test.control_db_path).expect("runtime mailbox");
    assert_eq!(runtime_rows.len(), 1);
    assert_eq!(runtime_rows[0].recipient.session_id, "child-session");
    assert_eq!(
        runtime_rows[0].recipient.agent_id.clone(),
        Some(JsString::from("child"))
    );
    assert_eq!(runtime_rows[0].sender.agent_id, None);
}

#[tokio::test]
async fn send_agent_message_rejects_completed_direct_child_without_queueing() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut child = seed_child(&store, &test, "child", "child-session");
    child.lifecycle = AgentLifecycle::Completed;
    child.revision += 1;
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();

    let timestamp = pi_coding_agent::utils::iso_time::now_iso_string();
    let session_metadata = json!({
        "sessionPath": format!("{}/child.jsonl", test.cwd),
        "id": "child-session",
        "cwd": test.cwd,
        "createdAt": timestamp,
        "modifiedAt": pi_coding_agent::utils::iso_time::now_iso_string(),
        "messageCount": 0,
        "firstMessage": "",
    });
    let session_metadata = pi_js_compat::js_json::from_value(&session_metadata).unwrap();
    write_session_metadata(&test.control_db_path, &session_metadata).unwrap();

    let (_runner, ctx) = test_context(&test, None, None, false).await;
    for (to_session_id, target) in [
        (None, "child"),
        (Some(JsString::from("child-session")), "child in session child-session"),
    ] {
        let result = send_agent_message(
            &store,
            &SendAgentMessageParams {
                file_refs: None,
                message: "do not queue".into(),
                thread_id: None,
                to_agent_id: "child".into(),
                to_session_id,
                to_host: None,
            },
            Some(&ctx),
            None,
        )
        .expect("send result");

        assert_eq!(
            text(&result),
            format!("Could not send agent message to {target}: agent is closed; use attach_session_agent.")
        );
        assert_eq!(result.is_error, Some(true));
        let details = result.details.expect("result details");
        assert_eq!(details["message"]["status"], json!("failed"));
        assert_eq!(details["message"]["body"], json!("do not queue"));
        assert!(store.list_mailbox_messages().unwrap().is_empty());
        assert!(list_runtime_mailbox_messages(&test.control_db_path).unwrap().is_empty());
    }
}

#[tokio::test]
async fn main_route_rejects_attached_child_session_and_keeps_direct_child_delivery() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_child(&store, &test, "child", "saved-session");
    let session_path = JsString::from("/tmp/saved-session.jsonl");
    let created_at = pi_coding_agent::utils::iso_time::now_iso_string();
    let session_metadata = json!({
        "sessionPath": session_path,
        "id": "saved-session",
        "cwd": test.cwd,
        "createdAt": created_at,
        "modifiedAt": pi_coding_agent::utils::iso_time::now_iso_string(),
        "messageCount": 0,
        "firstMessage": "",
    });
    let session_metadata = pi_js_compat::js_json::from_value(&session_metadata).unwrap();
    write_session_metadata(&test.control_db_path, &session_metadata).unwrap();

    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let offline_body = JsString::from("Queue for offline main thread");
    let offline_result = send_agent_message(
        &store,
        &SendAgentMessageParams {
            file_refs: None,
            message: offline_body.clone(),
            thread_id: None,
            to_agent_id: "main".into(),
            to_session_id: Some("saved-session".into()),
            to_host: None,
        },
        Some(&ctx),
        None,
    )
    .expect("offline main message");
    assert_eq!(text(&offline_result), "Sent message to session saved-session.");
    assert_eq!(offline_result.is_error, None);

    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &test.control_db_path,
        &pi_coding_agent::core::session_control_db::RuntimeMailboxAddress {
            session_id: "saved-session".into(),
            agent_id: Some(child.id.clone()),
        },
        identity.pid,
        Some(&session_path),
        pi_coding_agent::core::session_control_db::RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(pi_coding_agent::core::session_control_db::serialize_process_identity(
                &identity,
            )),
            ..Default::default()
        },
    )
    .unwrap();

    assert_attached_child_rejects_main_routes(&store, &test, &ctx);

    let child_body = JsString::from("Approval delivered through child ID");
    let child_result = send_agent_message(
        &store,
        &SendAgentMessageParams {
            file_refs: None,
            message: child_body.clone(),
            thread_id: None,
            to_agent_id: child.id.clone(),
            to_session_id: None,
            to_host: None,
        },
        Some(&ctx),
        None,
    )
    .expect("child-addressed message");
    assert_eq!(text(&child_result), "Sent message to child.");
    assert_eq!(child_result.is_error, None);

    let messages = store.list_mailbox_messages().unwrap();
    assert_eq!(messages.len(), 2);
    assert!(
        messages
            .iter()
            .any(|message| message.body.as_ref() == Some(&offline_body))
    );
    assert!(
        messages
            .iter()
            .any(|message| message.body.as_ref() == Some(&child_body))
    );
    let runtime_rows = list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    assert_eq!(runtime_rows.len(), 2);
    let offline_route = runtime_rows
        .iter()
        .find(|row| row.recipient.agent_id.is_none())
        .expect("offline main-session route remains queued");
    assert_eq!(offline_route.recipient.session_id, "saved-session");
    let child_route = runtime_rows
        .iter()
        .find(|row| row.recipient.agent_id.as_ref() == Some(&child.id))
        .expect("correct child-ID route");
    assert_eq!(child_route.recipient.session_id, "saved-session");
}

fn assert_attached_child_rejects_main_routes(store: &Arc<MultiAgentStore>, test: &TestDir, ctx: &ExtensionContext) {
    for target in ["main", "supervisor"] {
        let result = send_agent_message(
            store,
            &SendAgentMessageParams {
                file_refs: None,
                message: "wrong main address".into(),
                thread_id: None,
                to_agent_id: target.into(),
                to_session_id: Some("saved-session".into()),
                to_host: None,
            },
            Some(ctx),
            None,
        )
        .expect("route error");
        assert_eq!(
            text(&result),
            format!(
                "Could not send agent message to {target} in session saved-session: Session saved-session has child-agent listeners (child) but no main-thread listener. Set toAgentId to the intended child agent ID; \"main\" and \"supervisor\" address only a main thread."
            )
        );
        assert_eq!(result.is_error, Some(true));
        assert_eq!(store.list_mailbox_messages().unwrap().len(), 1);
        assert_eq!(list_runtime_mailbox_messages(&test.control_db_path).unwrap().len(), 1);
    }
}

#[tokio::test]
async fn mailbox_error_output_matches_frozen_target_and_identity_text() {
    let mut ts = repin_oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    let mut mismatches = Vec::new();
    for (missing_identity, params) in [
        (true, json!({"toAgentId":"child","message":"payload"})),
        (
            true,
            json!({"toAgentId":"main","toSessionId":"target","message":"payload"}),
        ),
        (
            true,
            json!({"toAgentId":"main","toHost":"elsewhere","message":"payload"}),
        ),
        (false, json!({"toAgentId":"child","message":"payload"})),
        (false, json!({"toAgentId":"main","toSessionId":"","message":"payload"})),
        (
            false,
            json!({"toAgentId":"main","toSessionId":"target","message":"payload"}),
        ),
    ] {
        let source =
            ts.request(&json!({"id":42,"op":"mailboxToolOutput","params":params,"missingIdentity":missing_identity}));
        assert_eq!(source["ok"], json!(true), "{source:?}");
        let test = test_dir();
        let store = Arc::new(MultiAgentStore::new(Default::default()));
        let (_runner, ctx) = test_context(&test, None, None, missing_identity).await;
        // No DB is supplied at the frozen/native transport boundary in this vector.
        let result = send_agent_message(
            &store,
            &pi_js_compat::js_json::from_value(&params).unwrap(),
            if missing_identity { Some(&ctx) } else { None },
            None,
        )
        .unwrap();
        let actual = json!({"text":text(&result),"isError":result.is_error});
        if actual != source["output"] {
            mismatches.push((params, actual, source["output"].clone()));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:?}");
}

#[tokio::test]
async fn detached_terminal_lifecycle_mirror_does_not_create_redundant_transport() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let mut agent = seed_child(&store, &test, "detached", "detached-transcript");
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    });
    handler
        .handle(&json!({"method":"agents.list"}), &ctx, None, None)
        .await
        .unwrap();
    agent.detached = Some(true);
    agent.lifecycle = AgentLifecycle::Completed;
    agent.revision += 1;
    store.publish_terminal_outbox_snapshot(&agent).unwrap();
    assert!(
        list_runtime_mailbox_messages(&test.control_db_path).unwrap().is_empty(),
        "detached terminal delivery has its own transport authority"
    );
}

#[tokio::test]
async fn attached_parent_contact_uses_runtime_parent_identity_not_legacy_header() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut agent = seed_child(&store, &test, "child", "child-transcript");
    agent.parent_id = None;
    agent.origin = Some(pi_coding_agent::core::multi_agent_store::AgentOrigin::Attached);
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    let manager = SessionManager::create(
        &test.cwd.clone().into(),
        None,
        Some(pi_coding_agent::core::session_manager::NewSessionOptions {
            parent_session: Some("/tmp/legacy-parent.jsonl".into()),
            is_subagent: true,
            ..Default::default()
        }),
    )
    .unwrap();
    let expected = manager.get_session_id().clone();
    let (_runner, ctx) = test_context_with(
        &test,
        Arc::new(Mutex::new(manager)),
        None,
        Some(agent.id.to_utf8().unwrap()),
        true,
    )
    .await;
    let result = contact_parent(
        &store,
        &ContactParentParams {
            message: "request".into(),
            file_refs: None,
            thread_id: None,
        },
        Some(&ctx),
    )
    .unwrap();
    assert!(text(&result).starts_with("Contacted parent"));
    let rows = list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].recipient.session_id, expected);
    assert_eq!(store.list_mailbox_messages().unwrap()[0].to_agent_id, "main");
}

#[tokio::test]
async fn contact_parent_delivers_to_parent_session() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");

    let (_runner, ctx) = test_context(&test, None, Some("child".to_owned()), false).await;
    let result = contact_parent(
        &store,
        &ContactParentParams {
            file_refs: None,
            message: "need input".to_owned().into(),
            thread_id: None,
        },
        Some(&ctx),
    )
    .expect("contact");
    assert_eq!(text(&result), "Contacted parent for Child.");
    let runtime_rows = list_runtime_mailbox_messages(&test.control_db_path).expect("runtime mailbox");
    assert_eq!(runtime_rows.len(), 1);
    assert_eq!(runtime_rows[0].recipient.agent_id, None);
    assert_eq!(
        runtime_rows[0].recipient.session_id,
        ctx.session_manager().expect("session").get_session_id()
    );
    assert_eq!(runtime_rows[0].sender.agent_id.clone(), Some(JsString::from("child")));
}

#[tokio::test]
async fn wait_coordination_wake_returns_the_supplied_prompt() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "active", "active-transcript");
    let handles = create_multi_agent_runtime_handles();
    let waiting_store = Arc::clone(&store);
    let waiting_handles = handles.clone();
    let waiting = tokio::spawn(async move { wait_agents(&waiting_store, &waiting_handles, None, None).await });
    tokio::task::yield_now().await;
    pi_coding_agent::bundled_extensions::agents_core::runtime::wake_wait_agents_after_coordination(
        &handles,
        &"Coordination marker 🦀".into(),
    );
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(text(&result), "Coordination marker 🦀");
    assert_eq!(result.details, Some(json!({})));
}

#[tokio::test]
async fn wait_tool_claims_coordination_but_bridge_wait_leaves_mail_for_session_delivery() {
    use pi_coding_agent::core::session_control_db::{
        EnqueueRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
        RuntimeMailboxMessageStatus, RuntimeMailboxStoreRef, enqueue_runtime_mailbox_message,
        read_runtime_mailbox_message, register_runtime_mailbox_listener, release_runtime_mailbox_message_claim,
    };
    for bridge in [false, true] {
        let test = test_dir();
        let store = store_with_persistence(&test);
        let (_runner, ctx) = test_context(&test, None, None, false).await;
        let recipient = RuntimeMailboxAddress {
            session_id: ctx.session_manager().unwrap().get_session_id().clone(),
            agent_id: None,
        };
        register_runtime_mailbox_listener(
            &test.control_db_path,
            &recipient,
            std::process::id(),
            Some(&test.session_path),
            Default::default(),
        )
        .unwrap();
        let message = store
            .record_outbound_session_message(
                &pi_coding_agent::core::multi_agent_store::RecordOutboundSessionMessageInput {
                    from_agent_id: "sender".into(),
                    to_agent_id: "main".into(),
                    body: "Receive this once persisted".into(),
                    thread_id: None,
                    file_refs: None,
                },
            )
            .unwrap();
        let id = enqueue_runtime_mailbox_message(
            &test.control_db_path,
            &EnqueueRuntimeMailboxMessageInput {
                recipient_host: None,
                recipient: recipient.clone(),
                sender: RuntimeMailboxAddress {
                    session_id: "sender-session".into(),
                    agent_id: None,
                },
                kind: RuntimeMailboxMessageKind::Message,
                store_ref: RuntimeMailboxStoreRef {
                    session_path: test.session_path.clone(),
                    message_id: message.id.clone(),
                },
            },
        )
        .unwrap();
        let handles = create_multi_agent_runtime_handles();
        if bridge {
            let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
                store: Some(Arc::clone(&store)),
                runtime_handles: Some(handles),
                ..Default::default()
            });
            assert_eq!(
                handler
                    .handle(&json!({"method":"agents.wait"}), &ctx, None, None)
                    .await
                    .unwrap(),
                Value::Null
            );
            assert_eq!(
                read_runtime_mailbox_message(&test.control_db_path, id)
                    .unwrap()
                    .unwrap()
                    .status,
                RuntimeMailboxMessageStatus::Pending
            );
        } else {
            let result = wait_agents(&store, &handles, None, Some(&ctx)).await.unwrap();
            assert!(text(&result).contains("Receive this once persisted"));
            assert_eq!(
                result.details.unwrap()["runtimeMailboxDelivery"],
                json!({"controlDbPath":test.control_db_path,"messages":[{"id":id,"storeRef":{"sessionPath":test.session_path,"messageId":message.id}}]})
            );
            assert_eq!(
                read_runtime_mailbox_message(&test.control_db_path, id)
                    .unwrap()
                    .unwrap()
                    .status,
                RuntimeMailboxMessageStatus::Claimed
            );
            release_runtime_mailbox_message_claim(&test.control_db_path, id).unwrap();
        }
        assert_eq!(
            store
                .list_mailbox_messages()
                .unwrap()
                .into_iter()
                .find(|row| row.id == message.id)
                .unwrap()
                .status,
            pi_coding_agent::core::multi_agent_store::MailboxMessageStatus::Pending
        );
    }
}

#[tokio::test]
async fn bridge_wait_leaves_shared_channel_post_for_session_delivery() {
    use pi_coding_agent::core::session_control_db::{
        PostSharedChannelMessageInput, RuntimeMailboxAddress, initialize_shared_channel_cursor_at_tail,
        post_shared_channel_message, read_shared_channel_cursor, register_runtime_mailbox_listener,
    };

    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let recipient = RuntimeMailboxAddress {
        session_id: ctx.session_manager().expect("session").get_session_id().clone(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(
        &test.control_db_path,
        &recipient,
        std::process::id(),
        Some(&test.session_path),
        Default::default(),
    )
    .expect("register main listener");
    initialize_shared_channel_cursor_at_tail(&test.control_db_path, &recipient).expect("initialize cursor");
    let initial_cursor = read_shared_channel_cursor(&test.control_db_path, &recipient).expect("read initial cursor");
    post_shared_channel_message(
        &test.control_db_path,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                session_id: "other-session".into(),
                agent_id: None,
            },
            body: "Restart /tmp/shared after the bridge wait".into(),
        },
    )
    .expect("post shared channel message");
    let handles = create_multi_agent_runtime_handles();
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        runtime_handles: Some(handles.clone()),
        ..Default::default()
    });

    assert_eq!(
        handler
            .handle(&json!({"method":"agents.wait"}), &ctx, None, None)
            .await
            .expect("bridge wait"),
        Value::Null
    );
    assert_eq!(
        read_shared_channel_cursor(&test.control_db_path, &recipient).expect("cursor after bridge wait"),
        initial_cursor
    );

    let delivered = wait_agents(&store, &handles, None, Some(&ctx))
        .await
        .expect("session wait");
    assert!(text(&delivered).contains("Restart /tmp/shared after the bridge wait"));
    assert_ne!(
        read_shared_channel_cursor(&test.control_db_path, &recipient).expect("cursor after session delivery"),
        initial_cursor
    );
}

#[tokio::test]
async fn wait_agent_returns_empty_when_no_agents_are_active() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let result = wait_agents(&store, &handles, None, Some(&ctx)).await.expect("wait");
    assert!(result.content.is_empty());
    assert_eq!(result.details, Some(json!({})));
}

#[tokio::test]
async fn request_handler_validates_wait_params_and_selects_main_thread() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    };
    options.runtime_handles = Some(create_multi_agent_runtime_handles());
    let handler = create_multi_agent_pi_request_handler(&options);
    let (_runner, ctx) = test_context(&test, None, None, false).await;

    let error = handler
        .handle(
            &json!({"method": "agents.wait", "params": {"parentId": "main"}}),
            &ctx,
            None,
            None,
        )
        .await
        .expect_err("wait params");
    assert_eq!(error.message, "pi.agents.wait does not accept parameters");

    let selected = handler
        .handle(&json!({"method": "agents.current"}), &ctx, None, None)
        .await
        .expect("current");
    assert_eq!(selected["agent"]["id"], json!("main"));
    assert_eq!(selected["agent"]["displayName"], json!("Main thread"));
    assert_eq!(selected["agent"]["lifecycle"], json!("current"));
    assert_eq!(selected["agent"]["selected"], json!(true));

    let unknown = handler
        .handle(
            &json!({"method": "agents.select", "params": "missing"}),
            &ctx,
            None,
            None,
        )
        .await
        .expect_err("select");
    assert_eq!(unknown.message, "Agent not found: missing");
    handler.dispose();
}

#[tokio::test]
async fn request_handler_send_does_not_invoke_tool_only_session_callback() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &test.control_db_path,
        &pi_coding_agent::core::session_control_db::RuntimeMailboxAddress {
            session_id: "target".into(),
            agent_id: None,
        },
        std::process::id(),
        Some(&test.session_path),
        Default::default(),
    )
    .unwrap();
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let message = store
        .record_outbound_session_message(
            &pi_coding_agent::core::multi_agent_store::RecordOutboundSessionMessageInput {
                from_agent_id: "main".into(),
                to_agent_id: "main".into(),
                body: "payload".into(),
                thread_id: None,
                file_refs: None,
            },
        )
        .unwrap();
    let mut ts = repin_oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    let source = ts.request(&json!({"id":41,"op":"handlerSendCallback","db":test.control_db_path,"sessionPath":test.session_path,"message":message}));
    assert_eq!(source["ok"], json!(true), "{source:?}");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = Arc::clone(&calls);
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(store),
        on_session_message_sent: Some(Arc::new(move |_, _| {
            observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })),
        ..Default::default()
    });
    handler
        .handle(
            &json!({"method":"messages.send","params":{"toAgentId":"main","toSessionId":"target","message":"payload"}}),
            &ctx,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        json!({"calls":calls.load(std::sync::atomic::Ordering::SeqCst)}),
        source["output"]
    );
}

#[tokio::test]
async fn request_handler_returns_last_session_message_summary() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    };
    options.runtime_handles = Some(create_multi_agent_runtime_handles());
    let handler = create_multi_agent_pi_request_handler(&options);
    let mut session_manager = SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session");
    let mut assistant = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux", 2.0);
    assistant
        .content
        .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
            "x".repeat(2500),
        )));
    session_manager
        .append_message(AgentMessage::Assistant(Box::new(assistant)))
        .expect("append message");
    let (_runner, ctx) = test_context_with(&test, Arc::new(Mutex::new(session_manager)), None, None, false).await;
    let details = handler
        .handle(&json!({"method": "messages.last"}), &ctx, None, None)
        .await
        .expect("last");
    assert_eq!(details["role"], json!("assistant"));
    assert_eq!(details["truncated"], json!(true));
    assert_eq!(details["text"].as_string().expect("text").len(), 2000);
    assert_eq!(details["content"], details["text"]);
}

#[tokio::test]
async fn repin5_messages_last_includes_signed_narration_not_private_thinking() {
    let test = test_dir();
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(store_with_persistence(&test)),
        ..Default::default()
    });
    let mut manager = SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).unwrap();
    let mut assistant = pi_ai::types::AssistantMessage::empty("anthropic-messages", "anthropic", "opus", 2.0);
    let public = "Public narration. ".repeat(150);
    let blocks = json!([
        {"type":"thinking","thinking":"private analysis","thinkingSignature":"cHJpdmF0ZQ=="},
        {"type":"thinking","thinking":public,"thinkingSignature":"Eg0KC0IJbmFycmF0aW9u"}
    ]);
    assistant.content = pi_js_compat::js_json::from_value(&blocks).unwrap();
    let message = AgentMessage::Assistant(Box::new(assistant));
    let id = manager.append_message(message.clone()).unwrap();
    let (_runner, ctx) = test_context_with(&test, Arc::new(Mutex::new(manager)), None, None, false).await;
    let actual = handler
        .handle(&json!({"method":"messages.last"}), &ctx, None, None)
        .await
        .unwrap();
    let mut ts = repin_oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    let frozen = ts.request(&json!({"id":516,"op":"lastMessage","entry":{"type":"message","id":id,"message":message}}));
    assert_eq!(frozen["ok"], json!(true));
    assert_eq!(actual, frozen["output"]);
    assert_eq!(actual["text"], json!(JsString::from(public).slice(0, 2000)));
    assert_eq!(actual["truncated"], json!(true));
}

#[tokio::test]
async fn mailbox_registration_includes_question_relay_tools() {
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result = pi_coding_agent::bundled_extensions::agents_core::runtime::register_agents_mailbox_tools(
                pi,
                &MultiAgentExtensionOptions::default(),
            );
            Box::pin(async move { result })
        }),
        &JsString::from("/repo"),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        create_extension_runtime(),
        &JsString::from("<mailbox-registration>"),
    )
    .await
    .unwrap();
    let names = extension.read().tools.keys().cloned().collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "send_agent_message",
            "contact_parent",
            "ask_questions",
            "answer_question"
        ]
    );
}

#[tokio::test]
async fn registration_exposes_the_source_tools_and_commands() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    };
    options.runtime_handles = Some(create_multi_agent_runtime_handles());
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let options = options.clone();
            let result = multi_agent_extension(pi, &options);
            Box::pin(async move { result })
        }),
        &JsString::from(&(test.cwd)),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        create_extension_runtime(),
        &JsString::from("<first-party:agents-core>"),
    )
    .await
    .expect("extension");

    let registration_order: Vec<String> = extension.read().tools.keys().cloned().collect();
    assert_eq!(
        registration_order,
        [
            "spawn_agent",
            "set_agent_model",
            "list_agents",
            "attach_session_agent",
            "wait_agent",
            "close_agent",
            "steer_agent",
            "rename_agent",
            "agent_viewer",
            "send_agent_message",
            "contact_parent",
            "ask_questions",
            "answer_question",
        ]
    );
    let spawn = extension
        .read()
        .tools
        .get("spawn_agent")
        .expect("spawn tool")
        .definition
        .clone();
    assert_eq!(spawn.label, "Spawn Agent");
    assert_eq!(
        spawn.description,
        "Create a child agent record and optionally dispatch it through the multi-agent runtime on a pi server host."
    );
    assert!(
        spawn
            .prompt_guidelines
            .as_ref()
            .unwrap()
            .iter()
            .any(|line| line.ends_with("Set host to run the child on another pi server machine."))
    );
    assert_eq!(
        Value::from(spawn.parameters.clone()),
        json!({
            "type": "object",
            "required": ["prompt"],
            "properties": {
                "agentType": {"type": "string"},
                "context": {
                    "anyOf": [
                        {"type": "string", "const": "fresh"},
                        {"type": "string", "const": "inherit"}
                    ]
                },
                "displayName": {"type": "string", "description": "Short task slug shown in the agent status list, e.g. fix-footer-count (max ~24 chars)."},
                "parentId": {"type": "string"},
                "prompt": {"type": "string"},
                "host": {"type":"string","description":"pi server host ID of another machine (e.g. aso); the child runs there as a fresh session, started through the server.hub. This machine's host ID runs the child locally."},
                "cwd": {"type":"string","description":"Working directory on host; requires host. Defaults to the current cwd."},
                "grantHostAccess": {"type":"boolean","description":"Requires host. Lets the child run tools and sub-agents on this machine even when this machine refuses remote execution; revoked when the child finishes."}
            }
        })
    );
    assert_wait_and_background_command_registration(&extension);
}

fn assert_wait_and_background_command_registration(extension: &pi_coding_agent::core::extensions::Extension) {
    let wait = extension
        .read()
        .tools
        .get("wait_agent")
        .expect("wait tool")
        .definition
        .clone();
    assert_eq!(
        Value::from(wait.parameters.clone()),
        json!({"type": "object", "properties": {}, "additionalProperties": false})
    );
    assert_eq!(
        extension
            .read()
            .commands
            .get(&pi_js_compat::js_json::JsString::from("bg"))
            .expect("bg")
            .description
            .clone(),
        Some(JsString::from("Run a prompt as a background agent job."))
    );
    assert_eq!(
        extension
            .read()
            .commands
            .get(&pi_js_compat::js_json::JsString::from("jobs"))
            .expect("jobs")
            .description
            .clone(),
        Some(JsString::from("List background agent jobs."))
    );
}

#[tokio::test]
async fn rejected_child_spawn_tool_call_does_not_mirror_lifecycle_notifications_into_the_child_mailbox() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child_session_dir = test._dir.path().join("child-sessions").display().to_string();
    let mut child_session = SessionManager::create(
        &JsString::from(&test.cwd),
        Some(&JsString::from(&child_session_dir)),
        None,
    )
    .expect("child session");
    let control_db_path = JsString::from(&test.control_db_path);
    child_session
        .set_metadata_control_db_path(Some(&control_db_path), Default::default())
        .expect("child control database");
    child_session.persist_for_recovery().expect("persist child session");
    let child_session_id = child_session.get_session_id().to_owned();
    let requester = seed_child_named_under_parent(
        &store,
        &test,
        "requester",
        &child_session_id.to_utf8().expect("scalar session ID"),
        "Requester",
        "main".into(),
        false,
    );
    let (_runner, ctx) = test_context_with_extensions(
        &test,
        Arc::new(Mutex::new(child_session)),
        None,
        Some(requester.id.to_utf8().expect("scalar requester ID")),
        true,
        Vec::new(),
        Some(Arc::clone(&store)),
    )
    .await;
    let options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        runtime_handles: Some(create_multi_agent_runtime_handles()),
        ..Default::default()
    };
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result = multi_agent_extension(pi, &options);
            Box::pin(async move { result })
        }),
        &JsString::from(&test.cwd),
        Arc::new(EventBusController::new()),
        create_extension_runtime(),
        &JsString::from("<first-party:agents-core>"),
    )
    .await
    .expect("child agents-core extension");
    let execute = extension
        .read()
        .tools
        .get("spawn_agent")
        .expect("spawn tool")
        .definition
        .execute
        .clone();
    assert!(
        execute(
            "invalid-consultation".to_owned(),
            json!({"prompt": "work"}),
            None,
            None,
            Some(ctx)
        )
        .await
        .is_err(),
        "child calls without explore type must fail"
    );

    let mut terminal_notice = seed_explore_consultation_under_parent(
        &store,
        &requester.id,
        "consultation-notice",
        &child_session_id,
        &test.cwd,
    );
    terminal_notice.lifecycle = AgentLifecycle::Completed;
    terminal_notice.revision += 1;
    store
        .publish_terminal_outbox_snapshot(&terminal_notice)
        .expect("publish terminal notice");

    let runtime_messages = list_runtime_mailbox_messages(&test.control_db_path).expect("runtime messages");
    assert!(!runtime_messages.iter().any(|message| {
        message.recipient.session_id == child_session_id && message.recipient.agent_id.as_ref() == Some(&requester.id)
    }));
}

#[test]
fn rename_agent_store_validates_before_lookup_and_requires_persistence() {
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let missing_id = JsString::from("missing");
    let validation_error = "Agent display name must be non-blank and contain no control or line separator characters";
    for invalid_name in [
        "",
        " \u{00a0}\u{feff}",
        "a\u{0000}b",
        "a\u{0085}b",
        "a\u{2028}b",
        "a\u{2029}b",
    ] {
        let error = store
            .rename_agent(&missing_id, &JsString::from(invalid_name))
            .unwrap_err();
        assert_eq!(error.message(), validation_error);
    }

    assert_eq!(
        store.rename_agent(&missing_id, &JsString::from("New name")).unwrap(),
        AgentTranscriptCommandResult::NotFound {
            agent_id: missing_id.clone()
        }
    );

    let in_memory_store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let agent = empty_agent("agent_in_memory");
    in_memory_store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    let error = in_memory_store
        .rename_agent(&agent.id, &JsString::from("New name"))
        .unwrap_err();
    assert_eq!(error.message(), "Renaming an agent requires a persisted store");
}

#[test]
fn rename_agent_rejects_a_missing_persisted_row() {
    let test = test_dir();
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let persistence = TestPersistence {
        control_db_path: test.control_db_path.clone(),
        session_path: test.session_path.clone(),
    };
    store.set_persistence_session_manager(Some(&persistence));
    let agent = empty_agent("agent_missing_persisted_row");
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();

    let error = store.rename_agent(&agent.id, &JsString::from("New name")).unwrap_err();
    assert_eq!(
        error.message(),
        "Persisted agent agent_missing_persisted_row metadata update was rejected"
    );
    assert_eq!(store.get_agent(&agent.id).unwrap().display_name, agent.display_name);
}

#[test]
fn rename_agent_propagates_clock_failure_before_persistence() {
    let test = test_dir();
    let store = MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Err(CallbackError::new("clock failure")))),
    });
    let persistence = TestPersistence {
        control_db_path: test.control_db_path.clone(),
        session_path: test.session_path.clone(),
    };
    store.set_persistence_session_manager(Some(&persistence));
    let agent = empty_agent("agent_clock_failure");
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();

    let error = store.rename_agent(&agent.id, &JsString::from("New name")).unwrap_err();
    assert_eq!(error.message(), "clock failure");
    assert_eq!(store.get_agent(&agent.id).unwrap().display_name, agent.display_name);
    assert!(
        read_multi_agent_agent(&test.control_db_path, &test.session_path, &agent.id)
            .expect("read persisted agent")
            .is_none()
    );
}

#[tokio::test]
async fn rename_agent_tool_guards_child_context_and_store_presence() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_child_named(
        &store,
        &test,
        "agent_rename_guard",
        "rename-guard-session",
        "Original task",
    );
    let params = |agent_id: &str, display_name: &str| RenameAgentParams {
        agent_id: agent_id.into(),
        display_name: display_name.into(),
    };

    let (_runner, child_context) = test_context_with_store(
        &test,
        Some(Arc::clone(&store)),
        Some(child.id.to_utf8().expect("agent id is scalar")),
        false,
    )
    .await;
    let error = rename_agent(&child_context, params("agent_rename_guard", "Changed")).unwrap_err();
    assert_eq!(error.to_string(), "rename_agent is controlled by the main thread");

    let (_runner, required_context) = test_context_with_store(&test, None, None, true).await;
    let error = rename_agent(&required_context, params("agent_rename_guard", "Changed")).unwrap_err();
    assert_eq!(error.to_string(), "rename_agent is controlled by the main thread");

    let (_runner, missing_store_context) = test_context_with_store(&test, None, None, false).await;
    let error = rename_agent(&missing_store_context, params("agent_rename_guard", "Changed")).unwrap_err();
    assert_eq!(error.to_string(), "rename_agent requires a multi-agent store");

    let (_runner, main_context) = test_context_with_store(&test, Some(Arc::clone(&store)), None, false).await;
    let error = rename_agent(&main_context, params("missing", "Changed")).unwrap_err();
    assert_eq!(error.to_string(), "Agent not found: missing");
    assert_eq!(store.get_agent(&child.id).unwrap().display_name, "Original task");
}

#[tokio::test]
async fn rename_agent_tool_trims_name_and_preserves_child_identity() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_child_named(
        &store,
        &test,
        "agent_rename_success",
        "rename-success-session",
        "Original task",
    );
    let updates = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&updates);
    let _subscription = store.subscribe_agent_updates(move |previous, current| {
        observed.lock().expect("update observations").push((
            previous.expect("rename updates an existing agent").display_name.clone(),
            current.display_name.clone(),
        ));
        Ok(())
    });
    let (_runner, context) = test_context_with_store(&test, Some(Arc::clone(&store)), None, false).await;
    let result = rename_agent(
        &context,
        RenameAgentParams {
            agent_id: child.id.clone(),
            display_name: "  Renamed task  ".into(),
        },
    )
    .expect("rename tool");

    let agent_id = child.id.to_utf8().expect("agent id is scalar");
    assert_eq!(
        text(&result).to_utf8().expect("result text is scalar"),
        format!("Renamed {agent_id} to \"Renamed task\".")
    );
    let details = result.details.as_ref().expect("tool details");
    let expected_name = JsString::from("Renamed task");
    assert_eq!(details["agentId"].as_string(), Some(&child.id));
    assert_eq!(details["displayName"].as_string(), Some(&expected_name));

    let updated = store.get_agent(&child.id).expect("renamed child");
    assert_eq!(updated.id, child.id);
    assert_eq!(updated.display_name, expected_name);
    assert_eq!(updated.lifecycle, child.lifecycle);
    assert_eq!(updated.transcript, child.transcript);
    assert_eq!(updated.model, child.model);
    assert_eq!(updated.updated_at, child.updated_at);
    assert_eq!(
        updates.lock().expect("update observations").as_slice(),
        &[(child.display_name.clone(), expected_name.clone())]
    );
    let persisted = read_multi_agent_agent(&test.control_db_path, &test.session_path, &child.id)
        .expect("read persisted agent")
        .expect("persisted child");
    assert_eq!(persisted.display_name, expected_name);
    assert_eq!(persisted.transcript, child.transcript);
    let listing = list_agents(&store, &ListAgentsParams::default()).expect("list renamed agent");
    let listing_text = text(&listing).to_utf8().expect("agent list text is scalar");
    assert!(listing_text.contains(&format!("id={agent_id}")));
    assert!(listing_text.contains("Renamed task"));
    assert_eq!(
        store.list_agents().iter().filter(|agent| agent.id == child.id).count(),
        1
    );

    let mut completed = updated;
    completed.lifecycle = AgentLifecycle::Completed;
    completed.result = Some(AgentResult {
        duration_ms: None,
        file_refs: None,
        summary: Some("Finished".into()),
        tool_call_id: None,
    });
    store
        .publish_terminal_outbox_snapshot(&completed)
        .expect("publish renamed child completion");
    let notifications = store
        .list_pending_lifecycle_notifications_for_agent(&child.id, LifecycleNotificationLifecycle::Completed)
        .expect("list completion notifications");
    assert_eq!(notifications.len(), 1);
    assert_eq!(
        notifications[0].body.as_ref(),
        Some(&JsString::from("Renamed task completed: Finished"))
    );
}

#[test]
fn renaming_terminal_agent_preserves_completion_age_and_restores_name() {
    let test = test_dir();
    let persistence = TestPersistence {
        control_db_path: test.control_db_path.clone(),
        session_path: test.session_path.clone(),
    };
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let agent_id = JsString::from("agent_terminal_rename");
    let terminal_agent = json!({
        "id": agent_id,
        "parentId": "main",
        "displayName": "Completed task",
        "agentType": "implement",
        "lifecycle": "completed",
        "revision": 2,
        "createdAt": now,
        "updatedAt": now,
        "cwd": test.cwd,
        "permission": {"policy": "on-request", "narrowed": true},
        "result": {"summary": "done"}
    });
    bootstrap_multi_agent_agent(&test.control_db_path, &test.session_path, &agent_id, &terminal_agent)
        .expect("persist terminal agent");
    let store = MultiAgentStore::from_session_manager(&persistence, MultiAgentStoreOptions::default())
        .expect("restore terminal agent");
    let before = store.get_agent(&agent_id).expect("terminal agent");

    let result = store.rename_agent(&agent_id, &JsString::from("  Renamed task  "));
    let AgentTranscriptCommandResult::Ok(renamed) = result.expect("rename terminal agent") else {
        panic!("terminal agent was not renamed");
    };
    assert_eq!(renamed.display_name, "Renamed task");
    assert_eq!(renamed.lifecycle, before.lifecycle);
    assert_eq!(renamed.created_at, before.created_at);
    assert_eq!(renamed.updated_at, before.updated_at);
    assert_eq!(renamed.result, before.result);

    let persisted = read_multi_agent_agent(&test.control_db_path, &test.session_path, &agent_id)
        .expect("read persisted terminal agent")
        .expect("persisted terminal agent");
    assert_eq!(persisted.display_name, renamed.display_name);
    assert_eq!(persisted.updated_at, before.updated_at);
    let restored = MultiAgentStore::from_session_manager(&persistence, MultiAgentStoreOptions::default())
        .expect("restore renamed terminal agent");
    assert_eq!(restored.get_agent(&agent_id).expect("restored agent"), *renamed);
}

#[test]
fn rename_agent_persistence_roundtrips_bidirectionally_with_frozen_typescript() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_child_named(
        &store,
        &test,
        "agent_rename_wire",
        "rename-wire-session",
        "Original task",
    );
    let session_path = test.session_path.to_utf8().expect("session path is scalar");
    let mut ts = oracle::TsOracle::spawn(
        "multi-agent-store-oracle.ts",
        "packages/coding-agent/src/core/multi-agent-store.ts",
    );

    let ts_write = ts.request(&serde_json::json!({
        "id": 1,
        "steps": [{
            "op": "renamePersistedAgent",
            "args": [test.control_db_path, session_path, child.id.to_utf8().unwrap(), "  Source name  "]
        }]
    }));
    assert_eq!(ts_write["ok"], true, "TypeScript write failed: {ts_write}");
    assert_eq!(
        ts_write["output"][0]["ok"], true,
        "TypeScript rename failed: {ts_write}"
    );
    assert_eq!(ts_write["output"][0]["value"]["agent"]["displayName"], "Source name");
    let rust_read = read_multi_agent_agent(&test.control_db_path, &test.session_path, &child.id)
        .expect("read TypeScript-written agent")
        .expect("persisted child");
    assert_eq!(rust_read.display_name, "Source name");

    let rust_write = store
        .rename_agent(&child.id, &JsString::from("  Rust name  "))
        .expect("Rust rename");
    let AgentTranscriptCommandResult::Ok(rust_agent) = rust_write else {
        panic!("persisted child was not renamed");
    };
    assert_eq!(rust_agent.display_name, "Rust name");

    let ts_read = ts.request(&serde_json::json!({
        "id": 2,
        "steps": [{
            "op": "readPersistedAgent",
            "args": [test.control_db_path, session_path, child.id.to_utf8().unwrap()]
        }]
    }));
    assert_eq!(ts_read["ok"], true, "TypeScript read failed: {ts_read}");
    assert_eq!(ts_read["output"][0]["ok"], true, "TypeScript restore failed: {ts_read}");
    assert_eq!(ts_read["output"][0]["value"]["displayName"], "Rust name");
}

#[tokio::test]
async fn background_command_reports_unavailable_and_validation_errors() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let ui = Arc::new(RecordingUi::default());
    let mut options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    };
    options.runtime_handles = Some(create_multi_agent_runtime_handles());
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let options = options.clone();
            let result = multi_agent_extension(pi, &options);
            Box::pin(async move { result })
        }),
        &JsString::from(&(test.cwd)),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        create_extension_runtime(),
        &JsString::from("<first-party:agents-core>"),
    )
    .await
    .expect("extension");
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session"),
    ));
    let (runner, _ctx) = test_context_with_extensions(
        &test,
        session_manager,
        Some(ui.clone() as Arc<dyn ExtensionUiContext>),
        None,
        false,
        vec![extension],
        None,
    )
    .await;
    let command = runner.get_command("bg").expect("bg command").handler;
    command(String::new().into(), runner.create_command_context())
        .await
        .expect("bg command");
    let notifications = ui.notifications.lock().expect("notifications").clone();
    assert_eq!(
        notifications[0],
        (
            JsString::from("Background jobs are unavailable: no child session runtime is configured."),
            Some(NotifyType::Error)
        )
    );
}

#[tokio::test]
async fn background_construction_failure_preserves_frozen_utf16_notification() {
    let test = test_dir();
    let error = JsString::from("failure ") + JsString::from_utf16(vec![0xd800]);
    let mut ts = repin_oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    let source = ts.request(&json!({"id":45,"op":"backgroundFailure","cwd":test.cwd,
        "sessionDir":test._dir.path().join("source-sessions").to_str().unwrap(),
        "db":test._dir.path().join("source-control.db").to_str().unwrap(),"error":error,
    }));
    assert_eq!(source["ok"], json!(true), "{source:?}");
    let store = store_with_persistence(&test);
    let ui = Arc::new(RecordingUi::default());
    let options = MultiAgentExtensionOptions {
        store: Some(store),
        create_child_session: Some(ChildAgentSessionFactory::new(move |_| {
            let error = error.clone();
            Box::pin(async { Err(error) })
        })),
        ..Default::default()
    };
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result = multi_agent_extension(pi, &options);
            Box::pin(async { result })
        }),
        &test.cwd.clone().into(),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        create_extension_runtime(),
        &"<first-party:agents-core>".into(),
    )
    .await
    .unwrap();
    let manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&test.cwd.clone().into()), None).unwrap(),
    ));
    let (runner, _) =
        test_context_with_extensions(&test, manager, Some(ui.clone()), None, false, vec![extension], None).await;
    let command = runner.get_command("bg").unwrap().handler;
    command("task".into(), runner.create_command_context()).await.unwrap();
    let notifications = ui.notifications.lock().unwrap().clone();
    let actual = notifications
        .into_iter()
        .map(|(text, level)| {
            json!([
                text,
                match level {
                    Some(NotifyType::Error) => "error",
                    _ => "unexpected",
                }
            ])
        })
        .collect::<Vec<_>>();
    assert_eq!(json!(actual), source["output"]);
}

#[tokio::test]
async fn jobs_command_lists_background_agents() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let ui = Arc::new(RecordingUi::default());
    let (_runner, ctx) = test_context(&test, Some(ui.clone() as Arc<dyn ExtensionUiContext>), None, false).await;
    let command_ctx = pi_coding_agent::core::extensions::types::ExtensionCommandContext { context: ctx.clone() };
    pi_coding_agent::bundled_extensions::agents_core::runtime::jobs_command(&store, &command_ctx).expect("jobs");
    assert_eq!(
        ui.notifications.lock().expect("notifications").clone(),
        vec![(JsString::from("No background jobs."), Some(NotifyType::Info))]
    );

    let mut agent = pi_js_compat::js_json::from_value::<AgentSnapshot>(&json!({
        "id": "job",
        "displayName": "Background Job",
        "agentType": "background",
        "lifecycle": "running",
        "revision": 1,
        "createdAt": pi_coding_agent::utils::iso_time::now_iso_string(),
        "updatedAt": pi_coding_agent::utils::iso_time::now_iso_string(),
        "cwd": "/repo",
        "permission": {"policy": "on-request", "narrowed": true}
    }))
    .expect("agent");
    agent.extra = Default::default();
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    pi_coding_agent::bundled_extensions::agents_core::runtime::jobs_command(&store, &command_ctx).expect("jobs");
    let notifications = ui.notifications.lock().expect("notifications").clone();
    assert_eq!(notifications[1].0, "job Background Job is running.");
}

#[tokio::test]
async fn attach_session_agent_attaches_a_saved_session() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let session_path = test.session_path.to_utf8().expect("utf-8 test path");
    let session_dir = std::path::Path::new(&session_path).parent().expect("parent");
    let mut saved = SessionManager::create(
        &JsString::from(&test.cwd),
        Some(&JsString::from(session_dir.display().to_string())),
        None,
    )
    .expect("saved session");
    saved
        .set_session_name(Some(&JsString::from("Saved Session")), None)
        .expect("in-memory name");
    saved.persist_for_recovery().expect("persist header");
    let saved_id = saved.get_session_id().to_owned();
    let saved_path = saved.get_session_file().expect("saved path").to_owned();
    drop(saved);

    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let result = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
            create_attached_session: None,
            ctx,
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            params: pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
                agent_type: None,
                display_name: None,
                name: None,
                parent_id: None,
                path: Some(saved_path.clone()),
                prompt: None,
                session_id: None,
            },
            ownerships: Arc::clone(&handles.ownerships),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        },
    )
    .await
    .expect("attach");
    let details = result.details.clone().expect("details");
    assert_eq!(details["dispatched"], json!(false));
    assert_eq!(details["agent"]["lifecycle"], json!("waiting_for_input"));
    assert_eq!(
        details["agent"]["transcript"]["sessionId"],
        json!(saved_id),
        "attach must preserve the freshly persisted session header"
    );
    assert_eq!(
        details["agent"]["displayName"],
        json!(JsString::join([JsString::from("Session "), saved_id.clone()], ""))
    );
    assert_eq!(details["agent"]["transcript"]["path"], json!(saved_path));
    assert!(text(&result).starts_with("Attached "));
}

#[tokio::test]
async fn attach_session_agent_rejects_a_missing_transcript_without_creating_it() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let missing_path = test._dir.path().join("missing-target.jsonl");
    let missing_path_text = missing_path.display().to_string();
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();

    let result = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
            create_attached_session: None,
            ctx,
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            params: pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
                path: Some(missing_path_text.clone().into()),
                ..Default::default()
            },
            ownerships: Arc::clone(&handles.ownerships),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        },
    )
    .await
    .expect("attach result");

    assert_eq!(
        text(&result),
        format!("Could not attach session: no transcript at {missing_path_text}.")
    );
    assert!(!missing_path.exists());
    assert!(store.list_agents().is_empty());
}

#[tokio::test]
async fn attach_session_agent_uses_frozen_session_model_metadata_both_ways() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut saved = SessionManager::create(&JsString::from(&test.cwd), None, None).expect("saved session");
    saved.persist_for_recovery().expect("persist session");
    saved
        .set_metadata_control_db_path(Some(&JsString::from(&test.control_db_path)), Default::default())
        .expect("index session metadata");
    saved
        .set_session_model(&"openai".into(), &"pool/deepseek-flash".into())
        .expect("store model");
    saved
        .set_session_thinking_level(&"high".into())
        .expect("store thinking level");
    let saved_path = saved.get_session_file().expect("saved path").clone();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let source_read = source.request(&json!({
        "id": 1,
        "steps": [{"op":"call","args":["readSessionMetadata",[test.control_db_path,saved_path]]}]
    }));
    assert_eq!(source_read["output"][0]["ok"], json!(true), "{source_read:?}");
    assert_eq!(source_read["output"][0]["value"]["modelProvider"], json!("openai"));
    assert_eq!(
        source_read["output"][0]["value"]["modelId"],
        json!("pool/deepseek-flash")
    );
    assert_eq!(source_read["output"][0]["value"]["thinkingLevel"], json!("high"));

    let source_write = source.request(&json!({
        "id": 2,
        "steps": [
            {"op":"call","args":["writeSessionModel",[test.control_db_path,saved_path,"anthropic","pool/claude-sonnet-4"]]},
            {"op":"call","args":["writeSessionThinkingLevel",[test.control_db_path,saved_path,"xhigh"]]}
        ]
    }));
    assert_eq!(source_write["output"][0]["ok"], json!(true), "{source_write:?}");
    assert_eq!(source_write["output"][1]["ok"], json!(true), "{source_write:?}");

    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();

    let result = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
            create_attached_session: None,
            ctx,
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            params: pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
                path: Some(saved_path.clone()),
                ..Default::default()
            },
            ownerships: Arc::clone(&handles.ownerships),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        },
    )
    .await
    .expect("attach");

    assert_eq!(
        result.details.expect("details")["agent"]["model"],
        json!({"providerId":"anthropic","modelId":"pool/claude-sonnet-4","thinkingLevel":"xhigh"})
    );
}

#[tokio::test]
async fn attach_session_agent_finds_ids_in_the_default_session_tree() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let sessions_root = pi_coding_agent::config::get_sessions_dir().expect("sessions directory");
    let sessions_root_path = std::path::PathBuf::from(pi_js_compat::js_json::encode_node_utf8(&sessions_root));
    std::fs::create_dir_all(&sessions_root_path).expect("create default sessions directory");
    let global_dir = tempfile::tempdir_in(&sessions_root_path).expect("temporary global session directory");
    let global_dir_text = JsString::from(global_dir.path().display().to_string());
    for id in ["repin-lookup-one", "repin-lookup-one-extra"] {
        let mut saved = SessionManager::create(
            &JsString::from(&test.cwd),
            Some(&global_dir_text),
            Some(pi_coding_agent::core::session_manager::NewSessionOptions {
                id: Some(id.into()),
                ..Default::default()
            }),
        )
        .expect("saved global session");
        saved.persist_for_recovery().expect("persist global session");
    }
    let local_session_dir = JsString::from(test._dir.path().join("sessions").display().to_string());
    let local_session =
        SessionManager::open(&test.session_path, Some(&local_session_dir), None).expect("open local session");
    let (_runner, ctx) = test_context_with(&test, Arc::new(Mutex::new(local_session)), None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let attach = |session_id: &str| {
        pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
            create_attached_session: None,
            ctx: ctx.clone(),
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            params: pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
                session_id: Some(session_id.into()),
                ..Default::default()
            },
            ownerships: Arc::clone(&handles.ownerships),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        }
    };

    let exact = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(&attach(
        "repin-lookup-one",
    ))
    .await
    .expect("exact attach");
    let exact_details = exact.details.expect("details");
    let transcript = &exact_details["agent"]["transcript"];
    assert_eq!(transcript["sessionId"], json!("repin-lookup-one"));

    let prefix = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(&attach(
        "repin-lookup-one-e",
    ))
    .await
    .expect("prefix attach");
    assert_eq!(
        prefix.details.expect("details")["agent"]["transcript"]["sessionId"],
        json!("repin-lookup-one-extra")
    );

    let ambiguous = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &attach("repin-lookup"),
    )
    .await
    .expect("ambiguous attach");
    assert_eq!(
        text(&ambiguous),
        "Could not attach session: repin-lookup matches multiple sessions."
    );

    std::fs::copy(
        pi_js_compat::js_json::encode_node_utf8(transcript["path"].as_string().expect("transcript path")),
        global_dir.path().join("copy_repin-lookup-one.jsonl"),
    )
    .expect("copy transcript with the same exact ID");
    let duplicate = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &attach("repin-lookup-one"),
    )
    .await
    .expect("duplicate exact ID");
    assert_eq!(
        text(&duplicate),
        "Could not attach session: repin-lookup-one matches multiple sessions."
    );
}

#[tokio::test]
async fn attach_session_agent_ignores_active_index_row_without_transcript() {
    let test = test_dir();
    let saved_dir = test._dir.path().join("indexed-sessions");
    std::fs::create_dir_all(&saved_dir).expect("saved session directory");
    let mut saved = SessionManager::create(
        &JsString::from(&test.cwd),
        Some(&JsString::from(saved_dir.display().to_string())),
        Some(pi_coding_agent::core::session_manager::NewSessionOptions {
            id: Some("missing-indexed-session".into()),
            ..Default::default()
        }),
    )
    .expect("saved session");
    saved.persist_for_recovery().expect("persist session");
    saved
        .set_metadata_control_db_path(Some(&test.control_db_path.clone().into()), Default::default())
        .expect("index session metadata");
    let saved_path = saved.get_session_file().expect("saved path").clone();
    std::fs::remove_file(pi_js_compat::js_json::encode_node_utf8(&saved_path)).expect("remove transcript");

    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let result = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
            create_attached_session: None,
            ctx,
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            params: pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
                session_id: Some("missing-indexed-session".into()),
                ..Default::default()
            },
            ownerships: Arc::clone(&handles.ownerships),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        },
    )
    .await
    .expect("attach result");

    assert_eq!(text(&result), "Could not attach session: session not found.");
    assert!(store.list_agents().is_empty());
}

#[tokio::test]
async fn attach_session_agent_path_and_id_use_current_session_cwd() {
    let test = test_dir();
    let saved_dir = test._dir.path().join("relocated-sessions");
    std::fs::create_dir_all(&saved_dir).expect("saved session directory");
    let mut saved = SessionManager::create(
        &JsString::from("/repo/original"),
        Some(&JsString::from(saved_dir.display().to_string())),
        Some(pi_coding_agent::core::session_manager::NewSessionOptions {
            id: Some("relocated-session".into()),
            ..Default::default()
        }),
    )
    .expect("saved session");
    saved.persist_for_recovery().expect("persist session");
    saved
        .set_metadata_control_db_path(
            Some(&test.control_db_path.clone().into()),
            pi_coding_agent::core::session_manager::SetMetadataControlDbPathOptions {
                index_message_text: None,
                cwd_override: Some("/repo/current".into()),
            },
        )
        .expect("write current session metadata");
    let saved_path = saved.get_session_file().expect("saved path").clone();

    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    for params in [
        pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
            path: Some(saved_path),
            ..Default::default()
        },
        pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
            session_id: Some("relocated-session".into()),
            ..Default::default()
        },
    ] {
        let result = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
            &pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
                create_attached_session: None,
                ctx: ctx.clone(),
                desktop_notifier: Arc::new(RecordingNotifier::default()),
                dispatches: Arc::clone(&handles.dispatches),
                handles: Some(Arc::clone(&handles.sessions)),
                params,
                ownerships: Arc::clone(&handles.ownerships),
                store: Arc::clone(&store),
                waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
            },
        )
        .await
        .expect("attach result");
        assert_eq!(result.details.expect("details")["agent"]["cwd"], json!("/repo/current"));
    }
}

#[tokio::test]
async fn attach_resume_propagates_runtime_reservation_failure() {
    use pi_coding_agent::bundled_extensions::agents_core::shared::AttachedSessionFactory;
    use pi_coding_agent::core::session_control_db::{
        RuntimeMailboxAddress, RuntimeMailboxRegistrationOptions, register_runtime_mailbox_listener,
        serialize_process_identity,
    };
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut saved = SessionManager::create(&JsString::from(&test.cwd), None, None).unwrap();
    saved.persist_for_recovery().unwrap();
    let saved_path = saved.get_session_file().unwrap().clone();
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let identity = pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity();
    register_runtime_mailbox_listener(
        &test.control_db_path,
        &RuntimeMailboxAddress {
            session_id: ctx.session_manager().unwrap().get_session_id().clone(),
            agent_id: None,
        },
        identity.pid,
        Some(&test.session_path),
        RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(serialize_process_identity(identity)),
            ..Default::default()
        },
    )
    .unwrap();
    let db = pi_coding_agent::core::sqlite::create_sqlite_database(&test.control_db_path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_attachment_reservation BEFORE INSERT ON multi_agent_runtime_owners
         BEGIN SELECT RAISE(ABORT, 'attachment runtime reservation failed'); END;",
    )
    .unwrap();
    let handles = create_multi_agent_runtime_handles();
    let factory_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = Arc::clone(&factory_called);
    let result = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
            create_attached_session: Some(AttachedSessionFactory::new(move |_| {
                observed.store(true, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async { Err("factory must not run before runtime reservation".into()) })
            })),
            ctx,
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            params: pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
                path: Some(saved_path),
                prompt: Some("resume saved work".into()),
                ..Default::default()
            },
            ownerships: Arc::clone(&handles.ownerships),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Default::default(),
        },
    )
    .await;
    let error = result.expect_err("failed runtime admission must not return a successful attachment");
    assert!(error.message.contains("attachment runtime reservation failed"));
    assert!(!factory_called.load(std::sync::atomic::Ordering::SeqCst));
    assert!(handles.dispatches.lock().unwrap().is_empty());
    assert_eq!(store.list_agents().len(), 1);
    assert_eq!(store.list_agents()[0].lifecycle, AgentLifecycle::WaitingForInput);
}

#[tokio::test]
async fn wait_agent_excludes_explore_consultations_before_and_after_completion() {
    use pi_coding_agent::core::lifecycle_coordinator::{FinalizeChildCommandInput, LifecycleCommandResult};

    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let consultation = seed_consultation(&store, &test, "consultation", "consultation-session", "main".into());

    let active_wait = wait_agents(&store, &handles, None, Some(&ctx))
        .await
        .expect("active wait");
    assert!(active_wait.content.is_empty());
    assert_eq!(active_wait.details, Some(json!({})));

    let ownership = pi_coding_agent::core::session_control_db::read_multi_agent_runtime_ownership(
        &test.control_db_path,
        &test.session_path,
        &consultation.id,
    )
    .expect("read consultation ownership")
    .expect("consultation ownership");
    let coordinator =
        pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator(&store)
            .expect("coordinator");
    let completed = coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: consultation.clone(),
            ownership,
            error: None,
            result: Some(AgentResult {
                summary: Some("private consultation result".into()),
                file_refs: None,
                duration_ms: None,
                tool_call_id: None,
            }),
            terminal_lifecycle: "completed".into(),
        })
        .expect("finalize consultation");
    let LifecycleCommandResult::Ok { agent: completed } = completed else {
        panic!("consultation completion failed: {completed:?}");
    };
    store
        .publish_terminal_outbox_snapshot(&completed)
        .expect("persist completed consultation");
    let terminal_wait = wait_agents(&store, &handles, None, Some(&ctx))
        .await
        .expect("terminal wait");
    assert!(terminal_wait.content.is_empty());
    assert_eq!(terminal_wait.details, Some(json!({})));
    assert_eq!(
        store
            .list_pending_lifecycle_notifications_for_agent(
                &consultation.id,
                pi_coding_agent::core::multi_agent_store::LifecycleNotificationLifecycle::Completed,
            )
            .expect("pending consultation notice")
            .len(),
        1
    );
}

fn finalize_test_child_without_projecting_terminal_outbox(
    test: &TestDir,
    store: &Arc<MultiAgentStore>,
    agent: &AgentSnapshot,
    terminal_lifecycle: &str,
) -> AgentSnapshot {
    use pi_coding_agent::core::lifecycle_coordinator::{FinalizeChildCommandInput, LifecycleCommandResult};

    let ownership = pi_coding_agent::core::session_control_db::read_multi_agent_runtime_ownership(
        &test.control_db_path,
        &test.session_path,
        &agent.id,
    )
    .expect("read runtime ownership")
    .expect("runtime ownership");
    let coordinator =
        pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator(store)
            .expect("coordinator");
    let finalized = coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: agent.clone(),
            ownership,
            error: None,
            result: Some(AgentResult {
                summary: Some("external done".into()),
                file_refs: None,
                duration_ms: None,
                tool_call_id: None,
            }),
            terminal_lifecycle: terminal_lifecycle.into(),
        })
        .expect("finalize child");
    let LifecycleCommandResult::Ok { agent } = finalized else {
        panic!("expected terminal child snapshot: {finalized:?}");
    };
    *agent
}

#[tokio::test]
async fn wait_agent_projects_terminal_outbox_committed_before_wait_starts() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let child = seed_child(&store, &test, "external-child", "external-session");
    let completed = finalize_test_child_without_projecting_terminal_outbox(&test, &store, &child, "completed");

    assert_eq!(completed.lifecycle, AgentLifecycle::Completed);
    assert_eq!(
        store.get_agent(&child.id).expect("local child").lifecycle,
        AgentLifecycle::Running
    );

    let waited = wait_agents(&store, &handles, None, Some(&ctx)).await.expect("wait");
    let details = waited.details.as_ref().expect("terminal details");
    assert_eq!(details["agent"]["id"], json!(child.id));
    assert_eq!(details["agent"]["lifecycle"], json!("completed"));
    assert!(text(&waited).contains("external done"));
    assert!(
        store
            .list_pending_lifecycle_notifications_for_agent(&child.id, LifecycleNotificationLifecycle::Completed)
            .expect("pending completions")
            .is_empty()
    );
}

#[tokio::test(start_paused = true)]
async fn wait_agent_projects_terminal_outbox_committed_while_waiting() {
    const RUNTIME_POLL_INTERVAL_MS: u64 = 3_000;

    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let child = seed_child(&store, &test, "external-child", "external-session");
    let wait_store = Arc::clone(&store);
    let wait_handles = handles;
    let wait_ctx = ctx.clone();
    let waiter = tokio::spawn(async move { wait_agents(&wait_store, &wait_handles, None, Some(&wait_ctx)).await });
    tokio::task::yield_now().await;

    let _completed = finalize_test_child_without_projecting_terminal_outbox(&test, &store, &child, "completed");
    tokio::time::advance(std::time::Duration::from_millis(RUNTIME_POLL_INTERVAL_MS)).await;

    let waited = waiter.await.expect("wait task").expect("wait");
    let details = waited.details.as_ref().expect("terminal details");
    assert_eq!(details["agent"]["id"], json!(child.id));
    assert_eq!(details["agent"]["lifecycle"], json!("completed"));
    assert!(text(&waited).contains("external done"));
    assert_eq!(
        store.get_agent(&child.id).expect("local child").lifecycle,
        AgentLifecycle::Completed
    );
}

#[tokio::test]
async fn consume_agent_wake_projects_terminal_outbox_before_consumption() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let child = seed_child(&store, &test, "external-child", "external-session");
    let completed = finalize_test_child_without_projecting_terminal_outbox(&test, &store, &child, "completed");
    let wake = pi_coding_agent::bundled_extensions::agents_core::wait_runtime::WaitNotificationsWake::Agent {
        agent: Box::new(completed),
    };

    let consumed =
        pi_coding_agent::bundled_extensions::agents_core::runtime::consume_notifications(&store, &wake, Some(&ctx))
            .expect("consume terminal wake");
    let details = consumed.details.as_ref().expect("terminal details");
    assert_eq!(details["message"]["fromAgentId"], json!(child.id));
    assert_eq!(details["message"]["status"], json!("pending"));
    assert!(text(&consumed).contains("external done"));
    assert!(
        store
            .list_pending_lifecycle_notifications_for_agent(&child.id, LifecycleNotificationLifecycle::Completed)
            .expect("pending completions")
            .is_empty()
    );
}

#[tokio::test]
async fn wait_agent_matches_aborted_agent_to_its_failed_notification() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let child = seed_child(&store, &test, "aborted-child", "aborted-session");
    let aborted = finalize_test_child_without_projecting_terminal_outbox(&test, &store, &child, "aborted");
    store
        .publish_terminal_outbox_snapshot(&aborted)
        .expect("publish aborted terminal notice");
    assert_eq!(aborted.lifecycle, AgentLifecycle::Aborted);
    assert_eq!(
        store
            .list_pending_lifecycle_notifications_for_agent(&child.id, LifecycleNotificationLifecycle::Failed)
            .expect("pending failed notices")
            .len(),
        1
    );

    let waited = wait_agents(&store, &handles, None, Some(&ctx)).await.expect("wait");
    let details = waited.details.as_ref().expect("terminal details");
    assert_eq!(details["agent"]["id"], json!(child.id));
    assert_eq!(details["agent"]["lifecycle"], json!("aborted"));
    assert!(
        store
            .list_pending_lifecycle_notifications_for_agent(&child.id, LifecycleNotificationLifecycle::Failed)
            .expect("pending failed notices")
            .is_empty()
    );
}

#[tokio::test]
async fn wait_agent_consumes_pending_terminal_notification() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let result = spawn_agent(SpawnAgentRuntimeInput {
        active_tool_call_id: None,
        signal: None,
        create_child_session: Some(fake_factory("finished", true)),
        ctx: ctx.clone(),
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        params: json!({"prompt": "work"}),
        store: Arc::clone(&store),
        waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        _marker: std::marker::PhantomData,
    })
    .await
    .expect("spawn");
    let agent_id = result.details.expect("details")["agent"]["id"]
        .as_string()
        .expect("id")
        .to_owned();
    let dispatch = handles
        .dispatches
        .lock()
        .expect("dispatches")
        .get(&agent_id)
        .cloned()
        .expect("dispatch");
    dispatch.await.expect("dispatch");

    let waited = wait_agents(&store, &handles, None, Some(&ctx)).await.expect("wait");
    let details = waited.details.clone().expect("details");
    assert_eq!(details["agent"]["id"], json!(agent_id));
    assert_eq!(details["agents"][0]["lifecycle"], json!("completed"));
    assert!(text(&waited).contains("finished") || text(&waited).contains("completed"));
}

#[tokio::test]
async fn request_handler_rejects_agent_selection_for_user_owned_interactive_view() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "current", "current-session");
    seed_child(&store, &test, "requested", "requested-session");
    assert!(matches!(
        store.select_agent_view_with_status(&JsString::from("current")),
        pi_coding_agent::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
    ));
    let options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        is_agent_view_user_owned: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        ..Default::default()
    };
    let handler = create_multi_agent_pi_request_handler(&options);
    let (_runner, ctx) = test_context(&test, None, None, false).await;

    let list = handler
        .handle(&json!({"method": "agents.list"}), &ctx, None, None)
        .await
        .expect("list");
    assert_eq!(list["activeCount"], json!(2));
    assert!(list["agents"].as_array().is_some_and(|agents| {
        agents.iter().any(|agent| agent["id"] == json!("current"))
            && agents.iter().any(|agent| agent["id"] == json!("requested"))
    }));

    let error = handler
        .handle(
            &json!({"method": "agents.select", "params": {"agentId": "requested"}}),
            &ctx,
            None,
            None,
        )
        .await
        .expect_err("interactive user-owned view rejects extension selection");
    assert_eq!(
        error.message,
        "pi.agents.select is unavailable in interactive mode; only the user can switch the agent view"
    );
    assert_eq!(store.get_selected_agent_id(), Some(JsString::from("current")));
}

#[tokio::test]
async fn request_handler_selects_agent_in_noninteractive_mode() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    };
    let handler = create_multi_agent_pi_request_handler(&options);
    let (_runner, ctx) = test_context(&test, None, None, false).await;

    let selected_agent = handler
        .handle(
            &json!({"method": "agents.select", "params": {"agentId": "child"}}),
            &ctx,
            None,
            None,
        )
        .await
        .expect("non-interactive selection");
    assert_eq!(selected_agent["agent"]["id"], json!("child"));
    assert_eq!(store.get_selected_agent_id(), Some(JsString::from("child")));
}

fn text(result: &AgentToolResult) -> JsString {
    match &result.content[0] {
        pi_ai::types::TextOrImageContent::Text(text) => text.text.clone(),
        pi_ai::types::TextOrImageContent::Image(_) => panic!("expected text content"),
    }
}

#[tokio::test(start_paused = true)]
async fn wait_slice_uses_latest_model_request_and_does_not_cancel_active_agents() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let (handles, runner, ctx) = wait_slice_fixture(&test, &store, None).await;
    emit_event(&runner, json!({"type":"model_request_start"})).await;
    *handles
        .latest_model_request_started_at
        .lock()
        .unwrap()
        .as_mut()
        .unwrap() -= 24 * 60_000;
    let waiting = tokio::spawn({
        let store = store.clone();
        let handles = handles.clone();
        let ctx = ctx.clone();
        async move { wait_agents(&store, &handles, None, Some(&ctx)).await.unwrap() }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_millis(60_000 + 1)).await;
    tokio::task::yield_now().await;
    assert!(
        waiting.is_finished(),
        "deadline is measured from latest model request, not from wait start"
    );
    let result = waiting.await.unwrap();
    assert_eq!(result.details.unwrap(), json!({"timedOut":true}));
    assert_eq!(
        store.get_agent(&JsString::from("child")).unwrap().lifecycle,
        AgentLifecycle::Running
    );
    emit_event(&runner, json!({"type":"agent_end","messages":[]})).await;
    let controller_signal = pi_js_compat::abort::AbortController::new();
    let signal = controller_signal.signal();
    let waiting = tokio::spawn({
        let store = store.clone();
        let handles = handles.clone();
        let ctx = ctx.clone();
        let signal = signal.clone();
        async move { wait_agents(&store, &handles, Some(signal), Some(&ctx)).await.unwrap() }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(30 * 60)).await;
    assert!(!waiting.is_finished(), "idle wait has no foreground slice deadline");
    controller_signal.abort(None);
    waiting.await.unwrap();
}

async fn wait_slice_fixture(
    test: &TestDir,
    store: &Arc<MultiAgentStore>,
    agent_id: Option<String>,
) -> (
    pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    ExtensionRunner,
    ExtensionContext,
) {
    let handles = create_multi_agent_runtime_handles();
    let options = MultiAgentExtensionOptions {
        store: Some(store.clone()),
        runtime_handles: Some(handles.clone()),
        ..Default::default()
    };
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result = multi_agent_extension(pi, &options);
            Box::pin(async move { result })
        }),
        &JsString::from(&(test.cwd)),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        create_extension_runtime(),
        &JsString::from("<wait-slice>"),
    )
    .await
    .unwrap();
    let session = Arc::new(Mutex::new(
        SessionManager::open(&JsString::from(&test.session_path), None, None).unwrap(),
    ));
    let (runner, ctx) = test_context_with_extensions(test, session, None, agent_id, false, vec![extension], None).await;
    (handles, runner, ctx)
}

async fn emit_event(runner: &ExtensionRunner, event: pi_js_compat::js_json::JsValue) {
    let mut event: pi_coding_agent::core::extensions::types::ExtensionEvent =
        pi_js_compat::js_json::from_value(&event).expect("extension event");
    runner.emit(&mut event).await;
}

#[tokio::test(start_paused = true)]
async fn wait_slice_prefers_a_terminal_child_over_an_expired_deadline() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_child(&store, &test, "child", "child-session");
    let (handles, runner, ctx) = wait_slice_fixture(&test, &store, None).await;
    emit_event(&runner, json!({"type":"model_request_start"})).await;
    // The foreground slice is already over when the child finishes.
    *handles
        .latest_model_request_started_at
        .lock()
        .unwrap()
        .as_mut()
        .unwrap() -= 26 * 60_000;
    finalize_test_child_without_projecting_terminal_outbox(&test, &store, &child, "completed");

    let waited = wait_agents(&store, &handles, None, Some(&ctx)).await.unwrap();
    let details = waited.details.expect("terminal details");
    assert_eq!(details["agent"]["id"], json!("child"), "{details:?}");
    assert_eq!(details["agent"]["lifecycle"], json!("completed"));
    assert!(details.get("timedOut").is_none(), "{details:?}");
}

#[tokio::test(start_paused = true)]
async fn wait_slice_resets_on_session_start() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let (handles, runner, ctx) = wait_slice_fixture(&test, &store, None).await;
    emit_event(&runner, json!({"type":"model_request_start"})).await;
    assert!(handles.latest_model_request_started_at.lock().unwrap().is_some());
    emit_event(&runner, json!({"type":"session_start","reason":"startup"})).await;
    assert!(
        handles.latest_model_request_started_at.lock().unwrap().is_none(),
        "a new session forgets the previous session's model request"
    );

    let signal = pi_js_compat::abort::AbortController::new();
    let waiting = tokio::spawn({
        let store = store.clone();
        let handles = handles.clone();
        let ctx = ctx.clone();
        let signal = signal.signal();
        async move { wait_agents(&store, &handles, Some(signal), Some(&ctx)).await.unwrap() }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(30 * 60)).await;
    assert!(!waiting.is_finished(), "no foreground deadline after session_start");
    signal.abort(None);
    waiting.await.unwrap();
}

#[tokio::test]
async fn wait_slice_ignores_child_runtime_lifecycle_events() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (handles, runner, _ctx) = wait_slice_fixture(&test, &store, Some("child".into())).await;
    emit_event(&runner, json!({"type":"model_request_start"})).await;
    assert!(
        handles.latest_model_request_started_at.lock().unwrap().is_none(),
        "a child runtime's model request does not start the parent's slice"
    );
    *handles.latest_model_request_started_at.lock().unwrap() = Some(1);
    emit_event(&runner, json!({"type":"session_start","reason":"startup"})).await;
    emit_event(&runner, json!({"type":"agent_end","messages":[]})).await;
    assert_eq!(
        *handles.latest_model_request_started_at.lock().unwrap(),
        Some(1),
        "child session_start and agent_end leave the parent's slice alone"
    );
}

// Each phase opens the previous implementation's files. No DB seeding or JSON
// projection is used to transfer state between extension implementations.
fn reciprocal_session_files(test: &TestDir) -> JsString {
    let mut parent = SessionManager::open(&test.session_path, None, None).expect("open parent");
    parent
        .set_metadata_control_db_path(Some(&test.control_db_path.clone().into()), Default::default())
        .expect("parent metadata DB");
    parent.persist_for_recovery().expect("persist parent");
    let mut child = SessionManager::create(
        &test.cwd.clone().into(),
        Some(&test._dir.path().join("sessions").display().to_string().into()),
        None,
    )
    .expect("child manager");
    child
        .set_metadata_control_db_path(Some(&test.control_db_path.clone().into()), Default::default())
        .expect("child metadata DB");
    child.persist_for_recovery().expect("persist child");
    child.get_session_file().expect("child path").clone()
}

fn reciprocal_ts_phase(ts: &mut repin_oracle::TsOracle, test: &TestDir, phase: Value) -> Value {
    let mut request = json!({
        "op":"reciprocal", "cwd":test.cwd, "db":test.control_db_path,
        "sessionPath":test.session_path,
    });
    for (key, value) in phase.as_object().expect("phase object") {
        request.as_object_mut().unwrap().insert(key.clone(), value.clone());
    }
    let response = ts.request(&request);
    assert_eq!(response["ok"], json!(true), "{response:?}");
    response["output"].clone()
}

fn reciprocal_tool_result(result: AgentToolResult) -> Value {
    json!({"content":result.content,"details":result.details,"isError":result.is_error})
}

async fn reciprocal_native_phase(test: &TestDir, phase: &Value) -> Value {
    use pi_coding_agent::bundled_extensions::agents_core::runtime::wait_notifications;
    use pi_coding_agent::bundled_extensions::agents_core::viewer::{
        AgentViewerParams, ListAgentsParams, agent_viewer, list_agents,
    };
    use pi_coding_agent::bundled_extensions::agents_core::wait_runtime::WaitNotificationsWake;
    let persistence = TestPersistence {
        control_db_path: test.control_db_path.clone(),
        session_path: test.session_path.clone(),
    };
    let store = Arc::new(MultiAgentStore::from_session_manager(&persistence, Default::default()).unwrap());
    let manager = Arc::new(Mutex::new(
        SessionManager::open(&test.session_path, None, None).unwrap(),
    ));
    let (_runner, ctx) = test_context_with(test, manager, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let operation = reciprocal_native_operation(&store, &handles, &ctx, phase).await;
    let agents = store.list_agents();
    let views: Vec<Value> = agents
        .iter()
        .map(|agent| {
            reciprocal_tool_result(
                agent_viewer(
                    &store,
                    &AgentViewerParams {
                        agent_id: agent.id.clone(),
                        session_id: None,
                        store_session_id: None,
                        trace: None,
                    },
                    Some(&ctx),
                )
                .unwrap(),
            )
        })
        .collect();
    let wait = if phase["wait"].as_bool() == Some(true) {
        let wake = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            wait_notifications(&store, &handles, None, Some(&ctx)),
        )
        .await
        .expect("bounded wait")
        .unwrap();
        match wake {
            WaitNotificationsWake::Agent { agent } => json!({"kind":"agent","agent":agent}),
            other => panic!("expected persisted terminal wake, got {other:?}"),
        }
    } else {
        Value::Null
    };
    json!({"operation":operation,"snapshot":{
        "agents":agents,"mailbox":store.list_mailbox_messages().unwrap(),
        "list":reciprocal_tool_result(list_agents(&store,&ListAgentsParams::default()).unwrap()),
        "views":views,"wait":wait,
    }})
}

async fn reciprocal_native_operation(
    store: &Arc<MultiAgentStore>,
    handles: &pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    ctx: &ExtensionContext,
    phase: &Value,
) -> Value {
    let result = match phase["action"].as_string().unwrap().to_utf8().unwrap().as_str() {
        "attach" | "spawn" => {
            let request = if phase["action"] == json!("attach") {
                json!({"method":"agents.attachSession","params":{
                    "path":phase["childPath"],"displayName":"reciprocal-child",
                }})
            } else {
                json!({"method":"agents.spawn","params":{
                    "prompt":"Finish the reciprocal fixture", "displayName":"reciprocal-finished",
                    "parentId":phase["agentId"],
                }})
            };
            return reciprocal_native_dispatch(store, handles, ctx, &request).await;
        }
        "send" => send_agent_message(
            store,
            &SendAgentMessageParams {
                to_agent_id: phase["agentId"].as_string().unwrap().clone(),
                message: "Continue with the saved task: café 😀".into(),
                thread_id: Some("reciprocal-thread".into()),
                ..Default::default()
            },
            Some(ctx),
            None,
        )
        .unwrap(),
        "read" => return Value::Null,
        other => panic!("unknown phase {other}"),
    };
    reciprocal_tool_result(result)
}

async fn reciprocal_native_dispatch(
    store: &Arc<MultiAgentStore>,
    handles: &pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    ctx: &ExtensionContext,
    request: &Value,
) -> Value {
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(store.clone()),
        runtime_handles: Some(handles.clone()),
        create_child_session: Some(fake_factory("scripted reciprocal child finished", false)),
        desktop_notifier: Some(Arc::new(RecordingNotifier::default())),
        ..Default::default()
    });
    let details = handler.handle(request, ctx, None, None).await.unwrap();
    let dispatches: Vec<_> = handles.dispatches.lock().unwrap().values().cloned().collect();
    for dispatch in dispatches {
        dispatch.await.unwrap();
    }
    handler.dispose();
    json!({"details":details})
}

async fn reciprocal_extension_roundtrip(ts_first: bool) {
    let test = test_dir();
    let child_path = reciprocal_session_files(&test);
    let child_bytes = std::fs::read(child_path.to_utf8().unwrap()).unwrap();
    let mut ts = repin_oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    let attach = json!({"action":"attach","childPath":child_path});
    let attached = if ts_first {
        reciprocal_ts_phase(&mut ts, &test, attach)
    } else {
        reciprocal_native_phase(&test, &attach).await
    };
    assert_eq!(attached["operation"]["details"]["dispatched"], json!(false));
    let agent = &attached["snapshot"]["agents"][0];
    assert_eq!(agent["lifecycle"], json!("waiting_for_input"));
    assert_eq!(agent["transcript"]["path"], json!(child_path));
    let id = agent["id"].clone();
    let read = json!({"action":"read"});
    let peer = if ts_first {
        reciprocal_native_phase(&test, &read).await
    } else {
        reciprocal_ts_phase(&mut ts, &test, read.clone())
    };
    assert_eq!(
        peer["snapshot"], attached["snapshot"],
        "first persisted extension handoff"
    );
    let send = json!({"action":"send","agentId":id});
    let sent = if ts_first {
        reciprocal_native_phase(&test, &send).await
    } else {
        reciprocal_ts_phase(&mut ts, &test, send)
    };
    assert_eq!(sent["snapshot"]["mailbox"].as_array().unwrap().len(), 1);
    assert_eq!(sent["snapshot"]["mailbox"][0]["status"], json!("pending"));
    assert_eq!(sent["snapshot"]["mailbox"][0]["toAgentId"], id);
    assert_eq!(
        sent["operation"]["details"]["message"]["body"],
        json!("Continue with the saved task: café 😀")
    );
    let peer = if ts_first {
        reciprocal_ts_phase(&mut ts, &test, read.clone())
    } else {
        reciprocal_native_phase(&test, &read).await
    };
    assert_eq!(peer["snapshot"], sent["snapshot"], "reciprocal mailbox continuation");
    let spawn = json!({"action":"spawn","agentId":id,"wait":true});
    let closed = if ts_first {
        reciprocal_ts_phase(&mut ts, &test, spawn)
    } else {
        reciprocal_native_phase(&test, &spawn).await
    };
    assert_eq!(closed["snapshot"]["agents"].as_array().unwrap().len(), 2);
    assert_eq!(closed["snapshot"]["agents"][1]["lifecycle"], json!("completed"));
    assert_eq!(
        closed["snapshot"]["agents"][1]["result"]["summary"],
        json!("scripted reciprocal child finished")
    );
    assert_ne!(closed["snapshot"]["agents"][1]["id"], id);
    assert_eq!(closed["snapshot"]["wait"]["kind"], json!("agent"));
    assert_eq!(closed["snapshot"]["wait"]["agent"], closed["snapshot"]["agents"][1]);
    let read_terminal = json!({"action":"read","wait":true});
    let peer = if ts_first {
        reciprocal_native_phase(&test, &read_terminal).await
    } else {
        reciprocal_ts_phase(&mut ts, &test, read_terminal)
    };
    assert_eq!(
        peer["snapshot"], closed["snapshot"],
        "terminal outbox and exact list/view/wait handoff"
    );
    assert_eq!(
        std::fs::read(child_path.to_utf8().unwrap()).unwrap(),
        child_bytes,
        "attaching/messaging/dispatching does not rewrite attached child history"
    );
}

#[tokio::test]
async fn reciprocal_agents_core_ts_rust_ts_extension_persistence() {
    reciprocal_extension_roundtrip(true).await;
}

#[tokio::test]
async fn reciprocal_agents_core_rust_ts_rust_extension_persistence() {
    reciprocal_extension_roundtrip(false).await;
}

#[test]
fn stale_lifecycle_mirror_retires_without_listener_errors() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "agents_core_runtime::stale_lifecycle_mirror_child",
            "--test-threads=1",
            "--nocapture",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("1 passed"), "{stdout}");
    assert!(!stderr.contains("listener failed"), "{stderr}");
}

#[tokio::test]
#[ignore = "child process of stale_lifecycle_mirror_retires_without_listener_errors"]
async fn stale_lifecycle_mirror_child() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (runner, ctx) = test_context(&test, None, None, false).await;
    let mut agent = seed_child(&store, &test, "worker", "worker-transcript");
    create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    })
    .handle(&json!({"method":"agents.list"}), &ctx, None, None)
    .await
    .unwrap();
    runner.invalidate(None);
    for lifecycle in [AgentLifecycle::WaitingForInput, AgentLifecycle::Running] {
        agent.lifecycle = lifecycle;
        agent.revision += 1;
        store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    }
}
