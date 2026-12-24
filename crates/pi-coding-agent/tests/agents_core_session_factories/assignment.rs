//! Stop at the point where the parent has a reopenable child but dispatch has not prompted it.
use super::*;
use pi_agent_core::AgentToolResult;
use pi_coding_agent::bundled_extensions::agents_core::runtime::{
    MultiAgentRuntimeHandles, create_multi_agent_runtime_handles,
};

const CONTINUE: &str = "Continue the conversation from where it left off without asking the user any further questions. Resume directly from the saved session context.";

async fn prepare_child(env: &TestEnv, id: &str, task: &str, context: SpawnContext) -> AgentSnapshot {
    let factory = create_production_child_agent_session_factory(child_options(env, Arc::default(), None, None));
    let mut agent = child_agent(env, id, "Reader");
    let session = factory
        .call(child_input(env, agent.clone(), context, task))
        .await
        .unwrap();
    agent.transcript = session.transcript();
    session.dispose().await.unwrap();
    agent
}

struct ParentRecords {
    control_db: JsString,
    session_file: JsString,
}

impl pi_coding_agent::core::multi_agent_store::SessionPersistence for ParentRecords {
    fn metadata_control_db_path(&self) -> Option<JsString> {
        Some(self.control_db.clone())
    }

    fn session_file(&self) -> Option<JsString> {
        Some(self.session_file.clone())
    }
}

/// Calls `attach_session_agent` with a child session that never finishes building. Returns the
/// result and the parent's agents as another process reads them.
async fn attach_unfinished(
    env: &TestEnv,
    handles: &MultiAgentRuntimeHandles,
    session_path: JsString,
    prompt: &str,
) -> (AgentToolResult, Arc<MultiAgentStore>) {
    use pi_coding_agent::bundled_extensions::agents_core::shared::AttachedSessionFactory;
    use pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::{
        AttachSessionAgentParams, AttachSessionAgentRuntimeInput, attach_session_agent,
    };
    use pi_coding_agent::core::session_control_db as dbops;
    let session_file = lock_session_manager(&env.session_manager)
        .get_session_file()
        .cloned()
        .unwrap();
    let records = ParentRecords {
        control_db: env.control_db.clone().into(),
        session_file,
    };
    let open_store =
        || Arc::new(MultiAgentStore::from_session_manager(&records, MultiAgentStoreOptions::default()).unwrap());
    let ctx = env.session.extension_runner().create_context();
    let identity = pi_coding_agent::bundled_extensions::agents_core::lifecycle_runtime::runtime_process_identity();
    dbops::register_runtime_mailbox_listener(
        &records.control_db,
        &dbops::RuntimeMailboxAddress {
            session_id: ctx.session_manager().unwrap().get_session_id(),
            agent_id: None,
        },
        identity.pid,
        Some(&records.session_file),
        dbops::RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(dbops::serialize_process_identity(identity)),
            ..Default::default()
        },
    )
    .unwrap();
    let result = attach_session_agent(&AttachSessionAgentRuntimeInput {
        create_attached_session: Some(AttachedSessionFactory::new(|_| Box::pin(std::future::pending()))),
        ctx,
        desktop_notifier: Arc::new(pi_coding_agent::core::desktop_notification::SystemDesktopNotifier),
        dispatches: Arc::clone(&handles.dispatches),
        handles: Some(Arc::clone(&handles.sessions)),
        params: AttachSessionAgentParams {
            path: Some(session_path),
            prompt: Some(prompt.into()),
            ..Default::default()
        },
        ownerships: Arc::clone(&handles.ownerships),
        store: open_store(),
        waiting_desktop_notifications: Default::default(),
    })
    .await
    .unwrap();
    (result, open_store())
}

/// `attach_session_agent` returns while the child session is still being built; a restart ends the
/// parent process there. Returns the agent as the next process reads it.
async fn attach_until_restart(env: &TestEnv, session_path: JsString, prompt: &str) -> AgentSnapshot {
    let handles = create_multi_agent_runtime_handles();
    let (result, store) = attach_unfinished(env, &handles, session_path, prompt).await;
    let details = result.details.unwrap();
    assert_eq!(details["dispatched"], json!(true), "{details:?}");
    store
        .get_agent(details["agent"]["id"].as_string().unwrap())
        .expect("stored agent")
}

/// Maintenance, 2026-12-22: a task attached just before a restart was lost. The child was told only
/// to continue its old conversation.
#[tokio::test]
async fn a_task_attached_just_before_a_restart_reaches_the_child_once() {
    use pi_coding_agent::core::multi_agent_store::AgentLifecycle;
    let env = test_env().await;
    let finished = prepare_child(&env, "finished", "Old task.", SpawnContext::Fresh).await;
    reopen(&env, finished.clone()).await.unwrap();
    let session_path = finished.transcript.unwrap().path.unwrap();

    let attached = attach_until_restart(&env, session_path, "New task.").await;
    assert_eq!(
        attached.lifecycle,
        AgentLifecycle::Running,
        "recovery resumes only running agents"
    );
    let first = reopen(&env, attached.clone()).await.unwrap();
    assert_eq!(first, ["Old task.", "done", "New task.", "done"].map(JsString::from));
    let second = reopen(&env, attached).await.unwrap();
    assert_eq!(
        second,
        ["Old task.", "done", "New task.", "done", CONTINUE, "done"].map(JsString::from)
    );
}

/// Maintenance, 2026-12-23: a finished child that got a new task ran on at the user's default effort.
/// The provider then wrote its whole prompt cache again.
#[tokio::test]
async fn an_attached_child_keeps_the_effort_it_was_spawned_with() {
    use pi_coding_agent::bundled_extensions::agents_core::session_factories::AgentSessionChildSession;
    let create_session: TestCreateSession = Arc::new(|options| {
        Box::pin(async move {
            let created = create_agent_session(options).await.map_err(|error| error.message)?;
            Ok(Arc::new(AgentSessionChildSession::new(created.session)) as Arc<dyn UnboundChildAgentSession>)
        })
    });
    let (env, faux) = test_env_with_faux(faux(), Some(json!({"defaultThinkingLevel": "low"}))).await;
    let effort_of_next_request = || {
        let observed = Arc::new(Mutex::new(Vec::new()));
        faux.set_responses(vec![faux_text_response(Arc::clone(&observed), "done")]);
        move || observed.lock().unwrap()[0].1.clone()
    };

    let mut options = child_options(&env, Arc::default(), None, None);
    options.create_session = Arc::clone(&create_session);
    let control_db = JsString::from(&env.control_db);
    options.create_session_manager = Arc::new(move |cwd, session_dir, new_session| {
        let mut manager =
            SessionManager::create(cwd, session_dir, Some(new_session)).map_err(|error| error.message().clone())?;
        manager
            .set_metadata_control_db_path(Some(&control_db), Default::default())
            .map_err(|error| error.message().clone())?;
        Ok(manager)
    });
    let spawned = create_production_child_agent_session_factory(options)
        .call(child_input(
            &env,
            child_agent(&env, "spawned", "Reader"),
            SpawnContext::Fresh,
            "Old task.",
        ))
        .await
        .unwrap();
    let first_effort = effort_of_next_request();
    spawned.prompt("Old task.".into(), true).await.unwrap();
    assert_eq!(first_effort().as_deref(), Some("high"));
    let session_path = spawned.transcript().unwrap().path.unwrap();
    spawned.dispose().await.unwrap();

    let agent = attach_until_restart(&env, session_path.clone(), "New task.").await;
    let attached = create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
        browser_agent_config_root: None,
        agent_dir: Some(env.agent_dir.clone().into()),
        create_session,
        extension_factories: None,
        multi_agent_store: None,
        session_dir: None,
    })
    .call(AttachedSessionDispatchInput {
        recover_foreground: false,
        active_tool_call_id: None,
        agent,
        ctx: env.session.extension_runner().create_context(),
        prompt: "New task.".into(),
        signal: None,
        session_path,
    })
    .await
    .unwrap();
    let resumed_effort = effort_of_next_request();
    attached.prompt("New task.".into(), true).await.unwrap();
    assert_eq!(resumed_effort().as_deref(), Some("high"));
    attached.dispose().await.unwrap();
}

async fn reopen(env: &TestEnv, agent: AgentSnapshot) -> Result<Vec<JsString>, JsString> {
    let captured = Arc::new(Captured::default());
    let factory = create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
        browser_agent_config_root: None,
        agent_dir: Some(env.agent_dir.clone().into()),
        create_session: create_child_session(Arc::clone(&captured), "done"),
        extension_factories: None,
        multi_agent_store: None,
        session_dir: None,
    });
    let session_path = agent.transcript.as_ref().unwrap().path.clone().unwrap();
    let child = factory
        .call(AttachedSessionDispatchInput {
            recover_foreground: true,
            active_tool_call_id: None,
            agent,
            ctx: env.session.extension_runner().create_context(),
            prompt: CONTINUE.into(),
            signal: None,
            session_path,
        })
        .await?;
    child.recover_foreground(Default::default()).await?;
    child.prompt(CONTINUE.into(), true).await?;
    let texts = session_texts(&captured_session_manager(&captured));
    child.dispose().await?;
    Ok(texts)
}

#[tokio::test]
async fn sibling_recovery_restores_only_unstarted_assignments_once() {
    let env = test_env().await;
    append_user(&env.session_manager, "parent request");
    append_assistant(&env.session_manager, "parent answer");
    let fresh = prepare_child(
        &env,
        "fresh",
        "Read only: inspect sort.\nDo not edit.",
        SpawnContext::Fresh,
    )
    .await;
    let inherited = prepare_child(&env, "inherited", "Inspect labels only.", SpawnContext::Inherit).await;
    let first = reopen(&env, fresh.clone()).await.unwrap();
    assert_eq!(
        first,
        ["Read only: inspect sort.\nDo not edit.", "done"].map(JsString::from)
    );
    let other = reopen(&env, inherited).await.unwrap();
    assert_eq!(
        other,
        ["parent request", "parent answer", "Inspect labels only.", "done"].map(JsString::from)
    );
    let second = reopen(&env, fresh).await.unwrap();
    assert_eq!(
        second,
        ["Read only: inspect sort.\nDo not edit.", "done", CONTINUE, "done"].map(JsString::from)
    );
}

#[tokio::test]
async fn inherited_legacy_parent_turns_are_not_the_childs_assignment() {
    let env = test_env().await;
    append_user(&env.session_manager, "plan the whole project");
    append_assistant(&env.session_manager, "parent reply");
    let source = lock_session_manager(&env.session_manager)
        .get_session_file()
        .cloned()
        .unwrap();
    let mut fork = SessionManager::fork_from(
        &source,
        &env.cwd.clone().into(),
        Some(&env.agent_dir.clone().into()),
        None,
        None,
    )
    .unwrap();
    let mut agent = child_agent(&env, "legacy-fork", "Reader");
    agent.transcript = Some(AgentTranscriptMetadata {
        session_id: fork.get_session_id().clone(),
        path: fork.get_session_file().cloned(),
        host: None,
    });
    let failure = reopen(&env, agent.clone()).await.unwrap_err();
    assert!(failure.to_utf8_lossy().contains("missing assignment"), "{failure:?}");
    // The parent can compact after spawning, before recovery reopens either file.
    {
        let mut parent = lock_session_manager(&env.session_manager);
        let kept = parent.append_message(user_message("later parent turn".into())).unwrap();
        parent
            .append_compaction(&"parent summary".into(), &kept, 120.0, Default::default())
            .unwrap();
        *parent = SessionManager::open(&source, None, None).unwrap();
        assert_eq!(parent.build_session_context().messages.len(), 2);
    }
    let failure = reopen(&env, agent.clone()).await.unwrap_err();
    assert!(failure.to_utf8_lossy().contains("missing assignment"), "{failure:?}");
    fork.append_message(user_message("inspect names only".into())).unwrap();
    assert_eq!(
        reopen(&env, agent).await.unwrap(),
        [
            "plan the whole project",
            "parent reply",
            "inspect names only",
            CONTINUE,
            "done"
        ]
        .map(JsString::from)
    );
}

#[tokio::test]
async fn recovery_refuses_a_legacy_child_without_a_task() {
    let env = test_env().await;
    let mut manager =
        SessionManager::create(&env.cwd.clone().into(), Some(&env.agent_dir.clone().into()), None).unwrap();
    manager.persist_for_recovery().unwrap();
    let mut agent = child_agent(&env, "legacy", "Reader");
    agent.transcript = Some(AgentTranscriptMetadata {
        session_id: manager.get_session_id().clone(),
        path: manager.get_session_file().cloned(),
        host: None,
    });
    let failure = reopen(&env, agent).await.unwrap_err();
    assert!(failure.to_utf8_lossy().contains("missing assignment"), "{failure:?}");
}

/// Maintenance, 2026-12-24: the restore of a parent session with a transcript of 1 GB took 29 s. Each
/// resumed child whose assignment was compacted searched the whole parent transcript.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_compacted_child_resumes_without_a_scan_of_the_parent_transcript() {
    let env = test_env().await;
    let child = prepare_child(&env, "compacted", "Long task.", SpawnContext::Fresh).await;
    reopen(&env, child.clone()).await.unwrap();
    let child_path = child.transcript.as_ref().unwrap().path.clone().unwrap();
    compact(&mut SessionManager::open(&child_path, None, None).unwrap());
    {
        let mut parent = lock_session_manager(&env.session_manager);
        parent
            .append_message(user_message("x".repeat(16 * 1024 * 1024).into()))
            .unwrap();
        compact(&mut parent);
        let path = parent.get_session_file().cloned().unwrap();
        *parent = SessionManager::open(&path, None, None).unwrap();
    }

    let before = bytes_read_by_this_thread();
    let texts = reopen(&env, child).await.unwrap();
    let read = bytes_read_by_this_thread() - before;
    assert_eq!(texts[texts.len() - 2..], [CONTINUE, "done"].map(JsString::from));
    assert!(!texts.contains(&"Long task.".into()), "{texts:?}");
    assert!(read < 8 * 1024 * 1024, "the resume of the child read {read} bytes");
}

fn compact(manager: &mut SessionManager) {
    let kept = manager.append_message(user_message("kept".into())).unwrap();
    manager
        .append_compaction(&"summary".into(), &kept, 120.0, Default::default())
        .unwrap();
}

#[cfg(target_os = "linux")]
fn bytes_read_by_this_thread() -> u64 {
    let io = std::fs::read_to_string("/proc/thread-self/io").unwrap();
    let read = io.lines().find_map(|line| line.strip_prefix("rchar: "));
    read.unwrap().parse().unwrap()
}

/// Live 2026-12-24: a second attach of a running child gave two runs that wrote to one session.
#[tokio::test]
async fn attach_refuses_a_session_whose_run_is_still_alive() {
    let env = test_env().await;
    let child = prepare_child(&env, "child", "Old task.", SpawnContext::Fresh).await;
    let session_path = child.transcript.unwrap().path.unwrap();
    let handles = create_multi_agent_runtime_handles();
    let (first, _) = attach_unfinished(&env, &handles, session_path.clone(), "New task.").await;
    let first = first.details.unwrap();
    assert_eq!(first["dispatched"], json!(true), "{first:?}");
    let running_id = first["agent"]["id"].as_string().unwrap().to_utf8().unwrap();

    let (second, store) = attach_unfinished(&env, &handles, session_path, "Newer task.").await;

    assert_eq!(second.is_error, Some(true), "{second:?}");
    assert_eq!(second.details.as_ref().unwrap()["dispatched"], json!(false));
    let pi_ai::types::ToolResultContent::Text(text) = &second.content[0] else {
        panic!("text result: {second:?}");
    };
    let text = text.text.to_utf8().unwrap();
    assert!(text.contains(&format!("is still running as {running_id}")), "{text}");
    assert_eq!(store.list_agents().len(), 1);
}
