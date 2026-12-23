//! Behavioral tests for the agent-session runtime mailbox timers and steering
//! completion (`core/agent-session.ts`).

#[path = "agent_session_runtime_mailbox_cooldown.rs"]
mod cooldown;
#[path = "agent_session_runtime_mailbox_delivery.rs"]
mod delivery;
#[path = "agent_session_runtime_mailbox_detach.rs"]
mod detach;
#[path = "agent_session_runtime_mailbox_dispose.rs"]
mod dispose;
#[path = "agent_session_runtime_mailbox_finalize.rs"]
mod finalize;
#[cfg(target_os = "linux")]
#[path = "support/peak_memory.rs"]
mod peak_memory;

#[path = "agent_session_runtime_mailbox_order.rs"]
mod order;
#[path = "agent_session_runtime_mailbox_prompt.rs"]
mod prompt_boundary;
#[path = "agent_session_runtime_mailbox_user_steering.rs"]
mod user_steering;

use std::sync::Arc;
use std::time::Duration;

use pi_agent_core::agent::types::AgentMessage;
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxProviderHandle, RegisterFauxProviderOptions,
    faux_assistant_message, faux_provider,
};
use pi_coding_agent::bundled_extensions::agents_core::control_runtime::{
    AgentSteeringRequest, AgentSteeringRequestResult, AgentSteeringRuntimeBinding, request_agent_steering,
    request_interactive_agent_steering,
};
use pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::create_lifecycle_coordinator;
use pi_coding_agent::core::agent_session::{AgentSession, ExtensionBindings, PromptOptions};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::lifecycle_coordinator::PrepareChildCommandInput;
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::multi_agent_store::{
    AgentLifecycle, AgentPermission, AgentSnapshot, MultiAgentStore, MultiAgentStoreOptions, SessionPersistence,
    SpawnAgent,
};
use pi_coding_agent::core::resource_loader::StaticResourceLoader;
use pi_coding_agent::core::runtime_coordination_format::format_runtime_mailbox_prompt;
use pi_coding_agent::core::runtime_mailbox_transcript::is_mailbox_store_ref_accepted;
use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
use pi_coding_agent::core::session_control_db::{
    CreateMultiAgentChildWithRuntimeOwnershipResult, EnqueueRuntimeMailboxMessageInput, RuntimeMailboxAddress,
    RuntimeMailboxMessageKind, RuntimeMailboxMessageStatus, RuntimeMailboxStoreRef, enqueue_runtime_mailbox_message,
    get_control_db_path, read_runtime_mailbox_message, upsert_multi_agent_mailbox_message,
};
use pi_coding_agent::core::session_manager::{SessionManager, SharedSessionManager, lock_session_manager};
use pi_js_compat::js_json::JsString;
use pi_js_compat::{js_json, js_json as json};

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

// Each fixture refreshes the same process-global faux API; hold ownership through its final prompt.
static REGISTRY_FIXTURE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct TestEnv {
    _dir: tempfile::TempDir,
    cwd: String,
    _agent_dir: String,
    control_db: String,
    initial_control_db: String,
    session: AgentSession,
    session_manager: SharedSessionManager,
    faux: FauxProviderHandle,
    store: Option<Arc<MultiAgentStore>>,
    _registry_guard: tokio::sync::MutexGuard<'static, ()>,
}

fn faux() -> FauxProviderHandle {
    faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        models: Some(vec![FauxModelDefinition {
            id: "faux-1".to_owned(),
            name: Some("Faux Model".into()),
            reasoning: Some(true),
            input: None,
            cost: None,
            context_window: Some(100_000.0),
            max_tokens: Some(4096.0),
        }]),
        ..Default::default()
    })
}

async fn faux_runtime(faux: &FauxProviderHandle) -> ModelRegistry {
    let mut data = serde_json::Map::new();
    data.insert(
        faux.provider.id().to_owned(),
        serde_json::json!({"type": "api_key", "key": "faux-key"}),
    );
    let runtime = ModelRegistry::in_memory(AuthStorage::in_memory(data)).unwrap();
    scripted_registry::register_scripted_provider(&runtime, Arc::clone(&faux.provider));
    runtime.refresh().unwrap();
    runtime
}

async fn test_env(with_store: bool) -> TestEnv {
    test_env_with_tools(with_store, Vec::new()).await
}

async fn test_env_with_tools(
    with_store: bool,
    custom_tool_definitions: Vec<pi_coding_agent::core::extensions::types::ToolDefinition>,
) -> TestEnv {
    test_env_with_resources(with_store, custom_tool_definitions, None).await
}

async fn test_env_with_resources(
    with_store: bool,
    custom_tool_definitions: Vec<pi_coding_agent::core::extensions::types::ToolDefinition>,
    extensions: Option<pi_coding_agent::core::extensions::types::LoadExtensionsResult>,
) -> TestEnv {
    test_env_with_provider(with_store, custom_tool_definitions, extensions, faux).await
}

async fn test_env_with_provider(
    with_store: bool,
    custom_tool_definitions: Vec<pi_coding_agent::core::extensions::types::ToolDefinition>,
    extensions: Option<pi_coding_agent::core::extensions::types::LoadExtensionsResult>,
    provider: fn() -> FauxProviderHandle,
) -> TestEnv {
    let registry_guard = REGISTRY_FIXTURE.lock().await;
    let dir = tempfile::tempdir().expect("temp dir");
    let cwd = dir.path().join("repo").to_str().expect("utf-8 test path").to_owned();
    std::fs::create_dir_all(&cwd).expect("cwd");
    let agent_dir = dir.path().join("agent").to_str().expect("utf-8 test path").to_owned();
    std::fs::create_dir_all(&agent_dir).expect("agent dir");
    let session_dir = dir
        .path()
        .join("sessions")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let control_db = get_control_db_path(pi_js_compat::node_fs::decode_node_path((dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    let initial_control_db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(
        dir.path().join("initial").as_os_str(),
    ))
    .to_utf8()
    .expect("fixture control path is scalar");
    let faux = provider();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let mut manager = SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&session_dir)), None)
        .expect("session manager");
    manager
        .set_metadata_control_db_path(Some(&JsString::from(&initial_control_db)), Default::default())
        .expect("metadata control db");
    let store = with_store.then(|| Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())));
    let session_id = manager.get_session_id().to_owned();
    let result = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone().into()),
        agent_dir: Some(agent_dir.clone().into()),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(Arc::new(StaticResourceLoader {
            extensions,
            ..Default::default()
        })),
        session_manager: Some(manager),
        control_db_path: Some(initial_control_db.clone().into()),
        multi_agent_store: store.clone(),
        custom_tool_definitions,
        multi_agent_agent_id: with_store.then(|| "agent_1".into()),
        multi_agent_parent_session_id: with_store.then_some(session_id),
        ..Default::default()
    })
    .await
    .expect("session");
    result.session.set_active_tools_by_name(&[]).unwrap();
    let session_manager = result.session.session_manager_handle();
    let session_path = lock_session_manager(&session_manager)
        .get_session_file()
        .expect("session file")
        .to_owned();
    if let Some(store) = &store {
        store.set_persistence_session_manager(Some(&TestPersistence {
            control_db_path: control_db.clone(),
            session_path,
        }));
    }
    lock_session_manager(&session_manager)
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("target control db");
    TestEnv {
        _dir: dir,
        cwd,
        _agent_dir: agent_dir,
        control_db,
        initial_control_db,
        session: result.session,
        session_manager,
        faux,
        store,
        _registry_guard: registry_guard,
    }
}

fn session_id(env: &TestEnv) -> JsString {
    lock_session_manager(&env.session_manager).get_session_id().to_owned()
}

fn session_path(env: &TestEnv) -> JsString {
    lock_session_manager(&env.session_manager)
        .get_session_file()
        .expect("session file")
        .to_owned()
}

fn mailbox_store_ref(env: &TestEnv, message_id: &str) -> RuntimeMailboxStoreRef {
    RuntimeMailboxStoreRef {
        session_path: session_path(env),
        message_id: message_id.into(),
    }
}

fn assert_receipts_accepted(env: &TestEnv, refs: &[RuntimeMailboxStoreRef]) {
    let entries = lock_session_manager(&env.session_manager).get_entries();
    for store_ref in refs {
        assert!(
            is_mailbox_store_ref_accepted(&entries, store_ref).unwrap(),
            "{store_ref:?}"
        );
    }
}

fn user_texts(session: &AgentSession) -> Vec<JsString> {
    session
        .messages()
        .iter()
        .filter_map(|message| match message {
            AgentMessage::User(user) => match &user.content {
                pi_ai::types::UserContent::Text(text) => Some(text.clone()),
                pi_ai::types::UserContent::Blocks(blocks) => Some(JsString::join(
                    blocks.iter().filter_map(|block| match block {
                        pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
                        pi_ai::types::TextOrImageContent::Image(_) => None,
                    }),
                    "\n",
                )),
            },
            _ => None,
        })
        .collect()
}

fn enqueue_stored_message(env: &TestEnv, body: &str, message_id: &str, recipient_agent: Option<&str>) -> i64 {
    enqueue_stored_message_for(env, body, message_id, recipient_agent, session_id(env))
}

fn enqueue_steering_transport(env: &TestEnv, message_id: &JsString, agent_id: &str) -> i64 {
    enqueue_runtime_mailbox_message(
        &env.control_db,
        &EnqueueRuntimeMailboxMessageInput {
            recipient_host: None,
            kind: RuntimeMailboxMessageKind::Steer,
            recipient: RuntimeMailboxAddress {
                agent_id: Some(agent_id.to_owned().into()),
                session_id: session_id(env),
            },
            sender: RuntimeMailboxAddress {
                agent_id: None,
                session_id: session_id(env),
            },
            store_ref: RuntimeMailboxStoreRef {
                message_id: message_id.to_owned(),
                session_path: session_path(env),
            },
        },
    )
    .expect("enqueue runtime steering")
}

async fn advance(millis: u64) {
    // Let spawned tasks register their timers at the current paused instant.
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_millis(millis)).await;
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
}

fn reserve_agent(store: &Arc<MultiAgentStore>, env: &TestEnv, id: &str, parent_id: Option<&str>) -> AgentSnapshot {
    reserve_typed_agent(store, env, id, (parent_id, "worker"))
}

fn reserve_typed_agent(
    store: &Arc<MultiAgentStore>,
    env: &TestEnv,
    id: &str,
    (parent_id, agent_type): (Option<&str>, &str),
) -> AgentSnapshot {
    let coordinator = create_lifecycle_coordinator(store).expect("coordinator");
    let prepared = coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: SpawnAgent {
                parent_id: Some(parent_id.unwrap_or("main").to_owned().into()),
                display_name: format!("Agent {id}").into(),
                agent_type: agent_type.into(),
                origin: None,
                cwd: env.cwd.clone().into(),
                permission: AgentPermission {
                    policy: "on-request".into(),
                    inherited_from: None,
                    narrowed: true,
                },
                network_access: None,
                model: None,
                account: None,
                slot: None,
                transcript: Some(pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata {
                    session_id: session_id(env),
                    path: Some(session_path(env)),
                    host: None,
                }),
                event_stream: None,
                worker: None,
            },
            agent_id: Some(id.to_owned().into()),
            detached: None,
            result: None,
        })
        .unwrap();
    let created = coordinator
        .commit_running_child(
            &prepared,
            &JsString::from(&session_id(env)),
            pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity(),
            None,
        )
        .expect("commit child");
    let agent = match created {
        CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, .. } => *agent,
        other => panic!("unexpected child creation: {other:?}"),
    };
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    agent
}

fn enqueue_stored_message_for(
    env: &TestEnv,
    body: &str,
    message_id: &str,
    recipient_agent: Option<&str>,
    recipient_session: JsString,
) -> i64 {
    let session_path = session_path(env);
    upsert_multi_agent_mailbox_message(
        &env.control_db,
        &session_path,
        message_id,
        &json!({
            "body": body,
            "fromAgentId": "agent_1",
            "id": message_id,
            "kind": "message",
            "status": "pending",
            "toAgentId": recipient_agent.unwrap_or("main"),
        }),
    )
    .expect("upsert mailbox message");
    enqueue_runtime_mailbox_message(
        &env.control_db,
        &EnqueueRuntimeMailboxMessageInput {
            recipient_host: None,
            kind: RuntimeMailboxMessageKind::Message,
            recipient: RuntimeMailboxAddress {
                agent_id: recipient_agent.map(JsString::from),
                session_id: recipient_session,
            },
            sender: RuntimeMailboxAddress {
                agent_id: Some("agent_1".to_owned().into()),
                session_id: "child-session".to_owned().into(),
            },
            store_ref: RuntimeMailboxStoreRef {
                message_id: message_id.to_owned().into(),
                session_path,
            },
        },
    )
    .expect("enqueue runtime message")
}

#[tokio::test(start_paused = true)]
async fn polling_silently_retries_a_contended_mailbox_claim() {
    const CHILD: &str = "PI_TEST_MAILBOX_CONTENTION_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "polling_silently_retries_a_contended_mailbox_claim",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .expect("spawn mailbox poll test");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "mailbox poll test failed: {stderr}");
        assert!(
            !stderr.contains("Failed to drain runtime coordination messages:"),
            "background contention must not report an error: {stderr}"
        );
        return;
    }

    let env = test_env(false).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    env.faux.set_responses(vec![
        faux_assistant_message("idle reply", FauxAssistantMessageOptions::default()).into(),
    ]);
    let db_path = JsString::from(&env.control_db);
    pi_coding_agent::core::session_control_db::with_control_db(&db_path, |db| {
        db.busy_timeout(Duration::ZERO)?;
        Ok(())
    })
    .expect("make the retained connection fail immediately while another writer holds the lock");
    let message_id = enqueue_stored_message(&env, "Wait for the writer", "runtime_test_locked", None);
    let writer = rusqlite::Connection::open(&env.control_db).expect("second DB connection");
    writer.execute_batch("BEGIN IMMEDIATE").expect("hold a real write lock");
    let error = env
        .session
        .drain_runtime_coordination()
        .await
        .expect_err("contended claim cannot complete");
    assert_eq!(error.message(), "database is locked");

    advance(30_000).await;
    assert!(user_texts(&env.session).is_empty());
    let pending = read_runtime_mailbox_message(&env.control_db, message_id)
        .unwrap()
        .unwrap();
    assert_eq!(pending.status, RuntimeMailboxMessageStatus::Pending);

    writer.execute_batch("ROLLBACK").expect("release the write lock");
    advance(30_000).await;
    let expected = format_runtime_mailbox_prompt(&pending, session_id(&env)).expect("expected prompt");
    assert_eq!(user_texts(&env.session), vec![expected]);
    assert!(
        read_runtime_mailbox_message(&env.control_db, message_id)
            .unwrap()
            .is_none()
    );
}

use crate::shared_scripted_registry as scripted_registry;

#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

#[path = "agent_session_runtime_mailbox/part_1.rs"]
mod part_1;

#[path = "agent_session_runtime_mailbox/dead_claim.rs"]
mod dead_claim;

#[path = "agent_session_runtime_mailbox/part_2.rs"]
mod part_2;

#[path = "agent_session_runtime_mailbox/tree_navigation.rs"]
mod tree_navigation;
