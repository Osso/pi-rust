//! Stop at the point where the parent has a reopenable child but dispatch has not prompted it.
use super::*;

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
