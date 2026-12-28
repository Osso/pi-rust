use super::*;
use pi_coding_agent::core::multi_agent_store::SteeringCheckpoint;
use pi_coding_agent::core::tool_detach_registry::ToolDetachHandle;
use pi_js_compat::callback_error::CallbackError;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

pub(super) struct RecordingDetachHandle(pub(super) Arc<AtomicUsize>);

impl ToolDetachHandle for RecordingDetachHandle {
    fn detach(&self) -> Result<bool, CallbackError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }
}

pub(super) fn reserve_running_agent(env: &TestEnv) -> Arc<MultiAgentStore> {
    let store = Arc::clone(env.store.as_ref().expect("multi-agent store"));
    reserve_agent(&store, env, "agent_1", None);
    store
}

pub(super) fn register_mailbox_listener(env: &TestEnv, agent_id: Option<JsString>) {
    let recipient = RuntimeMailboxAddress {
        agent_id,
        session_id: session_id(env),
    };
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &env.control_db,
        &recipient,
        std::process::id(),
        Some(&JsString::from(&session_path(env))),
        Default::default(),
    )
    .expect("register runtime mailbox listener");
}

fn enqueue_pending_steer(
    env: &TestEnv,
    store: &Arc<MultiAgentStore>,
    target_checkpoint: Option<SteeringCheckpoint>,
) -> i64 {
    register_mailbox_listener(env, None);
    let result = request_agent_steering(
        store,
        &AgentSteeringRequest {
            agent_id: "agent_1".into(),
            message: "Continue verification".into(),
            file_refs: None,
            from_user: None,
            target_checkpoint,
        },
        &AgentSteeringRuntimeBinding {
            actor_agent_id: None,
            control_db_path: env.control_db.clone().into(),
            session_id: session_id(env),
        },
        None,
    )
    .expect("steering request");
    let AgentSteeringRequestResult::Ok { message, .. } = result else {
        panic!("steering rejected: {result:?}");
    };
    enqueue_steering_transport(env, &message.id, "agent_1")
}

pub(super) async fn bind_target_listener(env: &TestEnv) {
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    register_mailbox_listener(env, Some("agent_1".into()));
}

async fn start_blocked_stream(
    env: &TestEnv,
) -> (
    Arc<Notify>,
    tokio::task::JoinHandle<Result<(), pi_coding_agent::core::agent_session::AgentSessionError>>,
) {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let stream_entered = Arc::clone(&entered);
    let stream_release = Arc::clone(&release);
    env.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let entered = Arc::clone(&stream_entered);
            let release = Arc::clone(&stream_release);
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                Ok(faux_assistant_message(
                    "initial reply",
                    FauxAssistantMessageOptions::default(),
                ))
            })
        })),
        faux_assistant_message("steered reply", FauxAssistantMessageOptions::default()).into(),
    ]);
    let session = env.session.clone();
    let task = tokio::spawn(async move { session.prompt("start", PromptOptions::default()).await });
    entered.notified().await;
    assert!(env.session.is_streaming());
    (release, task)
}

#[tokio::test(start_paused = true)]
async fn pending_steer_detaches_running_tools_without_delivering_before_a_checkpoint() {
    let env = test_env(true).await;
    bind_target_listener(&env).await;
    let store = reserve_running_agent(&env);
    let (release, prompt_task) = start_blocked_stream(&env).await;
    let registry = env
        .session
        .extension_runner()
        .create_context()
        .tool_detach_registry()
        .expect("registry lookup")
        .expect("session tool-detach registry");
    let detach_count = Arc::new(AtomicUsize::new(0));
    let _subscription = registry.register(Arc::new(RecordingDetachHandle(Arc::clone(&detach_count))));
    let mailbox_id = enqueue_pending_steer(&env, &store, None);

    env.session.drain_runtime_coordination().await.expect("streaming drain");

    assert!(detach_count.load(Ordering::SeqCst) > 0);
    assert!(env.session.is_streaming());
    assert_eq!(user_texts(&env.session), vec![JsString::from("start")]);
    assert_eq!(
        read_runtime_mailbox_message(&env.control_db, mailbox_id)
            .expect("read pending steer")
            .expect("steer remains pending")
            .status,
        RuntimeMailboxMessageStatus::Pending
    );

    release.notify_one();
    prompt_task.await.expect("prompt task").expect("prompt completes");
}

#[tokio::test(start_paused = true)]
async fn when_waiting_steer_does_not_detach_tools_during_streaming() {
    let env = test_env(true).await;
    bind_target_listener(&env).await;
    let store = reserve_running_agent(&env);
    let (release, prompt_task) = start_blocked_stream(&env).await;
    let registry = env
        .session
        .extension_runner()
        .create_context()
        .tool_detach_registry()
        .expect("registry lookup")
        .expect("session tool-detach registry");
    let detach_count = Arc::new(AtomicUsize::new(0));
    let _subscription = registry.register(Arc::new(RecordingDetachHandle(Arc::clone(&detach_count))));
    let mailbox_id = enqueue_pending_steer(&env, &store, Some(SteeringCheckpoint::WhenWaiting));

    env.session.drain_runtime_coordination().await.expect("streaming drain");

    assert_eq!(detach_count.load(Ordering::SeqCst), 0);
    assert!(env.session.is_streaming());
    assert_eq!(user_texts(&env.session), vec![JsString::from("start")]);
    assert_eq!(
        read_runtime_mailbox_message(&env.control_db, mailbox_id)
            .expect("read pending steer")
            .expect("steer remains pending")
            .status,
        RuntimeMailboxMessageStatus::Pending
    );

    release.notify_one();
    prompt_task.await.expect("prompt task").expect("prompt completes");
}

/// Maintenance, 2026-12-28: mail, a job end and a due schedule waited 7 minutes behind one long tool call.
#[tokio::test(start_paused = true)]
async fn ordinary_mail_detaches_only_tools_that_run_for_a_minute() {
    let env = test_env(true).await;
    bind_target_listener(&env).await;
    let _store = reserve_running_agent(&env);
    let (release, prompt_task) = start_blocked_stream(&env).await;
    let registry = env
        .session
        .extension_runner()
        .create_context()
        .tool_detach_registry()
        .expect("registry lookup")
        .expect("session tool-detach registry");
    let long = Arc::new(AtomicUsize::new(0));
    let _long = registry.register(Arc::new(RecordingDetachHandle(Arc::clone(&long))));
    enqueue_stored_message(&env, "Priority mail", "mail_1", Some("agent_1"));

    env.session.drain_runtime_coordination().await.expect("early drain");
    assert_eq!(long.load(Ordering::SeqCst), 0, "a short call keeps its turn");

    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    let short = Arc::new(AtomicUsize::new(0));
    let _short = registry.register(Arc::new(RecordingDetachHandle(Arc::clone(&short))));
    env.session.drain_runtime_coordination().await.expect("late drain");
    assert!(long.load(Ordering::SeqCst) > 0);
    assert_eq!(short.load(Ordering::SeqCst), 0);

    release.notify_one();
    prompt_task.await.expect("prompt task").expect("prompt completes");
}

#[tokio::test(start_paused = true)]
async fn a_finished_job_detaches_a_long_tool_but_internal_system_mail_does_not() {
    let env = test_env(true).await;
    bind_target_listener(&env).await;
    let _store = reserve_running_agent(&env);
    let (release, prompt_task) = start_blocked_stream(&env).await;
    let registry = env
        .session
        .extension_runner()
        .create_context()
        .tool_detach_registry()
        .expect("registry lookup")
        .expect("session tool-detach registry");
    let detached = Arc::new(AtomicUsize::new(0));
    let _tool = registry.register(Arc::new(RecordingDetachHandle(Arc::clone(&detached))));
    tokio::time::advance(std::time::Duration::from_secs(60)).await;

    enqueue_system_message(&env, "internal-1");
    env.session.drain_runtime_coordination().await.expect("internal mail");
    assert_eq!(detached.load(Ordering::SeqCst), 0);

    enqueue_system_message(&env, "terminal:pyrun_1:2:detached_job_completed");
    env.session.drain_runtime_coordination().await.expect("job end");
    assert!(detached.load(Ordering::SeqCst) > 0);

    release.notify_one();
    prompt_task.await.expect("prompt task").expect("prompt completes");
}

fn enqueue_system_message(env: &TestEnv, message_id: &str) {
    let address = |agent_id: &str| RuntimeMailboxAddress {
        agent_id: Some(agent_id.into()),
        session_id: session_id(env),
    };
    upsert_multi_agent_mailbox_message(
        &env.control_db,
        session_path(env),
        message_id,
        &json!({
            "body": "Background job pyrun_1 finished (completed).", "fromAgentId": "pyrun_1", "id": message_id,
            "kind": "system", "status": "pending", "toAgentId": "agent_1",
        }),
    )
    .expect("store system message");
    enqueue_runtime_mailbox_message(
        &env.control_db,
        &EnqueueRuntimeMailboxMessageInput {
            recipient_host: None,
            kind: RuntimeMailboxMessageKind::System,
            recipient: address("agent_1"),
            sender: address("pyrun_1"),
            store_ref: RuntimeMailboxStoreRef {
                message_id: message_id.into(),
                session_path: session_path(env),
            },
        },
    )
    .expect("enqueue system message");
}
