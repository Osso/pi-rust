use super::*;

#[tokio::test(start_paused = true)]
async fn cancelling_child_leaves_queued_mailbox_messages_without_starting_a_turn() {
    let env = test_env(true).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    let store = Arc::clone(env.store.as_ref().expect("store"));
    let mut child = reserve_agent(&store, &env, "agent_1", None);
    child.lifecycle = AgentLifecycle::Cancelling;
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &env.control_db,
        &RuntimeMailboxAddress {
            agent_id: Some("agent_1".into()),
            session_id: session_id(&env),
        },
        std::process::id(),
        Some(&JsString::from(&session_path(&env))),
        Default::default(),
    )
    .expect("listener");
    advance(30_000).await;
    env.faux.set_responses(vec![
        faux_assistant_message("must not run", FauxAssistantMessageOptions::default()).into(),
    ]);
    let id = enqueue_stored_message(&env, "Queued after close", "queued-after-close", Some("agent_1"));

    env.session.drain_runtime_coordination().await.expect("drain");

    assert!(user_texts(&env.session).is_empty(), "no turn for a cancelling child");
    assert!(
        read_runtime_mailbox_message(&env.control_db, id)
            .expect("queued row")
            .is_some(),
        "the message stays queued"
    );
}

/// Live 2026-12-15: steering a waiting foreman marked it completed with its reply as summary.
/// Only the parent's close_agent may finish a foreman.
#[tokio::test(start_paused = true)]
async fn steering_turn_leaves_a_foreman_running() {
    let (_env, store, _) = steer_agent_turn("foreman").await;
    let agent = store.get_agent(&JsString::from("agent_1")).expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Running);
    assert!(agent.result.is_none());
}

async fn steer_agent_turn(agent_type: &str) -> (TestEnv, Arc<MultiAgentStore>, JsString) {
    let reply = faux_assistant_message("steer done", FauxAssistantMessageOptions::default());
    steer_agent_turn_with(agent_type, vec![reply]).await
}

async fn steer_agent_turn_with(
    agent_type: &str,
    steered_replies: Vec<pi_ai::types::AssistantMessage>,
) -> (TestEnv, Arc<MultiAgentStore>, JsString) {
    let env = test_env(true).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    let store = Arc::clone(env.store.as_ref().expect("store"));
    let running = reserve_typed_agent(&store, &env, "agent_1", (None, agent_type));
    let sender = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session_id(&env),
    };
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &env.control_db,
        &sender,
        std::process::id(),
        Some(&JsString::from(&session_path(&env))),
        Default::default(),
    )
    .expect("register sender listener");
    let steered = request_agent_steering(
        &store,
        &AgentSteeringRequest {
            agent_id: running.id.clone(),
            message: "Continue verification".to_owned().into(),
            file_refs: None,
            from_user: None,
            target_checkpoint: None,
        },
        &AgentSteeringRuntimeBinding {
            actor_agent_id: None,
            control_db_path: env.control_db.clone().into(),
            session_id: session_id(&env),
        },
        None,
    )
    .expect("steering request");
    let AgentSteeringRequestResult::Ok { message, .. } = steered else {
        panic!("steering rejected: {steered:?}");
    };
    enqueue_steering_transport(&env, &message.id, "agent_1");
    let mut responses = vec![faux_assistant_message("initial reply", FauxAssistantMessageOptions::default()).into()];
    responses.extend(steered_replies.into_iter().map(Into::into));
    env.faux.set_responses(responses);

    env.session
        .prompt("hello", PromptOptions::default())
        .await
        .expect("prompt");
    (env, store, message.id)
}

#[tokio::test(start_paused = true)]
async fn steering_delivery_marks_the_store_message_and_completes_the_agent() {
    let (env, store, message_id) = steer_agent_turn("worker").await;
    let agent = settled_agent(&store).await;
    let delivered = env
        .session
        .messages()
        .into_iter()
        .filter_map(|message| match message {
            AgentMessage::User(user) => Some(user),
            _ => None,
        })
        .next_back()
        .expect("extension steering user message");
    assert_eq!(delivered.input_source, Some(pi_ai::types::InputSource::Extension));
    let delivered_text = user_texts(&env.session)
        .last()
        .expect("extension steering text")
        .to_utf8()
        .expect("steering text is UTF-8");
    assert!(delivered_text.starts_with("From:"));

    // Frozen mailbox rowids can be reused by the new terminal notification.
    // Assert the immutable store reference, not absence of a retired rowid.
    assert!(
        pi_coding_agent::core::session_control_db::get_multi_agent_mailbox_message_status(
            &env.control_db,
            session_path(&env),
            &message_id,
        )
        .expect("steering status")
        .is_none()
    );
    assert_eq!(agent.lifecycle, AgentLifecycle::Completed);
    assert_eq!(
        agent.result.as_ref().and_then(|result| result.summary.as_ref()),
        Some(&JsString::from("steer done"))
    );
    let status = store
        .list_mailbox_messages()
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.id == message_id)
        .map(|candidate| candidate.status);
    // Frozen multi-agent-store.ts:366-368 removes the steering projection on delivery.
    assert_eq!(status, None);
}

async fn settled_agent(store: &MultiAgentStore) -> pi_coding_agent::core::multi_agent_store::AgentSnapshot {
    for _ in 0..500 {
        let agent = store.get_agent(&JsString::from("agent_1")).expect("agent");
        if agent.lifecycle != AgentLifecycle::Running {
            return agent;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        // The test clock is paused; the store and the mailbox use real threads.
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    store.get_agent(&JsString::from("agent_1")).expect("agent")
}

/// A child can write its report, call a tool, and end the turn without more text.
#[tokio::test(start_paused = true)]
async fn steered_child_keeps_a_report_that_precedes_its_last_tool_call() {
    let report = vec![
        pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new("All tests pass.")),
        pi_ai::providers::faux::faux_tool_call("close_notes", Default::default(), Some("call".into())),
    ];
    let replies = vec![
        faux_assistant_message(report, FauxAssistantMessageOptions::default()),
        faux_assistant_message("", FauxAssistantMessageOptions::default()),
    ];
    let (env, store, _) = steer_agent_turn_with("worker", replies).await;
    // The mailbox poll can deliver the steering just after the prompt; that run then ends the agent.
    let agent = settled_agent(&store).await;
    drop(env);
    assert_eq!(agent.lifecycle, AgentLifecycle::Completed);
    assert_eq!(
        agent.result.and_then(|result| result.summary),
        Some("All tests pass.".into())
    );
}

#[tokio::test(start_paused = true)]
async fn selected_agent_steering_reaches_child_as_interactive_user_message() {
    let env = test_env(true).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    let store = Arc::clone(env.store.as_ref().expect("store"));
    let child = reserve_agent(&store, &env, "agent_1", None);
    let sender = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session_id(&env),
    };
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &env.control_db,
        &sender,
        std::process::id(),
        Some(&JsString::from(&session_path(&env))),
        Default::default(),
    )
    .expect("register sender listener");
    request_interactive_agent_steering(
        &store,
        &Default::default(),
        &child.id,
        &JsString::from("Also say goodbye"),
        &AgentSteeringRuntimeBinding {
            actor_agent_id: None,
            control_db_path: env.control_db.clone().into(),
            session_id: session_id(&env),
        },
    )
    .expect("interactive steering request");
    enqueue_steering_transport(&env, &JsString::from("message_1"), "agent_1");
    env.faux.set_responses(vec![
        faux_assistant_message("initial reply", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message("steer done", FauxAssistantMessageOptions::default()).into(),
    ]);

    env.session
        .prompt("hello", PromptOptions::default())
        .await
        .expect("prompt");

    let steering = env
        .session
        .messages()
        .into_iter()
        .filter_map(|message| match message {
            AgentMessage::User(user) => Some(user),
            _ => None,
        })
        .next_back()
        .expect("steering user message");
    assert_eq!(steering.input_source, Some(pi_ai::types::InputSource::Interactive));
    assert_eq!(
        user_texts(&env.session).last(),
        Some(&JsString::from("Also say goodbye"))
    );
}

#[tokio::test]
async fn failed_steering_turn_records_the_provider_error_on_the_agent() {
    let env = test_env(true).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    let store = Arc::clone(env.store.as_ref().expect("store"));
    let running = reserve_agent(&store, &env, "agent_1", None);
    let sender = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session_id(&env),
    };
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &env.control_db,
        &sender,
        std::process::id(),
        Some(&JsString::from(&session_path(&env))),
        Default::default(),
    )
    .expect("register sender listener");
    let steered = request_agent_steering(
        &store,
        &AgentSteeringRequest {
            agent_id: running.id.clone(),
            message: "Continue verification".to_owned().into(),
            file_refs: None,
            from_user: None,
            target_checkpoint: None,
        },
        &AgentSteeringRuntimeBinding {
            actor_agent_id: None,
            control_db_path: env.control_db.clone().into(),
            session_id: session_id(&env),
        },
        None,
    )
    .expect("steering request");
    let AgentSteeringRequestResult::Ok { message, .. } = steered else {
        panic!("steering rejected: {steered:?}");
    };
    enqueue_steering_transport(&env, &message.id, "agent_1");
    env.faux.set_responses(vec![
        faux_assistant_message("initial reply", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message(
            "",
            FauxAssistantMessageOptions {
                stop_reason: Some(pi_ai::types::StopReason::Error),
                error_message: Some("Invalid request: unsupported parameter".into()),
                ..Default::default()
            },
        )
        .into(),
    ]);

    env.session.prompt("hello", PromptOptions::default()).await.ok();

    let agent = store.get_agent(&JsString::from("agent_1")).expect("agent");
    assert_eq!(agent.lifecycle, AgentLifecycle::Failed);
    assert_eq!(
        agent.error.as_ref().map(|error| &error.message),
        Some(&JsString::from("Invalid request: unsupported parameter"))
    );
    assert_eq!(agent.result, None);
}

#[tokio::test(start_paused = true)]
async fn steered_parent_terminal_result_waits_for_its_active_child() {
    let parent = steer_parent_until_its_active_child_completes("worker").await;
    assert_eq!(parent.lifecycle, AgentLifecycle::Completed);
    assert_eq!(
        parent.result.as_ref().and_then(|result| result.summary.as_ref()),
        Some(&JsString::from("preserved parent result"))
    );
}

/// Live trigger: the foreman's detached job outlived the steering turn and completed later.
#[tokio::test(start_paused = true)]
async fn steered_foreman_stays_running_after_its_active_child_completes() {
    let foreman = steer_parent_until_its_active_child_completes("foreman").await;
    assert_eq!(foreman.lifecycle, AgentLifecycle::Running);
    assert!(foreman.result.is_none());
}

async fn steer_parent_until_its_active_child_completes(agent_type: &str) -> AgentSnapshot {
    let env = test_env(true).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    let store = Arc::clone(env.store.as_ref().expect("store"));
    let parent = reserve_typed_agent(&store, &env, "agent_1", (None, agent_type));
    let child = reserve_agent(&store, &env, "agent_2", Some("agent_1"));
    let sender = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session_id(&env),
    };
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &env.control_db,
        &sender,
        std::process::id(),
        Some(&JsString::from(&session_path(&env))),
        Default::default(),
    )
    .expect("register sender listener");
    let steered = request_agent_steering(
        &store,
        &AgentSteeringRequest {
            agent_id: parent.id.clone(),
            message: "Complete after child".to_owned().into(),
            file_refs: None,
            from_user: None,
            target_checkpoint: None,
        },
        &AgentSteeringRuntimeBinding {
            actor_agent_id: None,
            control_db_path: env.control_db.clone().into(),
            session_id: session_id(&env),
        },
        None,
    )
    .expect("steering request");
    let AgentSteeringRequestResult::Ok { message, .. } = steered else {
        panic!("steering rejected: {steered:?}");
    };
    enqueue_steering_transport(&env, &message.id, "agent_1");
    env.faux.set_responses(vec![
        faux_assistant_message("initial reply", FauxAssistantMessageOptions::default()).into(),
        faux_assistant_message("preserved parent result", FauxAssistantMessageOptions::default()).into(),
    ]);

    env.session
        .prompt("hello", PromptOptions::default())
        .await
        .expect("prompt");
    // The mailbox wake can own the second turn. Running alone does not prove the parent replied.
    let parent_replied = || {
        env.session.messages().iter().any(|message| {
            matches!(message, AgentMessage::Assistant(reply) if reply.content.iter().any(|part| {
                matches!(part, pi_ai::types::AssistantContent::Text(text) if text.text == "preserved parent result")
            }))
        })
    };
    for _ in 0..500 {
        if parent_replied() {
            break;
        }
        advance(10).await;
    }
    assert!(parent_replied(), "missing steering reply before child completion");
    env.session.agent().wait_for_idle().await;
    assert_eq!(
        store.get_agent(&JsString::from("agent_1")).expect("parent").lifecycle,
        AgentLifecycle::Running
    );

    let coordinator = create_lifecycle_coordinator(&store).expect("coordinator");
    let ownership = pi_coding_agent::core::session_control_db::read_multi_agent_runtime_ownership(
        &env.control_db,
        session_path(&env),
        &child.id,
    )
    .expect("ownership read")
    .expect("ownership");
    let finalized = coordinator
        .finalize_child(
            &pi_coding_agent::core::lifecycle_coordinator::FinalizeChildCommandInput {
                agent: child,
                ownership,
                error: None,
                result: Some(pi_coding_agent::core::multi_agent_store::AgentResult {
                    summary: Some("child done".to_owned().into()),
                    file_refs: None,
                    duration_ms: None,
                    tool_call_id: None,
                }),
                terminal_lifecycle: "completed".to_owned(),
            },
        )
        .expect("finalize child");
    let pi_coding_agent::core::lifecycle_coordinator::LifecycleCommandResult::Ok { agent } = finalized else {
        panic!("child finalize rejected");
    };
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    if agent_type == "foreman" {
        return store.get_agent(&parent.id).expect("parent");
    }
    settled_agent(&store).await
}

#[tokio::test(start_paused = true)]
async fn polling_delivers_an_idle_prompt_after_the_interval() {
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
    enqueue_stored_message(&env, "Idle notice", "runtime_test_idle", None);
    advance(30_000).await;
    let texts = user_texts(&env.session);
    assert_eq!(texts.len(), 1);
    assert!(texts[0].contains("Idle notice"), "prompt: {:?}", texts);
}
