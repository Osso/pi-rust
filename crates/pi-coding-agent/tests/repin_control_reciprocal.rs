//! Fresh Rust public producer → same frozen TS initializes → Rust mutates → same TS reads.
use crate::shared_oracle as oracle;
use pi_coding_agent::core::session_control_db::*;
use pi_coding_agent::core::session_health::{SessionCheckStatus, empty_session_health};
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue as Value;
use pi_js_compat::{js_json, js_json as json};
fn call(ts: &mut oracle::TsOracle, name: &str, args: Value) -> Value {
    let r = ts.request(&json!({"id":1,"steps":[{"op":"call","args":[name,args]}]}));
    assert_eq!(r["output"][0]["ok"], json!(true), "{r:?}");
    r["output"][0]["value"].clone()
}
fn temp() -> (tempfile::TempDir, String) {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    (t, db)
}
#[test]
fn fresh_rust_mailbox_survives_ts_init_claim_fail_and_explicit_delete() {
    let (_t, db) = temp();
    let input:EnqueueStoredRuntimeMailboxMessageInput=js_json::from_value(&json!({"recipient":{"sessionId":"to","agentId":null},"sender":{"sessionId":"from","agentId":null},"kind":"message","storeRef":{"sessionPath":"/fixture/s","messageId":"m"},"message":{"id":"m","fromAgentId":"main","toAgentId":"main","kind":"message","status":"pending","body":"Rust first"}})).unwrap();
    let id = enqueue_stored_runtime_mailbox_message(&db, &input).unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    assert_eq!(
        call(&mut ts, "readRuntimeMailboxMessage", json!([db, id]))["body"],
        json!("Rust first")
    );
    assert_eq!(enqueue_stored_runtime_mailbox_message(&db, &input).unwrap(), id);
    register_runtime_mailbox_listener(&db, &input.recipient, std::process::id(), None, Default::default()).unwrap();
    assert_eq!(
        claim_runtime_mailbox_messages(&db, &input.recipient, 1).unwrap().len(),
        1
    );
    fail_runtime_mailbox_message(&db, id, "fixture failure").unwrap();
    fail_runtime_mailbox_message(&db, id, "later error").unwrap();
    let peer = call(&mut ts, "readRuntimeMailboxMessage", json!([db, id]));
    assert_eq!(peer["status"], json!("failed"));
    assert_eq!(peer["error"], json!("fixture failure"));
    mark_runtime_mailbox_message_delivered(&db, id).unwrap();
    assert!(call(&mut ts, "readRuntimeMailboxMessage", json!([db, id])).is_null());
}
#[test]
fn fresh_rust_owned_agent_model_terminal_and_peer_ack_replay() {
    let (_t, db) = temp();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    let owner = MultiAgentRuntimeOwnerIdentity {
        session_id: "owner".into(),
        agent_id: None,
    };
    let agent=js_json::from_value(&json!({"id":"child","parentId":"main","displayName":"child","agentType":"worker","lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true}})).unwrap();
    assert!(matches!(
        create_multi_agent_child_with_runtime_ownership(
            &db,
            &CreateMultiAgentChildWithRuntimeOwnershipInput {
                session_path: "/fixture/s".into(),
                agent_id: "child".into(),
                process_identity: identity.clone(),
                owner: owner.clone(),
                now_iso: now.clone(),
                agent
            }
        )
        .unwrap(),
        CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { .. }
    ));
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    assert_eq!(
        call(&mut ts, "readMultiAgentAgent", json!([db, "/fixture/s", "child"]))["revision"],
        json!(1)
    );
    let model = json!({"providerId":"fixture","modelId":"effective","thinkingLevel":"high"});
    let activity_owner = pi_coding_agent::core::multi_agent_store::AgentCurrentActivityOwner {
        owner_session_id: "owner".into(),
        process_identity: identity.clone(),
    };
    update_multi_agent_agent_model(
        &db,
        "/fixture/s",
        &JsString::from("child"),
        &model,
        &now,
        &activity_owner,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        call(&mut ts, "readMultiAgentAgent", json!([db, "/fixture/s", "child"]))["model"],
        model
    );
    let terminal = CommitMultiAgentTerminalMutationInput {
        session_path: "/fixture/s".into(),
        agent_id: "child".into(),
        process_identity: identity,
        owner,
        terminal_lifecycle: "completed".into(),
        event_kind: "completed".into(),
        agent_details: Default::default(),
        updated_at: now.clone(),
    };
    let first = commit_multi_agent_terminal_mutation(&db, &terminal).unwrap();
    let record = call(&mut ts, "claimMultiAgentTerminalOutbox", json!([db, "peer", now]));
    assert_eq!(
        call(&mut ts, "deliverMultiAgentTerminalOutbox", json!([db, record])),
        json!(true)
    );
    assert_eq!(commit_multi_agent_terminal_mutation(&db, &terminal).unwrap(), first);
}
#[test]
fn fresh_rust_channel_and_relay_cursor_names_coexist_after_ts_init() {
    let (_t, db) = temp();
    let sender = RuntimeMailboxAddress {
        session_id: "same".into(),
        agent_id: None,
    };
    let first = post_shared_channel_message(
        &db,
        &PostSharedChannelMessageInput {
            sender: sender.clone(),
            body: "Rust first".into(),
        },
    )
    .unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    assert_eq!(
        call(&mut ts, "listSharedChannelMessagesAfter", json!([db, 0, 20]))[0]["body"],
        json!("Rust first")
    );
    advance_shared_channel_cursor(&db, &sender, first).unwrap();
    assert_eq!(
        call(&mut ts, "readSharedChannelCursor", json!([db, sender])),
        json!(first)
    );
    let relay = RuntimeMailboxAddress {
        session_id: "relay-in:fixture-peer".into(),
        agent_id: None,
    };
    call(&mut ts, "advanceSharedChannelCursor", json!([db, relay, 17]));
    let second = call(
        &mut ts,
        "postSharedChannelMessage",
        json!([db,{"sender":{"sessionId":"peer","agentId":null},"body":"TS next"}]),
    )
    .as_f64()
    .unwrap() as i64;
    assert_eq!(
        list_shared_channel_messages_after(&db, first, 20, i64::MAX).unwrap()[0].id,
        second
    );
    advance_shared_channel_cursor(&db, &sender, second).unwrap();
    advance_shared_channel_cursor(&db, &sender, 0).unwrap();
    assert_eq!(
        call(&mut ts, "readSharedChannelCursor", json!([db, sender])),
        json!(second)
    );
    assert_eq!(call(&mut ts, "readSharedChannelCursor", json!([db, relay])), json!(17));
}
#[test]
fn fresh_rust_supervisor_request_remains_cancelled_after_peer_takeover() {
    let (_t, db) = temp();
    let deadline =
        pi_coding_agent::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + 3_600_000);
    let reply_to = json!({
        "sessionId": "sender",
        "agentId": null,
        "requestId": "fixture-request",
    });
    let input: PostSupervisorRequestInput = js_json::from_value(&json!({
        "senderSessionId": "sender",
        "projectId": "p",
        "kind": "supervisor_advisory",
        "payload": {"question": "fixture"},
        "replyTo": reply_to.clone(),
        "deadlineAt": deadline,
    }))
    .unwrap();
    let id = post_supervisor_request(&db, &input).unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    assert_eq!(
        call(&mut ts, "readSupervisorRequest", json!([db, id]))["status"],
        json!("pending")
    );
    claim_next_supervisor_request(&db, &JsString::from("rust-claim"))
        .unwrap()
        .unwrap();
    assert_eq!(
        call(&mut ts, "cancelSupervisorRequest", json!([db, reply_to, "peer cancel"])),
        json!(true)
    );
    assert!(
        complete_supervisor_request(
            &db,
            id,
            &JsString::from("rust-claim"),
            &json!({"answer":"late","kind":"advisory"})
        )
        .is_err()
    );
    assert_eq!(
        call(&mut ts, "readSupervisorRequest", json!([db, id]))["status"],
        json!("cancelled")
    );
}

#[test]
fn supervisor_retention_deletes_finished_requests_after_twenty_four_hours() {
    let (_rust_directory, rust_db) = temp();
    let deadline =
        pi_coding_agent::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64 + 3_600_000);
    let post_rust_request = |sender: &str| {
        let input: PostSupervisorRequestInput = js_json::from_value(&json!({
            "senderSessionId": sender,
            "projectId": "pi",
            "kind": "goal_idle_review",
            "payload": {"objective": "retention fixture"},
            "deadlineAt": deadline.clone(),
        }))
        .unwrap();
        post_supervisor_request(&rust_db, &input).unwrap()
    };
    let old_completed = post_rust_request("old-completed");
    let claim_token = JsString::from("retention-runtime");
    claim_next_supervisor_request(&rust_db, &claim_token)
        .unwrap()
        .expect("claim completed request");
    complete_supervisor_request(
        &rust_db,
        old_completed,
        &claim_token,
        &json!({"kind":"pause","reason":"done"}),
    )
    .unwrap();
    let old_cancelled = post_rust_request("old-cancelled");
    cancel_supervisor_request(&rust_db, old_cancelled, &JsString::from("old-cancelled"), "cancelled").unwrap();
    let old_pending = post_rust_request("old-pending");
    let recent_cancelled = post_rust_request("recent-cancelled");
    cancel_supervisor_request(
        &rust_db,
        recent_cancelled,
        &JsString::from("recent-cancelled"),
        "cancelled",
    )
    .unwrap();

    let old = "2000-01-01T00:00:00.000Z";
    let recent =
        pi_coding_agent::utils::iso_time::format_iso_millis(pi_js_compat::date::js_now_millis() as i64 - 3_600_000);
    let update_times = format!(
        "UPDATE supervisor_requests SET completed_at = CASE id \
         WHEN {old_completed} THEN '{old}' \
         WHEN {old_cancelled} THEN '{old}' \
         WHEN {recent_cancelled} THEN '{recent}' END \
         WHERE id IN ({old_completed}, {old_cancelled}, {recent_cancelled})"
    );
    with_control_db(&JsString::from(rust_db.as_str()), |db| {
        db.execute_batch(&update_times)?;
        Ok(())
    })
    .unwrap();
    assert!(read_supervisor_request(&rust_db, old_completed).unwrap().is_none());

    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    assert!(call(&mut ts, "readSupervisorRequest", json!([rust_db, old_cancelled])).is_null());
    assert_eq!(
        call(&mut ts, "readSupervisorRequest", json!([rust_db, old_pending]))["status"],
        json!("pending")
    );
    assert_eq!(
        call(&mut ts, "readSupervisorRequest", json!([rust_db, recent_cancelled]))["status"],
        json!("cancelled")
    );

    let (_ts_directory, ts_db) = temp();
    let ts_id = call(
        &mut ts,
        "postSupervisorRequest",
        json!([ts_db, {
            "senderSessionId":"ts-completed",
            "projectId":"pi",
            "kind":"goal_idle_review",
            "payload":{"objective":"retention fixture"},
            "deadlineAt":deadline.clone()
        }]),
    )
    .as_f64()
    .expect("TypeScript Supervisor request ID") as i64;
    let claim = call(
        &mut ts,
        "claimNextSupervisorRequest",
        json!([ts_db, "ts-retention-runtime"]),
    );
    let ts_claim_token = claim["claimToken"].clone();
    call(
        &mut ts,
        "completeSupervisorRequest",
        json!([ts_db, ts_id, ts_claim_token, {"kind":"pause","reason":"done"}]),
    );
    let update = ts.request(&json!({"id":1,"steps":[{"op":"fixtureExec","args":[
        ts_db,
        format!("UPDATE supervisor_requests SET completed_at = '{old}' WHERE id = {ts_id}")
    ]}]}));
    assert_eq!(update["output"][0]["ok"], json!(true), "{update:?}");
    assert!(call(&mut ts, "readSupervisorRequest", json!([ts_db, ts_id])).is_null());
    assert!(read_supervisor_request(&ts_db, ts_id).unwrap().is_none());
}

#[test]
fn incoming_messages_route_by_session_across_implementations() {
    let (_t, db) = temp();
    let session_a = JsString::from("session-a");
    let session_b = JsString::from("session-b");
    let session_c = JsString::from("session-c");
    let older_a = enqueue_incoming_message(&db, "older for a", Some(&session_a)).unwrap();
    let unaddressed = enqueue_incoming_message(&db, "for anyone", None).unwrap();
    let for_b = enqueue_incoming_message(&db, "for b", Some(&session_b)).unwrap();
    let newer_a = enqueue_incoming_message(&db, "newer for a", Some(&session_a)).unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    assert_eq!(
        call(&mut ts, "claimLatestIncomingMessage", json!([db, "session-a"]))["id"],
        json!(newer_a)
    );
    assert_eq!(
        read_incoming_message_status(&db, older_a).unwrap().as_deref(),
        Some("superseded")
    );
    assert_eq!(
        read_incoming_message_status(&db, unaddressed).unwrap().as_deref(),
        Some("superseded")
    );
    assert_eq!(
        read_incoming_message_status(&db, for_b).unwrap().as_deref(),
        Some("pending")
    );
    assert_eq!(
        call(&mut ts, "claimLatestIncomingMessage", json!([db, "session-b"]))["id"],
        json!(for_b)
    );
    assert!(call(&mut ts, "claimLatestIncomingMessage", json!([db, "session-c"])).is_null());

    let from_ts = call(&mut ts, "enqueueIncomingMessage", json!([db, "for c", "session-c"]))
        .as_f64()
        .expect("TypeScript incoming message ID") as i64;
    let claimed_by_rust = claim_latest_incoming_message(&db, &session_c).unwrap().unwrap();
    assert_eq!(claimed_by_rust.id, from_ts);
    assert_eq!(claimed_by_rust.content, JsString::from("for c"));
}

#[test]
fn unchanged_incoming_history_health_and_counters_cross_public_producers() {
    let (_t, db) = temp();
    let id = enqueue_incoming_message(&db, "native incoming", None).unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    assert_eq!(
        call(&mut ts, "claimLatestIncomingMessage", json!([db, "session-a"]))["id"],
        json!(id)
    );
    complete_incoming_message(&db, id).unwrap();
    assert_eq!(
        call(&mut ts, "readIncomingMessageStatus", json!([db, id])),
        json!("completed")
    );
    record_prompt_history_entry(&db, "same").unwrap();
    call(&mut ts, "recordPromptHistoryEntry", json!([db, "same"]));
    assert_eq!(read_prompt_history(&db, 10).unwrap(), vec!["same"]);
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let health=js_json::from_value(&json!({"sessionId":"health","agentGeneration":2,"pid":std::process::id(),"lastActiveAt":now,"lastCheckedAt":now,"checkStatus":"ok","checkedGeneration":2,"checkLatencyMs":3,"updatedAt":now})).unwrap();
    write_session_health(&db, &health).unwrap();
    assert_eq!(
        call(&mut ts, "readSessionHealth", json!([db, "health"])),
        js_json::to_value(&&health).unwrap()
    );
    assert_eq!(
        allocate_multi_agent_counter(&db, "/fixture/s", MultiAgentCounterName::Agent).unwrap(),
        1
    );
    assert_eq!(
        call(
            &mut ts,
            "allocateMultiAgentCounter",
            json!([db, "/fixture/s", "message"])
        ),
        json!(1)
    );
    assert_eq!(
        read_multi_agent_state(&db, "/fixture/s")
            .unwrap()
            .unwrap()
            .counters
            .next_message_number,
        2
    );
}
#[test]
fn session_health_rows_cross_read_and_upsert_in_both_directions() {
    let (_temp, db) = temp();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    assert!(read_session_health(&db, &JsString::from("missing")).unwrap().is_none());
    assert!(call(&mut ts, "readSessionHealth", json!([db.clone(), "missing"])).is_null());
    assert!(list_session_health(&db).unwrap().is_empty());
    assert_eq!(call(&mut ts, "listSessionHealth", json!([db.clone()])), json!([]));

    let source_never = empty_session_health("source-health", "2026-01-01T00:00:00.000Z");
    call(
        &mut ts,
        "writeSessionHealth",
        json!([db.clone(), js_json::to_value(&source_never).unwrap()]),
    );
    assert_eq!(
        read_session_health(&db, &source_never.session_id).unwrap(),
        Some(source_never.clone())
    );

    let mut source_ok = source_never;
    source_ok.agent_generation = 1;
    source_ok.pid = Some(42);
    source_ok.last_active_at = Some("2026-01-02T00:00:00.000Z".to_owned());
    source_ok.last_checked_at = Some("2026-01-02T00:00:01.000Z".to_owned());
    source_ok.check_status = SessionCheckStatus::Ok;
    source_ok.checked_generation = Some(1);
    source_ok.check_latency_ms = Some(7);
    source_ok.updated_at = "2026-01-03T00:00:00.000Z".to_owned();
    call(
        &mut ts,
        "writeSessionHealth",
        json!([db.clone(), js_json::to_value(&source_ok).unwrap()]),
    );
    let native_reads_source = read_session_health(&db, &source_ok.session_id).unwrap().unwrap();
    assert_eq!(native_reads_source, source_ok);

    let mut native_dead = empty_session_health("native-health", "2026-01-02T00:00:00.000Z");
    native_dead.agent_generation = 2;
    native_dead.last_checked_at = Some("2026-01-02T00:00:00.000Z".to_owned());
    native_dead.check_status = SessionCheckStatus::Dead;
    native_dead.checked_generation = Some(2);
    native_dead.check_latency_ms = Some(0);
    write_session_health(&db, &native_dead).unwrap();
    assert_eq!(
        call(&mut ts, "readSessionHealth", json!([db.clone(), "native-health"])),
        js_json::to_value(&native_dead).unwrap()
    );

    let mut native_timeout = native_dead;
    native_timeout.check_status = SessionCheckStatus::Timeout;
    native_timeout.checked_generation = Some(1);
    native_timeout.check_latency_ms = Some(250);
    native_timeout.updated_at = "2026-01-04T00:00:00.000Z".to_owned();
    write_session_health(&db, &native_timeout).unwrap();
    assert_eq!(
        call(&mut ts, "readSessionHealth", json!([db.clone(), "native-health"])),
        js_json::to_value(&native_timeout).unwrap()
    );

    let native_list = js_json::to_value(&list_session_health(&db).unwrap()).unwrap();
    let source_list = call(&mut ts, "listSessionHealth", json!([db]));
    assert_eq!(native_list, source_list);
    assert_eq!(source_list[0]["sessionId"], json!("native-health"));
    assert_eq!(source_list[1]["sessionId"], json!("source-health"));
}

#[test]
fn archive_failure_after_relocation_rolls_back_metadata_and_shared_rows() {
    let (_t, db) = temp();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let metadata:WritableSessionMetadata=js_json::from_value(&json!({"sessionPath":"/fixture/s","id":"s","cwd":"/fixture","name":"original","createdAt":now,"modifiedAt":now,"messageCount":1,"firstMessage":"body"})).unwrap();
    write_session_metadata(&db, &metadata).unwrap();
    allocate_multi_agent_counter(&db, "/fixture/s", MultiAgentCounterName::Agent).unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    assert_eq!(
        call(&mut ts, "readSessionMetadata", json!([db, "/fixture/s"]))["name"],
        json!("original")
    );
    let response=ts.request(&json!({"id":1,"steps":[{"op":"fixtureExec","args":[db,"CREATE TRIGGER fixture_archive_fault BEFORE UPDATE OF archived_at ON session_metadata BEGIN SELECT RAISE(ABORT,'fixture archive fault'); END;"]}]}));
    assert_eq!(response["output"][0]["ok"], json!(true), "{response:?}");
    assert!(relocate_and_archive_session(&db, "/fixture/s", "/fixture/s.zst").is_err());
    assert_eq!(
        call(&mut ts, "readSessionMetadata", json!([db, "/fixture/s"]))["name"],
        json!("original")
    );
    assert!(call(&mut ts, "readSessionMetadata", json!([db, "/fixture/s.zst"])).is_null());
    assert!(call(&mut ts, "readMultiAgentState", json!([db, "/fixture/s.zst"])).is_null());
    assert_eq!(
        call(&mut ts, "readMultiAgentState", json!([db, "/fixture/s"]))["counters"]["nextAgentNumber"],
        json!(2)
    );
}

#[test]
fn last_message_roundtrip_keeps_assistant_singleton_content() {
    let (_t, db) = temp();
    write_last_message(&db, "assistant", "  native\n\n").unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    assert_eq!(
        call(&mut ts, "readLastMessage", json!([db])),
        js_json::to_value(&read_last_message(&db).unwrap().unwrap()).unwrap()
    );
    call(
        &mut ts,
        "writeLastMessage",
        json!([db,{"role":"assistant","content":"peer content"}]),
    );
    assert_eq!(read_last_message(&db).unwrap().unwrap().content, "peer content");
}

#[test]
fn sandbox_profile_identity_relocation_and_metadata_delete_match_peer() {
    use pi_coding_agent::core::permissions::presets::SandboxProfileName;
    let (_t, db) = temp();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    call(
        &mut ts,
        "writeSessionMetadata",
        json!([db,{"sessionPath":"/fixture/s","id":"s","cwd":"/fixture","createdAt":now,"modifiedAt":now,"messageCount":1,"firstMessage":"body"}]),
    );
    write_session_sandbox_profile(&db, "/fixture/s", "s", SandboxProfileName::ReadOnly).unwrap();
    assert_eq!(
        call(&mut ts, "readSessionSandboxProfile", json!([db, "/fixture/s", "s"])),
        json!("read-only")
    );
    assert!(clear_session_sandbox_profile(&db, "/fixture/s", "wrong").is_err());
    assert_eq!(
        call(&mut ts, "readSessionSandboxProfile", json!([db, "/fixture/s", "s"])),
        json!("read-only")
    );
    relocate_and_archive_session(&db, "/fixture/s", "/fixture/s.zst").unwrap();
    assert_eq!(
        call(&mut ts, "readSessionSandboxProfile", json!([db, "/fixture/s.zst", "s"])),
        json!("read-only")
    );
    remove_session_metadata(&db, "/fixture/s.zst").unwrap();
    assert!(call(&mut ts, "readSessionSandboxProfile", json!([db, "/fixture/s.zst", "s"])).is_null());
}
