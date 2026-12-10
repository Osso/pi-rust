use super::*;

#[test]
fn settles_a_cancelling_child_to_aborted_on_dead_owner_recovery() {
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
            &JsString::from("supervisor-session"),
            &test_process_identity("cancelling-dead-runtime"),
            None,
        )
        .expect("create");
    let CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { agent, ownership } = created else {
        panic!("child");
    };
    let cancelling = coordinator
        .request_detached_cancellation(&DetachedCancellationCommandInput {
            agent: (*agent).clone(),
            ownership: (*ownership).clone(),
            output_label: "Pyrun output".into(),
            reason: Some("test cancel".into()),
            suppress_terminal_notification: None,
        })
        .expect("cancel");
    let LifecycleCommandResult::Ok { agent: cancelling } = cancelling else {
        panic!("cancelling");
    };
    let result = coordinator
        .recover_dead_child(&RecoverDeadChildCommandInput {
            agent: (*cancelling).clone(),
            ownership: (*ownership).clone(),
            owner_session_id: "supervisor-session".into(),
            supervisor_agent_id: None,
        })
        .expect("recover");
    let RecoverDeadChildCommandResult::Ok { agent: recovered } = result else {
        panic!("expected recovery");
    };
    assert_eq!(recovered.lifecycle, AgentLifecycle::Aborted);
}

#[test]
fn blocks_parent_terminalization_until_descendants_are_terminal() {
    let (_directory, db) = temp_db();
    let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = next;
    let coordinator = create_coordinator_with(&db, SESSION_PATH, move || {
        let value = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        pi_js_compat::js_format!("agent-{}", value)
    });
    let (parent, parent_ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    let (child, child_ownership) = expect_created(create_running_child(&coordinator, child_input(Some(&parent.id))));

    let blocked = coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: parent.clone(),
            ownership: parent_ownership.clone(),
            error: None,
            result: None,
            terminal_lifecycle: "completed".into(),
        })
        .expect("finalize");
    assert!(matches!(
        blocked,
        LifecycleCommandResult::Err {
            error: pi_coding_agent::core::session_control_db::LifecycleCommandError::InvalidTransition
        }
    ));
    let child_result = coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: child,
            ownership: child_ownership,
            error: None,
            result: None,
            terminal_lifecycle: "completed".into(),
        })
        .expect("finalize child");
    assert!(matches!(child_result, LifecycleCommandResult::Ok { .. }));
    let parent_result = coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: parent,
            ownership: parent_ownership,
            error: None,
            result: None,
            terminal_lifecycle: "completed".into(),
        })
        .expect("finalize parent");
    assert!(matches!(parent_result, LifecycleCommandResult::Ok { .. }));
}

#[test]
fn orders_natural_completion_before_a_later_cancellation_request() {
    let (_directory, db) = temp_db();
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let (agent, ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    let completed = coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: agent.clone(),
            ownership: ownership.clone(),
            error: None,
            result: Some(AgentResult {
                summary: Some("done".into()),
                file_refs: None,
                duration_ms: None,
                tool_call_id: None,
            }),
            terminal_lifecycle: "completed".into(),
        })
        .expect("finalize");
    let LifecycleCommandResult::Ok { agent: completed } = completed else {
        panic!("completed");
    };
    assert_eq!(completed.lifecycle, AgentLifecycle::Completed);
    assert_eq!(completed.revision, 2);
    let cancelled = coordinator
        .request_cancellation(&owned(&agent, &ownership))
        .expect("cancel");
    assert!(matches!(
        cancelled,
        LifecycleCommandResult::Err {
            error: pi_coding_agent::core::session_control_db::LifecycleCommandError::InvalidTransition
        }
    ));
}

#[test]
fn orders_accepted_cancellation_before_completion_and_deduplicates_acknowledgement() {
    let (_directory, db) = temp_db();
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let (agent, ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    let cancelling = coordinator
        .request_cancellation(&owned(&agent, &ownership))
        .expect("cancel");
    let LifecycleCommandResult::Ok { agent: cancelling } = cancelling else {
        panic!("cancelling");
    };
    let completed = coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: (*cancelling).clone(),
            ownership: ownership.clone(),
            error: None,
            result: None,
            terminal_lifecycle: "completed".into(),
        })
        .expect("finalize");
    assert!(matches!(
        completed,
        LifecycleCommandResult::Err {
            error: pi_coding_agent::core::session_control_db::LifecycleCommandError::InvalidTransition
        }
    ));
    let first = coordinator
        .acknowledge_cancellation(&owned(&cancelling, &ownership))
        .expect("abort");
    let LifecycleCommandResult::Ok { agent: first_agent } = &first else {
        panic!("abort");
    };
    assert_eq!(first_agent.lifecycle, AgentLifecycle::Aborted);
    assert_eq!(first_agent.revision, 3);
    let second = coordinator
        .acknowledge_cancellation(&owned(&cancelling, &ownership))
        .expect("abort");
    assert_eq!(first, second);
}

#[test]
fn does_not_persist_a_child_until_construction_succeeds() {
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
    assert_eq!(prepared.id, "agent-child");
    assert_eq!(prepared.lifecycle, AgentLifecycle::Running);
    assert_eq!(prepared.revision, 1);
    let state = read_multi_agent_state(&db, SESSION_PATH).expect("state");
    assert!(state.is_none());
    let result = coordinator
        .commit_running_child(
            &prepared,
            &JsString::from("supervisor-session"),
            &current_identity(),
            None,
        )
        .expect("commit");
    assert!(matches!(
        result,
        CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { .. }
    ));
}

#[test]
fn persists_interrupted_construction_as_failed_without_ownership() {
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
    let failed = coordinator
        .commit_failed_child(
            &prepared,
            AgentError {
                code: Some("runtime_spawn_failed".into()),
                message: "factory interrupted".into(),
            },
        )
        .expect("failed");
    let pi_coding_agent::core::session_control_db::CreateFailedMultiAgentChildResult::Ok { agent } = failed else {
        panic!("failed");
    };
    assert_eq!(agent.lifecycle, AgentLifecycle::Failed);
    assert_eq!(agent.revision, 1);
    assert_eq!(
        agent.error.as_ref().and_then(|error| error.code.as_deref()),
        Some("runtime_spawn_failed")
    );
    assert!(
        read_multi_agent_runtime_ownership(&db, SESSION_PATH, &JsString::from("agent-child"))
            .expect("ownership")
            .is_none()
    );
}

#[test]
fn uses_a_preallocated_artifact_identity_without_consuming_another_id() {
    let (_directory, db) = temp_db();
    let generated = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let captured = generated.clone();
    let coordinator = create_coordinator_with(&db, SESSION_PATH, move || {
        captured.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        "generated".into()
    });
    let prepared = coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: child_input(None),
            agent_id: Some("preallocated-job".into()),
            detached: None,
            result: None,
        })
        .unwrap();
    assert_eq!(prepared.id, "preallocated-job");
    coordinator
        .commit_running_child(
            &prepared,
            &JsString::from("supervisor-session"),
            &current_identity(),
            None,
        )
        .expect("commit");
    assert_eq!(generated.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn rejects_child_and_attachment_creation_beneath_a_terminal_parent() {
    let (_directory, db) = temp_db();
    let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = next;
    let coordinator = create_coordinator_with(&db, SESSION_PATH, move || {
        let value = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        pi_js_compat::js_format!("agent-{}", value)
    });
    let (parent, ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    coordinator
        .finalize_child(&FinalizeChildCommandInput {
            agent: parent.clone(),
            ownership,
            error: None,
            result: None,
            terminal_lifecycle: "completed".into(),
        })
        .expect("finalize");

    let result = create_running_child(&coordinator, child_input(Some(&parent.id)));
    assert!(matches!(
        result,
        CreateMultiAgentChildWithRuntimeOwnershipResult::Err {
            error: pi_coding_agent::core::session_control_db::CreateChildError::ParentNotFound
        }
    ));
    let attachment = coordinator
        .create_attachment(&child_input(Some(&parent.id)))
        .expect("attachment");
    assert!(matches!(
        attachment,
        pi_coding_agent::core::session_control_db::CreateMultiAgentAttachmentResult::Err {
            error: pi_coding_agent::core::session_control_db::CreateAttachmentError::ParentNotFound
        }
    ));
    let state = read_multi_agent_state(&db, SESSION_PATH)
        .expect("state")
        .expect("persisted");
    assert_eq!(state.agents.len(), 1);
}

#[test]
fn rejects_a_missing_parent_without_committing_child_or_ownership() {
    let (_directory, db) = temp_db();
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let prepared = coordinator
        .prepare_child(&PrepareChildCommandInput {
            spawn: child_input(Some(&JsString::from("missing-parent"))),
            agent_id: None,
            detached: None,
            result: None,
        })
        .unwrap();
    let result = coordinator
        .commit_running_child(
            &prepared,
            &JsString::from("supervisor-session"),
            &current_identity(),
            None,
        )
        .expect("commit");
    assert!(matches!(
        result,
        CreateMultiAgentChildWithRuntimeOwnershipResult::Err {
            error: pi_coding_agent::core::session_control_db::CreateChildError::ParentNotFound
        }
    ));
    assert!(read_multi_agent_state(&db, SESSION_PATH).expect("state").is_none());
    assert!(
        read_multi_agent_runtime_ownership(&db, SESSION_PATH, &JsString::from("agent-child"))
            .expect("ownership")
            .is_none()
    );
}

#[test]
fn steering_commands_require_registered_sender_and_recipient_listeners() {
    let (_directory, db) = temp_db();
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let mut input = child_input(None);
    input.transcript = Some(pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata {
        session_id: "child-session".into(),
        path: None,
        host: None,
    });
    let (agent, ownership) = expect_created(create_running_child(&coordinator, input));

    let result = coordinator
        .request_steering(&pi_coding_agent::core::lifecycle_coordinator::SteeringCommandInput {
            agent: agent.clone(),
            ownership,
            recipient: pi_coding_agent::core::session_control_db::RuntimeMailboxAddress {
                session_id: "child-session".into(),
                agent_id: Some(agent.id),
            },
            from_agent_id: "supervisor".into(),
            body: "steer".into(),
            from_user: None,
            target_checkpoint: None,
            thread_id: None,
            file_refs: None,
        })
        .expect("steer");
    assert!(matches!(
        result,
        SteeringCommandResult::Err {
            error: pi_coding_agent::core::session_control_db::SteeringCommandError::MutationMismatch
        }
    ));
}

#[test]
fn dead_runtime_reconciliation_is_a_noop_without_candidates() {
    let (_directory, db) = temp_db();
    let count =
        LifecycleCoordinator::reconcile_dead_detached_runtimes(&JsString::from(&db), NOW, None).expect("reconcile");
    assert_eq!(count, 0);
}

#[test]
fn ownership_identity_requires_the_current_process_and_session_path() {
    let (_directory, db) = temp_db();
    let coordinator = create_coordinator(&db, SESSION_PATH);
    let (agent, ownership) = expect_created(create_running_child(&coordinator, child_input(None)));
    let mut foreign = ownership.clone();
    foreign.process_identity = Some(test_process_identity("other"));
    let result = coordinator
        .mark_waiting_for_input(&owned(&agent, &foreign))
        .expect("waiting");
    assert!(matches!(
        result,
        LifecycleCommandResult::Err {
            error: pi_coding_agent::core::session_control_db::LifecycleCommandError::MutationMismatch
        }
    ));
    let mut wrong_path = ownership;
    wrong_path.session_path = "/tmp/other.jsonl".into();
    let result = coordinator
        .mark_waiting_for_input(&owned(&agent, &wrong_path))
        .expect("waiting");
    assert!(matches!(
        result,
        LifecycleCommandResult::Err {
            error: pi_coding_agent::core::session_control_db::LifecycleCommandError::MutationMismatch
        }
    ));
}

#[test]
fn detach_mark_allows_a_foreign_owner_process() {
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
            &JsString::from("supervisor-session"),
            &test_process_identity("runner"),
            None,
        )
        .expect("create");
    let (agent, ownership) = expect_created(created);
    let result = coordinator.mark_detached(&owned(&agent, &ownership)).expect("detach");
    let LifecycleCommandResult::Ok { agent: detached } = result else {
        panic!("detach");
    };
    assert_eq!(detached.detached, Some(true));
    assert_eq!(detached.revision, 2);
}
