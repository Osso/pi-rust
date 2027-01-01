use super::*;

#[test]
fn gap_control_store_empty_parent_distinguishes_attachment_and_child_creation() {
    use pi_coding_agent::core::multi_agent_store::AgentOrigin;
    let (_dir, db) = temp_db();
    let path = "/fixture/root.jsonl";
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let result = dbops::create_failed_multi_agent_child(
        &db,
        &dbops::CreateFailedMultiAgentChildInput {
            session_path: path.into(),
            now_iso: now.clone(),
            agent: agent_node("failed", Some(""), AgentLifecycle::Failed),
        },
    )
    .unwrap();
    assert_eq!(
        result,
        dbops::CreateFailedMultiAgentChildResult::Err {
            error: dbops::CreateChildError::ParentNotFound
        }
    );
    let result = create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: path.into(),
            agent_id: "running".into(),
            process_identity: identity(std::process::id(), 1),
            owner: owner("supervisor"),
            now_iso: now.clone(),
            agent: agent_node("running", Some(""), AgentLifecycle::Running),
        },
    )
    .unwrap();
    assert_eq!(
        result,
        dbops::CreateMultiAgentChildWithRuntimeOwnershipResult::Err {
            error: dbops::CreateChildError::ParentNotFound
        }
    );
    assert!(
        !std::path::Path::new(&db).exists(),
        "empty parent must fail before database creation"
    );
    let mut attached = agent_node("attached", Some(""), AgentLifecycle::WaitingForInput);
    attached.origin = Some(AgentOrigin::Attached);
    let result = dbops::create_multi_agent_attachment(
        &db,
        &dbops::CreateMultiAgentAttachmentInput {
            session_path: path.into(),
            agent_id: "attached".into(),
            now_iso: now,
            agent: attached,
        },
    )
    .unwrap();
    assert!(matches!(result, dbops::CreateMultiAgentAttachmentResult::Ok { .. }));
    let agent = read_multi_agent_agent(&db, path, "attached").unwrap().unwrap();
    assert_eq!(agent.parent_id, Some("".into()));
    assert_eq!(agent.lifecycle, AgentLifecycle::WaitingForInput);
}

#[test]
fn child_creation_requires_active_parent_and_running_revision_one() {
    let (_dir, db) = temp_db();
    let process_identity = identity(std::process::id(), 1);
    let mut child = agent_node("child", Some("main"), AgentLifecycle::Running);
    child.revision = 1;
    let result = create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: "/sessions/main.jsonl".into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child.clone(),
        },
    )
    .expect("create");
    assert!(matches!(
        result,
        pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { .. }
    ));

    let duplicate = create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: "/sessions/main.jsonl".into(),
            agent_id: "child".into(),
            process_identity,
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child,
        },
    )
    .expect("create");
    assert_eq!(
        duplicate,
        pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Err {
            error: pi_coding_agent::core::session_control_db::CreateChildError::AgentExists
        }
    );

    let mut invalid = agent_node("bad", Some("main"), AgentLifecycle::Running);
    invalid.revision = 2;
    let error = create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: "/sessions/main.jsonl".into(),
            agent_id: "bad".into(),
            process_identity: identity(std::process::id(), 1),
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: invalid,
        },
    )
    .expect_err("invalid revision");
    assert_eq!(error.message(), "Child runtime ownership requires running revision 1");
}

#[test]
fn lifecycle_and_terminal_mutations_write_the_outbox() {
    let (_dir, db) = temp_db();
    let process_identity = identity(std::process::id(), 1);
    let session_path = "/sessions/main.jsonl";
    let mut child = agent_node("child", Some("main"), AgentLifecycle::Running);
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child.clone(),
        },
    )
    .expect("create");

    let waiting = commit_multi_agent_lifecycle_mutation(
        &db,
        &CommitMultiAgentLifecycleMutationInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            requested_lifecycle: "waiting_for_input".into(),
            updated_at: "2026-06-21T00:00:01.000Z".into(),
            detached_cancellation: None,
        },
    )
    .expect("waiting");
    assert!(matches!(
        waiting,
        pi_coding_agent::core::session_control_db::CommitMultiAgentLifecycleMutationResult::Ok { .. }
    ));
    child = read_multi_agent_agent(&db, session_path, "child")
        .expect("read")
        .expect("agent");
    assert_eq!(child.lifecycle, AgentLifecycle::WaitingForInput);
    assert_eq!(child.revision, 2);

    let terminal = commit_multi_agent_terminal_mutation(
        &db,
        &CommitMultiAgentTerminalMutationInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity,
            owner: owner("owner"),
            terminal_lifecycle: "completed".into(),
            event_kind: "completed".into(),
            agent_details: pi_coding_agent::core::session_control_db::AgentDetails {
                error: None,
                result: Some(
                    js_json::to_value(&AgentResult {
                        summary: Some("done".into()),
                        file_refs: Some(vec![AgentFileReference {
                            path: "/tmp/out".into(),
                            label: Some("Output".into()),
                        }]),
                        duration_ms: Some(12),
                        tool_call_id: None,
                    })
                    .expect("result"),
                ),
            },
            updated_at: "2026-06-21T00:00:02.000Z".into(),
        },
    )
    .expect("terminal");
    assert_eq!(
        terminal,
        pi_coding_agent::core::session_control_db::CommitMultiAgentTerminalMutationResult::Ok { terminal_revision: 3 }
    );

    let record = claim_multi_agent_terminal_outbox(
        &db,
        &JsString::from("claim"),
        "2026-06-21T00:00:03.000Z",
        &Default::default(),
    )
    .expect("claim")
    .expect("record");
    assert_eq!(record.terminal_revision, 3);
    assert_eq!(record.attempt_count, 1);
    assert!(deliver_multi_agent_terminal_outbox(&db, &record).expect("deliver"));
    assert_eq!(
        // Frozen session-control-db.ts: delivered outbox rows are deleted immediately.
        cleanup_multi_agent_terminal_outbox(&db, "2026-06-21T00:00:05.000Z").expect("cleanup"),
        0
    );
}

#[cfg(target_os = "linux")]
fn register_foreign_sibling(db: &str) -> ProcessIdentity {
    use std::os::unix::fs::MetadataExt;
    let namespace = std::fs::metadata("/proc/self/ns/pid").unwrap().ino();
    let pid = std::process::id();
    let identity = serde_json::json!({"pid": pid, "startTimeTicks": 1, "pidNamespace": namespace + 1});
    let sibling = RuntimeMailboxAddress {
        session_id: "sibling".into(),
        agent_id: None,
    };
    let options = dbops::RuntimeMailboxRegistrationOptions {
        runtime_instance_id: Some(identity.to_string()),
        ..Default::default()
    };
    register_runtime_mailbox_listener(db, &sibling, pid, None, options).unwrap();
    serde_json::from_value(identity).unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn foreign_listener_blocks_local_replacement_without_probing_its_pid() {
    let (_dir, db) = temp_db();
    let foreign = register_foreign_sibling(&db);
    let address = RuntimeMailboxAddress {
        session_id: "sibling".into(),
        agent_id: None,
    };
    let options = dbops::RuntimeMailboxRegistrationOptions {
        is_runtime_process_alive: Some(std::sync::Arc::new(|_| panic!("foreign PID probe"))),
        ..Default::default()
    };
    assert!(register_runtime_mailbox_listener(&db, &address, foreign.pid, None, options).is_err());
    assert!(!retire_runtime_mailbox_listener(&db, &address, foreign.pid).unwrap());
    assert_eq!(dbops::read_running_session_id_by_pid(&db, foreign.pid).unwrap(), None);
    assert_eq!(
        dbops::read_local_running_pid(&db.as_str().into(), &address.session_id).unwrap(),
        None
    );
    assert!(dbops::read_session_process_liveness(&db.as_str().into(), &address.session_id, |_| false).unwrap());
    assert_eq!(
        dbops::read_live_runtime_mailbox_session_agent_ids(&db, "sibling").unwrap(),
        [None]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn foreign_owner_blocks_recovery_until_its_listener_expires() {
    let (_dir, db) = temp_db();
    let path = "/sessions/root.jsonl";
    let supervisor = register_gap_supervisor(&db, path);
    let foreign = register_foreign_sibling(&db);
    let input = CreateMultiAgentChildWithRuntimeOwnershipInput {
        session_path: path.into(),
        agent_id: "child".into(),
        process_identity: foreign,
        owner: owner("sibling"),
        now_iso: pi_coding_agent::utils::iso_time::now_iso_string(),
        agent: agent_node("child", Some("main"), AgentLifecycle::Running),
    };
    create_multi_agent_child_with_runtime_ownership(&db, &input).unwrap();
    let recovery = recovery_input(input, supervisor);
    let recover = || dbops::recover_dead_multi_agent_runtime(&db, &recovery).unwrap();
    use dbops::{RecoverDeadMultiAgentRuntimeResult as Recovery, RecoverDeadRuntimeError::OwnerAlive};
    assert!(matches!(recover(), Recovery::Err { error: OwnerAlive }));
    rusqlite::Connection::open(&db).unwrap().execute(
        "UPDATE runtime_mailbox_listeners SET updated_at='2000-01-01T00:00:00Z' WHERE recipient_session_id='sibling'", [],
    ).unwrap();
    assert!(matches!(recover(), Recovery::Ok { .. }));
}

#[cfg(target_os = "linux")]
fn recovery_input(
    input: CreateMultiAgentChildWithRuntimeOwnershipInput,
    supervisor: dbops::SupervisorRuntimeOwnership,
) -> dbops::RecoverDeadMultiAgentRuntimeInput {
    dbops::RecoverDeadMultiAgentRuntimeInput {
        expected_owner: dbops::MultiAgentRuntimeOwnershipIdentity {
            session_path: input.session_path,
            agent_id: input.agent_id,
            process_identity: input.process_identity,
            owner: input.owner,
        },
        now_iso: input.now_iso,
        supervisor,
    }
}

fn register_steering_sender(db: &str, session_path: &str) {
    register_runtime_mailbox_listener(
        db,
        &RuntimeMailboxAddress {
            session_id: "supervisor".into(),
            agent_id: None,
        },
        std::process::id(),
        Some(&JsString::from(session_path)),
        Default::default(),
    )
    .expect("register supervisor listener");
    #[cfg(target_os = "linux")]
    {
        register_foreign_sibling(db);
        pi_coding_agent::core::session_directory::list_sessions(&JsString::from(db), &Default::default()).unwrap();
    }
}

fn register_steering_recipient(
    db: &str,
    session_path: &str,
    process_identity: &ProcessIdentity,
) -> RuntimeMailboxAddress {
    let mut child = agent_node("child", Some("main"), AgentLifecycle::Running);
    child.transcript = Some(pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata {
        session_id: "child-session".into(),
        path: None,
        host: None,
    });
    create_multi_agent_child_with_runtime_ownership(
        db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("supervisor"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child,
        },
    )
    .expect("create");
    let recipient = RuntimeMailboxAddress {
        session_id: "child-session".into(),
        agent_id: Some("child".into()),
    };
    register_listener(db, &recipient);
    recipient
}

fn assert_steering_accepted(
    db: &str,
    session_path: &str,
    process_identity: &ProcessIdentity,
    recipient: &RuntimeMailboxAddress,
) {
    let result = commit_multi_agent_steering_mutation(
        db,
        &CommitMultiAgentSteeringMutationInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("supervisor"),
            requested_lifecycle: "steering_pending".into(),
            updated_at: pi_coding_agent::utils::iso_time::now_iso_string(),
            body: "steer".into(),
            file_refs: None,
            from_agent_id: "supervisor".into(),
            from_user: None,
            recipient: recipient.clone(),
            target_checkpoint: None,
            thread_id: None,
        },
    )
    .expect("steer");
    let dbops::CommitMultiAgentSteeringMutationResult::Ok { agent, message } = result else {
        panic!("expected steering ok");
    };
    assert_eq!(agent.lifecycle, AgentLifecycle::SteeringPending);
    assert_eq!(message.id, "message_1");
    assert_eq!(message.body.clone(), Some("steer".into()));
}

#[test]
fn steering_mutations_require_registered_authority() {
    let (_dir, db) = temp_db();
    let process_identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    let session_path = "/sessions/main.jsonl";
    let recipient = register_steering_recipient(&db, session_path, &process_identity);
    register_steering_sender(&db, session_path);
    assert_steering_accepted(&db, session_path, &process_identity, &recipient);
    let input = dbops::CommitMultiAgentSteeringDeliveryInput {
        session_path: session_path.into(),
        agent_id: "child".into(),
        process_identity: process_identity.clone(),
        owner: owner("supervisor"),
        requested_lifecycle: "running".into(),
        updated_at: "2026-06-21T00:00:02.000Z".into(),
        message_id: "message_1".into(),
    };
    assert_steering_cas_rollback(&db, &input);
    let delivery = commit_multi_agent_steering_delivery(&db, &input).expect("deliver");
    assert!(matches!(
        delivery,
        dbops::CommitMultiAgentSteeringDeliveryResult::Ok { .. }
    ));
    let message =
        dbops::get_multi_agent_mailbox_message_status(&db, session_path, &JsString::from("message_1")).expect("status");
    assert_eq!(message, None);
    assert_runtime_steering_claim(&db, session_path, process_identity, recipient);
}

#[test]
fn detach_mark_is_idempotent_and_fenced_by_ownership() {
    let (_dir, db) = temp_db();
    let process_identity = identity(std::process::id(), 1);
    let session_path = "/sessions/main.jsonl";
    let child = agent_node("child", Some("main"), AgentLifecycle::Running);
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child,
        },
    )
    .expect("create");

    let input = pi_coding_agent::core::session_control_db::CommitMultiAgentDetachMarkInput {
        agent_id: "child".into(),
        owner: owner("owner"),
        process_identity,
        session_path: session_path.into(),
        updated_at: "2026-06-21T00:00:01.000Z".into(),
    };
    let first = commit_multi_agent_detach_mark(&db, &input).expect("detach");
    let pi_coding_agent::core::session_control_db::CommitMultiAgentDetachMarkResult::Ok { agent } = first else {
        panic!("expected detach ok");
    };
    assert_eq!(agent.detached, Some(true));
    assert_eq!(agent.revision, 2);

    let second = commit_multi_agent_detach_mark(&db, &input).expect("detach again");
    let pi_coding_agent::core::session_control_db::CommitMultiAgentDetachMarkResult::Ok { agent } = second else {
        panic!("expected detach ok");
    };
    assert_eq!(agent.revision, 2);

    let mismatch = commit_multi_agent_detach_mark(
        &db,
        &pi_coding_agent::core::session_control_db::CommitMultiAgentDetachMarkInput {
            owner: owner("other"),
            ..input
        },
    )
    .expect("detach mismatch");
    assert!(matches!(
        mismatch,
        pi_coding_agent::core::session_control_db::CommitMultiAgentDetachMarkResult::Err { .. }
    ));
}

#[test]
fn gap_control_store_detached_finalization_suppression_and_replay() {
    for suppressed in [false, true] {
        let (_dir, db) = temp_db();
        let path = "/fixture/job.jsonl";
        let now = pi_coding_agent::utils::iso_time::now_iso_string();
        let process_identity = identity(std::process::id(), 1);
        let mut child = agent_node("job", Some("main"), AgentLifecycle::Running);
        child.detached = Some(true);
        child.extra.insert(
            "suppressTerminalNotification".into(),
            pi_js_compat::js_json!(suppressed),
        );
        create_multi_agent_child_with_runtime_ownership(
            &db,
            &CreateMultiAgentChildWithRuntimeOwnershipInput {
                session_path: path.into(),
                agent_id: "job".into(),
                process_identity: process_identity.clone(),
                owner: owner("supervisor"),
                now_iso: now.clone(),
                agent: child,
            },
        )
        .unwrap();
        let terminal = FinalizeDetachedJobInput {
            session_path: path.into(),
            terminal: DetachedJobTerminalInput {
                job_id: "job".into(),
                owner: owner("supervisor"),
                process_identity,
                output_label: "Bash output".into(),
                terminal_at: now.into(),
                tool_call_id: None,
                duration_ms: Some(25),
                outcome: DetachedJobOutcome::Completed {
                    exit_code: Some(0),
                    summary: Some("finished".into()),
                },
                last_output: None,
                refusal_notes: None,
                output: DetachedJobTerminalOutput {
                    label: "Bash output".into(),
                    path: "/fixture/result.log".into(),
                    size: 2,
                    sha256: "checksum".into(),
                },
            },
        };
        let first = finalize_detached_job(&db, &terminal).unwrap();
        assert!(matches!(
            first,
            FinalizeDetachedJobResult::Ok {
                terminal_revision: 2,
                ..
            }
        ));
        assert_eq!(
            list_runtime_mailbox_messages(&db).unwrap().len(),
            usize::from(!suppressed)
        );
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "DELETE FROM multi_agent_terminal_outbox WHERE session_path = ? AND agent_id = 'job'",
            [path],
        )
        .unwrap();
        assert_eq!(finalize_detached_job(&db, &terminal).unwrap(), first);
        assert_eq!(
            list_runtime_mailbox_messages(&db).unwrap().len(),
            usize::from(!suppressed)
        );
    }
}

#[test]
fn gap_control_store_same_lifecycle_cancel_adds_suppression_without_command() {
    let (_dir, db) = temp_db();
    let path = "/fixture/job.jsonl";
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let identity = identity(std::process::id(), 1);
    let mut child = agent_node("job", Some("main"), AgentLifecycle::Running);
    child.detached = Some(true);
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: path.into(),
            agent_id: "job".into(),
            process_identity: identity.clone(),
            owner: owner("supervisor"),
            now_iso: now.clone(),
            agent: child,
        },
    )
    .unwrap();
    let mut input = CommitMultiAgentLifecycleMutationInput {
        session_path: path.into(),
        agent_id: "job".into(),
        process_identity: identity,
        owner: owner("supervisor"),
        requested_lifecycle: "cancelling".into(),
        updated_at: now,
        detached_cancellation: None,
    };
    assert!(matches!(
        commit_multi_agent_lifecycle_mutation(&db, &input).unwrap(),
        dbops::CommitMultiAgentLifecycleMutationResult::Ok { .. }
    ));
    input.detached_cancellation = Some(dbops::DetachedCancellation {
        output_label: "Bash output".into(),
        reason: None,
        suppress_terminal_notification: Some(true),
    });
    assert!(matches!(
        commit_multi_agent_lifecycle_mutation(&db, &input).unwrap(),
        dbops::CommitMultiAgentLifecycleMutationResult::Ok { .. }
    ));
    let agent = read_multi_agent_agent(&db, path, "job").unwrap().unwrap();
    assert_eq!(agent.lifecycle, AgentLifecycle::Cancelling);
    assert_eq!(agent.revision, 3);
    assert_eq!(
        agent.extra.get("suppressTerminalNotification"),
        Some(&pi_js_compat::js_json!(true))
    );
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
}

#[test]
fn finalize_detached_job_records_terminal_transport_and_artifacts() {
    let (_dir, db) = temp_db();
    let process_identity = identity(std::process::id(), 1);
    let session_path = "/sessions/main.jsonl";
    let mut child = agent_node("bash_1", Some("main"), AgentLifecycle::Running);
    child.detached = Some(true);
    child.worker = Some(pi_coding_agent::core::multi_agent_store::AgentWorkerAdapter {
        adapter: pi_coding_agent::core::multi_agent_store::AgentWorkerAdapterKind::Runtime,
        handle_id: std::process::id().to_string().into(),
        cwd: None,
        tool_call_id: Some("tool-1".into()),
    });
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: session_path.into(),
            agent_id: "bash_1".into(),
            process_identity: process_identity.clone(),
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child,
        },
    )
    .expect("create");

    let result = finalize_detached_job(
        &db,
        &FinalizeDetachedJobInput {
            session_path: session_path.into(),
            terminal: DetachedJobTerminalInput {
                job_id: "bash_1".into(),
                owner: owner("owner"),
                process_identity,
                output_label: "Bash output".into(),
                terminal_at: pi_coding_agent::utils::iso_time::now_iso_string().into(),
                tool_call_id: Some("tool-1".into()),
                duration_ms: Some(42),
                outcome: DetachedJobOutcome::Completed {
                    exit_code: Some(0),
                    summary: Some("ok".into()),
                },
                last_output: Some("3 passed".into()),
                refusal_notes: None,
                output: DetachedJobTerminalOutput {
                    label: "Bash output".into(),
                    path: "/tmp/output.log".into(),
                    size: 3,
                    sha256: "abc".into(),
                },
            },
        },
    )
    .expect("finalize");
    let FinalizeDetachedJobResult::Ok {
        terminal_agent,
        terminal_revision,
    } = result
    else {
        panic!("expected finalize ok");
    };
    assert_eq!(terminal_revision, 2);
    assert_eq!(terminal_agent.lifecycle, AgentLifecycle::Completed);
    assert_eq!(terminal_agent.worker, None);
    let result = terminal_agent.result.expect("result");
    assert_eq!(result.summary, Some("ok\nLast output:\n3 passed".into()));
    assert_eq!(result.duration_ms, Some(42));
    assert_eq!(result.tool_call_id, Some("tool-1".into()));
    let file_refs = result.file_refs.expect("file refs");
    assert_eq!(file_refs[0].path, "/tmp/output.log");

    // Read the stored body before any Pi call reopens the DB.
    assert_eq!(
        super::part_3::stored_terminal_notice_bodies(&db),
        ["Background job bash_1 finished (completed).\nSummary: ok\nLast output:\n3 passed\nOutput: /tmp/output.log"]
    );
    let messages = list_runtime_mailbox_messages(&db).expect("messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].kind, RuntimeMailboxMessageKind::System);
    assert_eq!(
        messages[0].store_ref.message_id,
        "terminal:bash_1:2:detached_job_completed"
    );
}

#[test]
fn bootstrap_refuses_to_mutate_owned_rows() {
    let (_dir, db) = temp_db();
    let process_identity = identity(std::process::id(), 1);
    let session_path = "/sessions/main.jsonl";
    let child = agent_node("child", Some("main"), AgentLifecycle::Running);
    create_multi_agent_child_with_runtime_ownership(
        &db,
        &CreateMultiAgentChildWithRuntimeOwnershipInput {
            session_path: session_path.into(),
            agent_id: "child".into(),
            process_identity,
            owner: owner("owner"),
            now_iso: "2026-06-21T00:00:00.000Z".into(),
            agent: child.clone(),
        },
    )
    .expect("create");
    let value = js_json::to_value(&child).expect("value");
    let error = bootstrap_multi_agent_agent(&db, session_path, &JsString::from("child"), &value).expect_err("owned");
    assert_eq!(
        *error.message(),
        format!("Generic agent upsert cannot mutate process-owned lifecycle row {session_path}#child")
    );

    let unowned = agent_node("plain", Some("main"), AgentLifecycle::Running);
    bootstrap_multi_agent_agent(
        &db,
        session_path,
        &JsString::from("plain"),
        &js_json::to_value(&unowned).expect("value"),
    )
    .expect("bootstrap");
    let state = read_multi_agent_state(&db, session_path)
        .expect("state")
        .expect("persisted state");
    assert_eq!(state.agents.len(), 2);
    assert_eq!(state.counters.next_agent_number, 1);
}
