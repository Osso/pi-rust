use super::*;

#[test]
fn atomically_creates_a_running_child_with_runtime_ownership() {
    let (_directory, db) = temp_db();
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let (agent, ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    assert_eq!(agent.id, "agent-child");
    assert_eq!(agent.lifecycle, AgentLifecycle::Running);
    assert_eq!(agent.parent_id.as_ref(), Some(&JsString::from("main")));
    assert_eq!(agent.revision, 1);
    assert_eq!(ownership.agent_id, "agent-child");
    assert_eq!(
        ownership.owner,
        pi_coding_agent::core::session_control_db::MultiAgentRuntimeOwner {
            session_id: Some("supervisor-session".into()),
            agent_id: None,
        }
    );
    let state = read_multi_agent_state(&db, SESSION_PATH)
        .expect("state")
        .expect("persisted");
    assert_eq!(state.agents.len(), 1);
    let read = read_multi_agent_runtime_ownership(&db, SESSION_PATH, &JsString::from("agent-child"))
        .expect("ownership")
        .expect("row");
    assert_eq!(read.agent_id, ownership.agent_id);
}

#[test]
fn acquires_attached_runtime_ownership_and_advances_revision() {
    let (_directory, db) = temp_db();
    let agent = pi_coding_agent::core::multi_agent_store::AgentSnapshot {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id: "attached-1".into(),
        parent_id: None,
        display_name: "Attached".into(),
        agent_type: "resumed-session".into(),
        origin: Some(pi_coding_agent::core::multi_agent_store::AgentOrigin::Attached),
        lifecycle: AgentLifecycle::Running,
        revision: 4,
        created_at: "2026-07-11T19:00:00.000Z".into(),
        updated_at: "2026-07-11T19:00:00.000Z".into(),
        cwd: "/tmp/worktree".into(),
        worktree: None,
        model: None,
        account: None,
        permission: AgentPermission {
            policy: "on-request".into(),
            inherited_from: None,
            narrowed: true,
        },
        network_access: None,
        slot: None,
        transcript: None,
        event_stream: None,
        worker: None,
        detached: None,
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: pi_js_compat::js_json::JsObject::new(),
    };
    pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent(
        &db,
        SESSION_PATH,
        &JsString::from("attached-1"),
        &js_json::to_value(&agent).expect("agent"),
    )
    .expect("bootstrap");
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let result = coordinator
        .acquire_attached_runtime(&agent, &JsString::from("supervisor-session"))
        .expect("acquire");
    let pi_coding_agent::core::session_control_db::AcquireAttachedRuntimeOwnershipResult::Ok { agent, ownership } =
        result
    else {
        panic!("expected acquire ok");
    };
    assert_eq!(agent.revision, 5);
    assert_eq!(agent.lifecycle, AgentLifecycle::Running);
    assert_eq!(ownership.process_identity, Some(current_identity()));

    let mismatch = coordinator
        .acquire_attached_runtime(&agent, &JsString::from("other-session"))
        .expect("acquire");
    assert!(matches!(
        mismatch,
        pi_coding_agent::core::session_control_db::AcquireAttachedRuntimeOwnershipResult::Err {
            error: pi_coding_agent::core::session_control_db::AcquireAttachedError::MutationMismatch
        }
    ));
}

#[test]
fn rejects_ownership_takeover_while_the_exact_owner_process_is_alive() {
    let (_directory, db) = temp_db();
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let (agent, _ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    let forced = force_runtime_ownership(
        &db,
        SESSION_PATH,
        &agent.id,
        &MultiAgentRuntimeOwnerIdentity {
            session_id: "supervisor-2".into(),
            agent_id: None,
        },
        &current_identity(),
    );
    assert!(!forced, "expected ownership_held");
}

#[test]
fn rejects_another_agents_ownership_token_under_the_same_supervisor() {
    let (_directory, db) = temp_db();
    let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = next;
    let coordinator = create_coordinator_with(&db, SESSION_PATH, move || {
        let value = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        pi_js_compat::js_format!("agent-{}", value)
    });
    let (first_agent, first_ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    let (second_agent, _second_ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    let result = coordinator
        .request_cancellation(&owned(&second_agent, &first_ownership))
        .expect("cancel");
    assert!(matches!(
        result,
        LifecycleCommandResult::Err {
            error: pi_coding_agent::core::session_control_db::LifecycleCommandError::MutationMismatch
        }
    ));
    let read = read_multi_agent_agent(&db, SESSION_PATH, &second_agent.id)
        .expect("read")
        .expect("agent");
    assert_eq!(read.lifecycle, AgentLifecycle::Running);
    assert_eq!(read.revision, 1);
    assert_eq!(first_agent.revision, 1);
}

#[test]
fn rejects_finalization_from_a_different_current_process() {
    let (_directory, db) = temp_db();
    let owner = create_coordinator(&db, SESSION_PATH);
    let (agent, ownership) = expect_created(create_running_child(&owner, child_input(None)));
    let foreign = LifecycleCoordinator::new(LifecycleCoordinatorOptions {
        control_db_path: db.clone().into(),
        create_agent_id: Arc::new(|| Ok("unused".into())),
        // Frozen session-control-db.ts:2331 filters transport against Date.now().
        now: Arc::new(pi_coding_agent::utils::iso_time::now_iso_string),
        process_identity: test_process_identity("foreign-runtime"),
        session_path: SESSION_PATH.into(),
    });
    let result = foreign
        .finalize_child(&FinalizeChildCommandInput {
            agent: agent.clone(),
            ownership,
            error: None,
            result: None,
            terminal_lifecycle: "completed".into(),
        })
        .expect("finalize");
    assert!(matches!(
        result,
        LifecycleCommandResult::Err {
            error: pi_coding_agent::core::session_control_db::LifecycleCommandError::MutationMismatch
        }
    ));
    let read = read_multi_agent_agent(&db, SESSION_PATH, &agent.id)
        .expect("read")
        .expect("agent");
    assert_eq!(read.lifecycle, AgentLifecycle::Running);
    assert_eq!(read.revision, 1);
}

#[test]
fn requires_cancelling_before_abort_acknowledgement() {
    let (_directory, db) = temp_db();
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let (agent, ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    let cancelling = coordinator
        .request_cancellation(&owned(&agent, &ownership))
        .expect("cancel");
    let LifecycleCommandResult::Ok {
        agent: cancelling_agent,
    } = cancelling
    else {
        panic!("expected cancelling");
    };
    assert_eq!(cancelling_agent.lifecycle, AgentLifecycle::Cancelling);
    assert_eq!(cancelling_agent.revision, 2);

    let aborted = coordinator
        .acknowledge_cancellation(&owned(&cancelling_agent, &ownership))
        .expect("abort");
    let LifecycleCommandResult::Ok { agent: aborted_agent } = aborted else {
        panic!("expected aborted");
    };
    assert_eq!(aborted_agent.lifecycle, AgentLifecycle::Aborted);
    assert_eq!(aborted_agent.revision, 3);

    let mut wrong = ownership;
    wrong.process_identity = Some(test_process_identity("wrong-owner"));
    let duplicate = coordinator
        .acknowledge_cancellation(&owned(&cancelling_agent, &wrong))
        .expect("abort");
    assert!(matches!(
        duplicate,
        LifecycleCommandResult::Err {
            error: pi_coding_agent::core::session_control_db::LifecycleCommandError::MutationMismatch
        }
    ));
}

#[tokio::test]
async fn cancelling_tree_suppresses_detached_descendants_but_not_root() {
    use pi_coding_agent::bundled_extensions::agents_core::control_runtime::{
        CancelReservedAgentResult, cancel_owned_agent_runtime,
    };
    use pi_coding_agent::bundled_extensions::agents_core::runtime::create_multi_agent_runtime_handles;
    use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions, SessionPersistence};

    struct Persistence(String);
    impl SessionPersistence for Persistence {
        fn metadata_control_db_path(&self) -> Option<JsString> {
            Some(self.0.as_str().into())
        }
        fn session_file(&self) -> Option<JsString> {
            Some(SESSION_PATH.into())
        }
    }
    let (_directory, db) = temp_db();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    store.set_persistence_session_manager(Some(&Persistence(db.clone())));
    let root_coordinator = create_coordinator_with(&db, SESSION_PATH, || "root".into());
    let child_coordinator = create_coordinator_with(&db, SESSION_PATH, || "descendant".into());
    let mut root = child_input(None);
    root.agent_type = "background".into();
    root.worker =
        Some(js_json::from_value(&pi_js_compat::js_json!({"adapter":"runtime","handleId":"runtime-job"})).unwrap());
    let prepared = root_coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: root,
            agent_id: None,
            detached: Some(true),
            result: Some(AgentResult {
                summary: None,
                file_refs: Some(vec![
                    js_json::from_value(&pi_js_compat::js_json!({"path":"/tmp/output","label":"Bash output"})).unwrap(),
                ]),
                duration_ms: None,
                tool_call_id: None,
            }),
        })
        .unwrap();
    let (root, _) = expect_created(
        root_coordinator
            .commit_running_child(&prepared, &"supervisor-session".into(), &current_identity(), None)
            .unwrap(),
    );
    let mut child = child_input(Some(&root.id));
    child.agent_type = root.agent_type.clone();
    child.worker = root.worker.clone();
    let prepared = child_coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: child,
            agent_id: None,
            detached: Some(true),
            result: root.result.clone(),
        })
        .unwrap();
    let (child, _) = expect_created(
        child_coordinator
            .commit_running_child(&prepared, &"supervisor-session".into(), &current_identity(), None)
            .unwrap(),
    );
    store.publish_lifecycle_coordinator_snapshot(&root).unwrap();
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
    let cancelled = cancel_owned_agent_runtime(
        &store,
        &create_multi_agent_runtime_handles(),
        &root.id,
        &"owner-session".into(),
        None,
    )
    .await
    .unwrap();
    assert!(matches!(cancelled, CancelReservedAgentResult::Ok { .. }));
    let persisted_child = read_multi_agent_agent(&db, SESSION_PATH, &child.id).unwrap().unwrap();
    assert_eq!(
        persisted_child.extra.get("suppressTerminalNotification"),
        Some(&pi_js_compat::js_json!(true))
    );
    let persisted_root = read_multi_agent_agent(&db, SESSION_PATH, &root.id).unwrap().unwrap();
    assert!(!persisted_root.extra.contains_key("suppressTerminalNotification"));
    assert_eq!(list_runtime_mailbox_messages(&db).unwrap().len(), 2);
}

#[test]
fn requests_detached_cancellation_and_enqueues_the_runner_command() {
    let (_directory, db) = temp_db();
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let (agent, ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    let result = coordinator
        .request_detached_cancellation(&DetachedCancellationCommandInput {
            agent: agent.clone(),
            ownership,
            output_label: "Bash output".into(),
            reason: Some("user requested".into()),
            suppress_terminal_notification: None,
        })
        .expect("cancel");
    let LifecycleCommandResult::Ok { agent: cancelling } = result else {
        panic!("expected cancelling");
    };
    assert_eq!(cancelling.lifecycle, AgentLifecycle::Cancelling);
    assert_eq!(cancelling.revision, 2);

    let messages = list_runtime_mailbox_messages(&db).expect("messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].kind,
        pi_coding_agent::core::session_control_db::RuntimeMailboxMessageKind::System
    );
    assert_eq!(messages[0].recipient.agent_id.as_ref(), Some(&agent.id));
    assert_eq!(messages[0].recipient.session_id, "supervisor-session");
    assert_eq!(
        messages[0].status,
        pi_coding_agent::core::session_control_db::RuntimeMailboxMessageStatus::Pending
    );
    let body = js_json::parse_lossless(&messages[0].body).expect("body");
    assert_eq!(body["command"], pi_js_compat::js_json!("cancel"));
    assert_eq!(body["identity"]["jobId"], pi_js_compat::js_json!(agent.id));
    assert_eq!(body["identity"]["outputLabel"], pi_js_compat::js_json!("Bash output"));
    assert_eq!(
        body["identity"]["owner"]["sessionId"],
        pi_js_compat::js_json!("supervisor-session")
    );
}

#[test]
fn rolls_back_detached_cancellation_when_mailbox_insertion_fails() {
    let (_directory, db) = temp_db();
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let (agent, ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    let connection = pi_coding_agent::core::sqlite::create_sqlite_database(&db).expect("open");
    connection
        .execute_batch(
            "CREATE TRIGGER reject_detached_control BEFORE INSERT ON multi_agent_mailbox_messages
             WHEN NEW.message_id LIKE 'detached-cancel:%'
             BEGIN SELECT RAISE(ABORT, 'blocked detached control'); END",
        )
        .expect("trigger");
    drop(connection);

    let error = coordinator
        .request_detached_cancellation(&DetachedCancellationCommandInput {
            agent,
            ownership,
            output_label: "Bash output".into(),
            reason: None,
            suppress_terminal_notification: None,
        })
        .expect_err("blocked");
    assert!(error.message().contains("blocked detached control"));
    let state = read_multi_agent_state(&db, SESSION_PATH)
        .expect("state")
        .expect("persisted");
    assert_eq!(
        state.agents[0]["lifecycle"].as_string(),
        Some(&JsString::from("running")),
        "agent must roll back to running"
    );
    assert!(list_runtime_mailbox_messages(&db).expect("messages").is_empty());
}

#[test]
fn blocks_parent_recovery_until_active_descendants_are_terminal() {
    let (_directory, db) = temp_db();
    let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = next;
    let coordinator = create_coordinator_with(&db, SESSION_PATH, move || {
        let value = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        pi_js_compat::js_format!("agent-{}", value)
    });
    let dead = test_process_identity("dead-parent-runtime");
    let parent = coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: child_input(None),
            agent_id: None,
            detached: None,
            result: None,
        })
        .unwrap();
    let parent = coordinator
        .commit_running_child(&parent, &JsString::from("supervisor-session"), &dead, None)
        .expect("parent");
    let CreateMultiAgentChildWithRuntimeOwnershipResult::Ok {
        agent: parent_agent,
        ownership: parent_ownership,
    } = parent
    else {
        panic!("parent");
    };
    let child = coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: child_input(Some(&parent_agent.id)),
            agent_id: None,
            detached: None,
            result: None,
        })
        .unwrap();
    coordinator
        .commit_running_child(&child, &JsString::from("supervisor-session"), &dead, None)
        .expect("child");

    let result = coordinator
        .recover_dead_child(&RecoverDeadChildCommandInput {
            agent: (*parent_agent).clone(),
            ownership: (*parent_ownership).clone(),
            owner_session_id: "supervisor-session".into(),
            supervisor_agent_id: None,
        })
        .expect("recover");
    assert!(matches!(
        result,
        RecoverDeadChildCommandResult::Err {
            error: pi_coding_agent::core::session_control_db::RecoverDeadRuntimeError::InvalidTransition
        }
    ));
}

#[test]
fn recovers_a_dead_child_owned_by_a_prior_session_incarnation() {
    let (_directory, db) = temp_db();
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let prepared = coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: child_input(None),
            agent_id: None,
            detached: None,
            result: None,
        })
        .unwrap();
    let created = coordinator
        .commit_running_child(
            &prepared,
            &JsString::from("stale-incarnation-session"),
            &test_process_identity("stale-incarnation-runtime"),
            None,
        )
        .expect("create");
    let CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, ownership } = created else {
        panic!("child");
    };
    let result = coordinator
        .recover_dead_child(&RecoverDeadChildCommandInput {
            agent: (*agent).clone(),
            ownership: (*ownership).clone(),
            owner_session_id: "supervisor-session".into(),
            supervisor_agent_id: None,
        })
        .expect("recover");
    let RecoverDeadChildCommandResult::Ok { agent: recovered } = result else {
        panic!("expected recovery");
    };
    assert_eq!(recovered.lifecycle, AgentLifecycle::Failed);
    assert_eq!(recovered.revision, 2);
    assert_eq!(
        recovered.error.as_ref().map(|error| error.code.as_deref()),
        Some(Some("lost_runtime"))
    );
}
