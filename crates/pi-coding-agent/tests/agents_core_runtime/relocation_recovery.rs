//! Incident 2026-12-11 (aso session 01a2620a): main changed its working directory while its child
//! ran a nested explore consultation. The relocation shut the runtime down with reason `Resume`
//! and then recovered agents in the same process. The consultation kept a live owner row of the
//! child's session, so recovery found it held, never dispatched it, and the child waited forever.

use super::question_reopen::register_parent_listener;
use super::*;
use pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles;
use pi_coding_agent::bundled_extensions::agents_core::shared::AttachedSessionFactory;
use pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::{RecoverAgentsInput, recover_agents};
use pi_coding_agent::core::extensions::emit_session_shutdown_event;
use pi_coding_agent::core::extensions::types::{SessionShutdownEvent, SessionShutdownReason};

/// Main's runtime with agents-core loaded, as the session that relocates.
async fn main_runtime_with_handles(
    test: &TestDir,
    store: &Arc<MultiAgentStore>,
    handles: MultiAgentRuntimeHandles,
    session_manager: SharedSessionManager,
) -> (ExtensionRunner, ExtensionContext) {
    let options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(store)),
        runtime_handles: Some(handles),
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

fn recover_with_handles(
    store: &Arc<MultiAgentStore>,
    ctx: &ExtensionContext,
    handles: &MultiAgentRuntimeHandles,
    factory: AttachedSessionFactory,
) {
    recover_agents(&RecoverAgentsInput {
        create_attached_session: Some(factory),
        ctx: ctx.clone(),
        desktop_notifier: Arc::new(RecordingNotifier::default()),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        ownerships: Arc::clone(&handles.ownerships),
        store: Arc::clone(store),
        waiting_desktop_notifications: Default::default(),
    })
    .unwrap();
}

fn settled(handles: &MultiAgentRuntimeHandles, agent_id: &str) -> impl Future<Output = AgentLifecycle> {
    let dispatch = handles
        .dispatches
        .lock()
        .unwrap()
        .get(&JsString::from(agent_id))
        .cloned();
    let dispatch = dispatch.unwrap_or_else(|| panic!("recovery dispatches {agent_id} again"));
    let agent_id = agent_id.to_owned();
    async move {
        tokio::time::timeout(std::time::Duration::from_secs(5), dispatch)
            .await
            .unwrap_or_else(|_| panic!("{agent_id} settles"))
            .unwrap()
            .lifecycle
    }
}

#[tokio::test]
async fn relocation_recovers_a_nested_consultation_owned_by_the_child_session() {
    let mut test = test_dir();
    let agent_dir = JsString::from(test._dir.path().display().to_string());
    let cwd = JsString::from(&test.cwd);
    let dir = pi_coding_agent::core::session_manager::get_default_session_dir(&cwd, Some(&agent_dir)).unwrap();
    let mut manager = SessionManager::create(&cwd, Some(&dir), None).unwrap();
    manager
        .set_metadata_control_db_path(Some(&test.control_db_path.clone().into()), Default::default())
        .unwrap();
    test.session_path = manager.get_session_file().unwrap().clone();
    test.session_id = manager.get_session_id().clone();
    let manager = Arc::new(Mutex::new(manager));
    let store = store_with_persistence(&test);
    seed_child_named(&store, &test, "worker", "worker-session", "Worker");
    seed_consultation(&store, &test, "consultation", "consultation-session", "worker".into());
    let (runner, ctx) = main_runtime_with_handles(
        &test,
        &store,
        create_multi_agent_runtime_handles(),
        Arc::clone(&manager),
    )
    .await;
    let main_session = ctx.session_manager().unwrap().get_session_id();
    register_parent_listener(&test, &ctx);
    set_owner(&test, "worker", &main_session, None);
    set_owner(&test, "consultation", &"worker-session".into(), Some("worker"));

    manager.lock().unwrap().relocate(&agent_dir, Some(&agent_dir)).unwrap();
    let moved = ctx.session_manager().unwrap().get_session_file().unwrap();
    assert_ne!(moved, test.session_path);
    emit_relocation_shutdown(&runner).await;
    test.session_path = moved;
    let store = store_with_persistence(&test);
    store.restore_from_session_manager(&*manager.lock().unwrap()).unwrap();
    let handles = create_multi_agent_runtime_handles();
    let factory = AttachedSessionFactory::new(|_input| {
        let session = FakeSession::new("recovered", None);
        Box::pin(async { Ok(Arc::new(session) as Arc<dyn ChildAgentSession>) })
    });
    recover_with_handles(&store, &ctx, &handles, factory);

    assert_eq!(settled(&handles, "consultation").await, AgentLifecycle::Completed);
    assert_eq!(settled(&handles, "worker").await, AgentLifecycle::Completed);
}

/// The first attached session of a relocation: its prompt ends only on abort, and its cleanup
/// then waits for `release_cleanup`.
#[derive(Default)]
struct SlowCleanupSession {
    prompting: tokio::sync::Notify,
    aborted: tokio::sync::Notify,
    release_cleanup: Arc<tokio::sync::Notify>,
}

struct SlowCleanupChild(Arc<SlowCleanupSession>);

impl ChildAgentSession for SlowCleanupChild {
    fn abort(&self) {
        self.0.aborted.notify_one();
    }

    fn dispose(&self) -> pi_coding_agent::core::extensions::types::BoxFuture<'static, Result<(), JsString>> {
        let release = Arc::clone(&self.0.release_cleanup);
        Box::pin(async move {
            release.notified().await;
            Ok(())
        })
    }

    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        Vec::new()
    }

    fn prompt(
        &self,
        _text: JsString,
        _expand_prompt_templates: bool,
    ) -> pi_coding_agent::core::extensions::types::BoxFuture<'static, Result<(), JsString>> {
        let state = Arc::clone(&self.0);
        Box::pin(async move {
            state.prompting.notify_one();
            state.aborted.notified().await;
            Ok(())
        })
    }

    fn transcript(&self) -> Option<pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata> {
        FakeSession::new("", Some("worker-session")).transcript
    }
}

#[tokio::test]
async fn relocation_ends_the_old_dispatch_before_recovery_replaces_it() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child_named(&store, &test, "worker", "worker-session", "Worker");
    let handles = create_multi_agent_runtime_handles();
    let manager = SessionManager::open(&test.session_path, None, Some(&test.cwd.clone().into())).unwrap();
    let (runner, ctx) = main_runtime_with_handles(&test, &store, handles.clone(), Arc::new(Mutex::new(manager))).await;
    register_parent_listener(&test, &ctx);
    set_owner(&test, "worker", &ctx.session_manager().unwrap().get_session_id(), None);

    let old = Arc::new(SlowCleanupSession::default());
    let replacement_prompting = Arc::new(tokio::sync::Notify::new());
    let replacement_release = Arc::new(tokio::sync::Notify::new());
    let mut replacement = FakeSession::new("replacement report", Some("worker-session"));
    replacement.prompt_gate = Some(Arc::clone(&replacement_release));
    replacement.on_prompt = Some(Arc::new({
        let prompting = Arc::clone(&replacement_prompting);
        move || prompting.notify_one()
    }));
    let replacement: Arc<dyn ChildAgentSession> = Arc::new(replacement);
    let attached = Mutex::new(std::collections::VecDeque::from([
        Arc::new(SlowCleanupChild(Arc::clone(&old))) as Arc<dyn ChildAgentSession>,
        Arc::clone(&replacement),
    ]));
    let factory = AttachedSessionFactory::new(move |_input| {
        let session = attached.lock().unwrap().pop_front().expect("one session per recovery");
        Box::pin(async move { Ok(session) })
    });
    let wait = std::time::Duration::from_secs(5);

    recover_with_handles(&store, &ctx, &handles, factory.clone());
    let old_dispatch = handles.dispatches.lock().unwrap()[&JsString::from("worker")].clone();
    tokio::time::timeout(wait, old.prompting.notified())
        .await
        .expect("old dispatch is active");

    let shutdown = emit_relocation_shutdown(&runner);
    tokio::pin!(shutdown);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut shutdown)
            .await
            .is_err(),
        "shutdown returned while the aborted dispatch was still cleaning up"
    );
    old.release_cleanup.notify_one();
    tokio::time::timeout(wait, shutdown).await.expect("shutdown completes");
    assert!(old_dispatch.peek().is_some(), "old dispatch ends before recovery");

    recover_with_handles(&store, &ctx, &handles, factory);
    tokio::time::timeout(wait, replacement_prompting.notified())
        .await
        .expect("replacement is dispatched");
    let registered = handles.sessions.lock().unwrap()[&JsString::from("worker")].clone();
    assert!(
        Arc::ptr_eq(&registered, &replacement),
        "replacement keeps its session handle"
    );
    let replacement_dispatch = settled(&handles, "worker");
    replacement_release.notify_one();
    assert_eq!(replacement_dispatch.await, AgentLifecycle::Completed);
}
