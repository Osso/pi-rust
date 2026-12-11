//! Incident 2026-12-11 (aso session 01a2620a): main changed its working directory while its child
//! ran a nested explore consultation. The relocation shut the runtime down with reason `Resume`
//! and then recovered agents in the same process. The consultation kept a live owner row of the
//! child's session, so recovery found it held, never dispatched it, and the child waited forever.

use super::question_reopen::register_parent_listener;
use super::*;
use pi_coding_agent::bundled_extensions::agents_core::shared::AttachedSessionFactory;
use pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::{RecoverAgentsInput, recover_agents};
use pi_coding_agent::core::extensions::emit_session_shutdown_event;
use pi_coding_agent::core::extensions::types::{SessionShutdownEvent, SessionShutdownReason};

/// Main's runtime with agents-core loaded, as the session that relocates.
async fn main_runtime(test: &TestDir, store: &Arc<MultiAgentStore>) -> (ExtensionRunner, ExtensionContext) {
    let options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(store)),
        runtime_handles: Some(create_multi_agent_runtime_handles()),
        ..Default::default()
    };
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result = multi_agent_extension(pi, &options);
            Box::pin(async move { result })
        }),
        &test.cwd.as_str().into(),
        Arc::new(EventBusController::new()),
        create_extension_runtime(),
        &"<first-party:agents-core>".into(),
    )
    .await
    .unwrap();
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session"),
    ));
    let store = Some(Arc::clone(store));
    test_context_with_extensions(test, session_manager, None, None, false, vec![extension], store).await
}

/// Main owns its child; the child's session owns the nested consultation. Both owner rows carry
/// this live process identity, as in the incident.
fn set_owner(test: &TestDir, agent_id: &str, owner_session_id: &JsString, owner_agent_id: Option<&str>) {
    let db = pi_coding_agent::core::sqlite::create_sqlite_database(&test.control_db_path).unwrap();
    db.execute(
        "UPDATE multi_agent_runtime_owners SET owner_session_id = ?, owner_agent_id = ? WHERE agent_id = ?",
        rusqlite::params![owner_session_id, owner_agent_id, agent_id],
    )
    .unwrap();
}

async fn emit_relocation_shutdown(runner: &ExtensionRunner) {
    let event = SessionShutdownEvent {
        reason: SessionShutdownReason::Resume,
        target_session_file: None,
        close_transcript: None,
    };
    assert!(emit_session_shutdown_event(runner, event).await);
}

fn recover_in_same_process(
    store: &Arc<MultiAgentStore>,
    ctx: &ExtensionContext,
) -> pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles {
    let handles = create_multi_agent_runtime_handles();
    recover_agents(&RecoverAgentsInput {
        create_attached_session: Some(AttachedSessionFactory::new(|_input| {
            let session = FakeSession::new("recovered", None);
            Box::pin(async { Ok(Arc::new(session) as Arc<dyn ChildAgentSession>) })
        })),
        ctx: ctx.clone(),
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        store: Arc::clone(store),
        waiting_desktop_notifications: Default::default(),
    })
    .unwrap();
    handles
}

async fn settled(
    handles: &pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    agent_id: &str,
) -> AgentLifecycle {
    let dispatch = handles
        .dispatches
        .lock()
        .unwrap()
        .get(&JsString::from(agent_id))
        .cloned();
    let dispatch = dispatch.unwrap_or_else(|| panic!("recovery dispatches {agent_id} again"));
    tokio::time::timeout(std::time::Duration::from_secs(5), dispatch)
        .await
        .unwrap_or_else(|_| panic!("{agent_id} settles"))
        .unwrap()
        .lifecycle
}

#[tokio::test]
async fn relocation_recovers_a_nested_consultation_owned_by_the_child_session() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child_named(&store, &test, "worker", "worker-session", "Worker");
    seed_consultation(&store, &test, "consultation", "consultation-session", "worker".into());
    let (runner, ctx) = main_runtime(&test, &store).await;
    let main_session = ctx.session_manager().unwrap().get_session_id();
    register_parent_listener(&test, &ctx);
    set_owner(&test, "worker", &main_session, None);
    set_owner(&test, "consultation", &"worker-session".into(), Some("worker"));

    emit_relocation_shutdown(&runner).await;
    let handles = recover_in_same_process(&store, &ctx);

    assert_eq!(settled(&handles, "consultation").await, AgentLifecycle::Completed);
    assert_eq!(settled(&handles, "worker").await, AgentLifecycle::Completed);
}
