use super::*;

/// A saved session name predates display-name validation: attach shows its control characters
/// as spaces, while an explicit `displayName` with control characters is refused.
#[tokio::test]
async fn attach_blanks_control_characters_in_a_saved_session_name() {
    use pi_coding_agent::bundled_extensions::agents_core::runtime::{
        MultiAgentExtensionOptions, create_multi_agent_pi_request_handler,
    };
    let env = test_env_with_settings(Some(json!({"approvalPolicy":"never"}))).await;
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    lock_session_manager(&env.session_manager)
        .persist_for_recovery()
        .unwrap();
    store.set_persistence_session_manager(Some(&*lock_session_manager(&env.session_manager)));
    let mut target = SessionManager::create(&env.cwd.clone().into(), None, None).unwrap();
    target
        .set_metadata_control_db_path(Some(&env.control_db.clone().into()), Default::default())
        .unwrap();
    target.persist_for_recovery().unwrap();
    target
        .set_session_name(Some(&"evil\u{1b}]2;X\u{7}tail".into()), None)
        .unwrap();
    let path = target.get_session_file().cloned().unwrap();
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    });
    let ctx = env.session.extension_runner().create_context();
    let before = store.list_agents().len();
    let refused = handler
        .handle(
            &json!({"method":"agents.attachSession","params":{"path":path,"displayName":"bad\nname"}}),
            &ctx,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(refused["agent"]["id"], json!("attach_session_agent"), "{refused:?}");
    assert_eq!(refused["dispatched"], json!(false));
    assert_eq!(store.list_agents().len(), before);

    let refused_type = handler
        .handle(
            &json!({"method":"agents.attachSession","params":{"path":path,"agentType":"kind\u{1b}]2;Y\u{7}"}}),
            &ctx,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        refused_type["agent"]["id"],
        json!("attach_session_agent"),
        "{refused_type:?}"
    );
    assert_eq!(refused_type["dispatched"], json!(false));
    assert_eq!(store.list_agents().len(), before);

    let details = handler
        .handle(
            &json!({"method":"agents.attachSession","params":{"path":path}}),
            &ctx,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(details["agent"]["displayName"], json!("evil ]2;X tail"));
}

/// A real `AgentSession` wrapped by the adapter behaves like a child session.
#[tokio::test]
async fn agent_session_child_adapter_forwards_prompt_and_transcript_state() {
    let env = test_env().await;
    let adapter = AgentSessionChildSession::new(env.session.clone());
    assert!(adapter.transcript().is_none());
    let adapter_session_id = adapter
        .session_manager()
        .lock()
        .expect("manager")
        .get_session_id()
        .to_owned();
    let env_session_id = lock_session_manager(&env.session_manager).get_session_id().to_owned();
    assert_eq!(adapter_session_id, env_session_id);
    adapter.bind_extensions().await.expect("bind extensions");
}
