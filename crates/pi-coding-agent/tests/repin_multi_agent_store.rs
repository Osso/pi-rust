use pi_coding_agent::core::multi_agent_store::*;
use serde_json::json;
use std::sync::{Arc, Mutex};

#[path = "support/extensions.rs"]
mod extension_support;

fn input() -> RecordOutboundSessionMessageInput {
    serde_json::from_value(json!({"fromAgentId":"main","toAgentId":"main","body":"body"})).unwrap()
}
#[test]
fn delivered_message_is_removed_and_original_snapshot_returned() {
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let msg = store.record_outbound_session_message(&input()).unwrap();
    assert_eq!(store.mark_mailbox_message_delivered(&msg.id).unwrap().unwrap(), msg);
    assert!(store.list_mailbox_messages().unwrap().is_empty());
}
#[test]
fn mailbox_expires_at_controlled_creation_age_not_updated_age() {
    let now = Arc::new(Mutex::new(pi_js_compat::date::js_now_millis() as i64));
    let clock = now.clone();
    let store = MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(move || {
            Ok(pi_coding_agent::utils::iso_time::format_iso_millis(*clock.lock().unwrap()).into())
        })),
    });
    store.record_outbound_session_message(&input()).unwrap();
    *now.lock().unwrap() += 86_400_000 - 1;
    assert_eq!(store.list_mailbox_messages().unwrap().len(), 1);
    *now.lock().unwrap() += 1;
    assert!(store.list_mailbox_messages().unwrap().is_empty());
}
#[test]
fn persisted_tool_activity_roundtrip_preserves_detail() {
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let activity: AgentCurrentActivity = serde_json::from_value(
        json!({"phase":"tool","startedAt":now,"toolCallId":"t","toolName":"read","detail":"/fixture/a.rs"}),
    )
    .unwrap();
    assert_eq!(serde_json::to_value(activity).unwrap()["detail"], "/fixture/a.rs");
}

fn running_agent() -> AgentSnapshot {
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    serde_json::from_value(json!({"id":"child","parentId":"main","displayName":"Child","agentType":"worker","lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true}})).unwrap()
}

#[test]
fn gap_control_store_listener_failures_are_logged_and_publication_continues() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "repin_multi_agent_store::listener_failure_worker",
            "--nocapture",
        ])
        .env("PI_GAP_LISTENER_WORKER", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    let stderr = String::from_utf8(output.stderr).unwrap();
    for line in [
        "MultiAgentStore lifecycle notification listener failed: lifecycle failure",
        "MultiAgentStore transition listener failed: transition failure",
        "MultiAgentStore agent update listener failed: update failure",
    ] {
        assert!(stderr.lines().any(|logged| logged == line), "missing {line}: {stderr}");
    }
}

#[test]
fn listener_failure_worker() {
    if std::env::var_os("PI_GAP_LISTENER_WORKER").is_none() {
        return;
    }
    use pi_js_compat::{abort::AbortReason, callback_error::CallbackError, js_json::JsValue};
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let mut agent = running_agent();
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let failure = |text: &str| CallbackError::from_rejection(AbortReason::Value(JsValue::String(text.into())));
    let _lifecycle_failure = store.subscribe_lifecycle_notifications(move |_| Err(failure("lifecycle failure")));
    let calls = observed.clone();
    let _lifecycle_success = store.subscribe_lifecycle_notifications(move |message| {
        assert_eq!(message.from_agent_id, "child");
        calls.lock().unwrap().push("lifecycle");
        Ok(())
    });
    let _update_failure = store.subscribe_agent_updates(move |_, _| Err(failure("update failure")));
    let calls = observed.clone();
    let _update_success = store.subscribe_agent_updates(move |_, current| {
        assert_eq!(current.lifecycle, AgentLifecycle::Completed);
        calls.lock().unwrap().push("update");
        Ok(())
    });
    let _transition_failure = store.subscribe_agent_transitions(move |_, _| Err(failure("transition failure")));
    let calls = observed.clone();
    let _transition_success = store.subscribe_agent_transitions(move |previous, current| {
        assert_eq!(previous.lifecycle, AgentLifecycle::Running);
        assert_eq!(current.lifecycle, AgentLifecycle::Completed);
        calls.lock().unwrap().push("transition");
        Ok(())
    });
    agent.lifecycle = AgentLifecycle::Completed;
    agent.revision = 2;
    store.publish_terminal_outbox_snapshot(&agent).unwrap();
    assert_eq!(*observed.lock().unwrap(), ["lifecycle", "update", "transition"]);
    assert_eq!(
        store.get_agent(&"child".into()).unwrap().lifecycle,
        AgentLifecycle::Completed
    );
    assert_eq!(store.list_mailbox_messages().unwrap().len(), 1);
}

#[test]
fn gap_control_store_snapshot_path_errors_precede_publication_and_clock() {
    use pi_js_compat::js_json::{self, JsValue};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let clock_calls = calls.clone();
    let store = MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(move || {
            clock_calls.fetch_add(1, Ordering::SeqCst);
            Ok("2026-12-05T00:00:00.000Z".into())
        })),
    });
    let initial = running_agent();
    store.publish_lifecycle_coordinator_snapshot(&initial).unwrap();
    for (field, invalid, expected) in [
        (
            "result",
            json!({"fileRefs":[{"path":"relative/result"}]}),
            "Invalid file reference at agent_result[0]: path must be absolute, received relative/result",
        ),
        (
            "eventStream",
            json!({"path":"relative/event","eventCount":0,"truncated":false}),
            "Invalid path at agent_event_stream.path: expected an absolute path, received relative/event",
        ),
        (
            "transcript",
            json!({"path":"relative/transcript","sessionId":"s"}),
            "Invalid path at agent_transcript.path: expected an absolute path, received relative/transcript",
        ),
        (
            "worker",
            json!({"cwd":"relative/worker","handleId":"h","adapter":"runtime"}),
            "Invalid path at agent_worker.cwd: expected an absolute path, received relative/worker",
        ),
        (
            "worktree",
            json!({"path":"relative/tree"}),
            "Invalid path at agent_worktree.path: expected an absolute path, received relative/tree",
        ),
    ] {
        let mut wire = js_json::to_value(&initial).unwrap().into_object().unwrap();
        wire.insert("revision".into(), JsValue::Number(2.0));
        wire.insert(field.into(), JsValue::from(invalid));
        if field == "result" {
            wire.insert(
                "worker".into(),
                JsValue::from(json!({"cwd":"relative/worker","handleId":"h","adapter":"runtime"})),
            );
        }
        let agent: AgentSnapshot = js_json::from_value(&JsValue::Object(wire)).unwrap();
        assert_eq!(
            store
                .publish_lifecycle_coordinator_snapshot(&agent)
                .unwrap_err()
                .message(),
            expected
        );
        assert_eq!(store.get_agent(&"child".into()).unwrap().revision, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn gap_control_store_copy_message_normalizes_refs_and_rejects_relative_paths() {
    use pi_js_compat::js_json;
    let wire = r#"{"id":"message_5","fromAgentId":"main","toAgentId":"child","kind":"steer","status":"pending","createdAt":"2026-12-05T00:00:00.000Z","updatedAt":"2026-12-05T00:00:00.000Z","fileRefs":[{"label":"log","path":"/fixture/log","extra":"drop"}]}"#;
    let message: AgentMailboxMessage = js_json::from_value(&js_json::parse_lossless(wire).unwrap()).unwrap();
    let copied = copy_message(&message).unwrap();
    assert_eq!(
        js_json::stringify_lossless(copied.file_refs.as_ref().unwrap()),
        r#"[{"path":"/fixture/log","label":"log"}]"#
    );
    let bad: AgentMailboxMessage =
        js_json::from_value(&js_json::parse_lossless(wire.replace("/fixture/log", "relative/log")).unwrap()).unwrap();
    assert_eq!(
        copy_message(&bad).unwrap_err().message(),
        "Invalid file reference at file_reference_copy[0]: path must be absolute, received relative/log"
    );
}

#[test]
fn gap_control_store_snapshot_and_raw_agent_wire_orders_are_distinct() {
    use pi_coding_agent::core::session_control_db::{
        CreateMultiAgentAttachmentInput, CreateMultiAgentAttachmentResult, create_multi_agent_attachment,
    };
    use pi_js_compat::js_json;
    let raw = r#"{"note":{"second":2,"first":1},"id":"child","parentId":"main","displayName":"Child","agentType":"worker","origin":"attached","lifecycle":"waiting_for_input","revision":1,"createdAt":"2026-12-05T00:00:00.000Z","updatedAt":"2026-12-05T00:00:00.000Z","cwd":"/fixture","permission":{"narrowed":true,"futurePermission":"keep","policy":"on-request"},"result":{"summary":"done","toolCallId":"tool","fileRefs":[{"label":"result","path":"/result"}],"durationMs":12},"worktree":{"base":"main","path":"/tree","future":"keep","branch":"feature"},"transcript":{"sessionId":"session","path":"/transcript"},"model":{"modelId":"m","futureModel":true,"providerId":"p"},"slot":{"pinned":true,"futureSlot":1,"index":1},"error":{"code":"FIXTURE","futureError":{"code":"E"},"message":"error"},"currentActivity":{"startedAt":"2026-12-05T00:00:00.000Z","futureActivity":["value"],"phase":"thinking"},"lastActivity":{"toolName":"read","futureActivity":"value","description":"reading"},"account":{"id":"account","budgetId":"budget","concurrencyCap":2,"providerFallback":["p"],"rateLimit":{"perMinute":3},"tokenBudget":{"limit":10}},"eventStream":{"path":"/events","eventCount":2,"truncated":false,"byteLimit":10},"worker":{"handleId":"handle","adapter":"runtime","cwd":"/worker"}}"#;
    let value = js_json::parse_lossless(raw).unwrap();
    let agent: AgentSnapshot = js_json::from_value(&value).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("control.sqlite");
    let result = create_multi_agent_attachment(
        db.to_str().unwrap(),
        &CreateMultiAgentAttachmentInput {
            agent: agent.clone(),
            agent_id: "child".into(),
            session_path: "/fixture/root.jsonl".into(),
            now_iso: "2026-12-05T00:00:00.000Z".into(),
        },
    )
    .unwrap();
    assert!(matches!(result, CreateMultiAgentAttachmentResult::Ok { .. }));
    let conn = rusqlite::Connection::open(&db).unwrap();
    let persisted: String = conn
        .query_row(
            "SELECT data FROM multi_agent_agents WHERE agent_id='child'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(persisted, raw);
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    let copied = store.get_agent(&"child".into()).unwrap();
    let expected = r#"{"note":{"second":2,"first":1},"id":"child","parentId":"main","displayName":"Child","agentType":"worker","origin":"attached","lifecycle":"waiting_for_input","revision":1,"createdAt":"2026-12-05T00:00:00.000Z","updatedAt":"2026-12-05T00:00:00.000Z","cwd":"/fixture","permission":{"narrowed":true,"futurePermission":"keep","policy":"on-request"},"result":{"durationMs":12,"fileRefs":[{"path":"/result","label":"result"}],"summary":"done","toolCallId":"tool"},"worktree":{"base":"main","path":"/tree","future":"keep","branch":"feature"},"transcript":{"path":"/transcript","sessionId":"session"},"model":{"modelId":"m","futureModel":true,"providerId":"p"},"slot":{"pinned":true,"futureSlot":1,"index":1},"error":{"code":"FIXTURE","futureError":{"code":"E"},"message":"error"},"currentActivity":{"startedAt":"2026-12-05T00:00:00.000Z","futureActivity":["value"],"phase":"thinking"},"lastActivity":{"toolName":"read","futureActivity":"value","description":"reading"},"account":{"budgetId":"budget","concurrencyCap":2,"id":"account","providerFallback":["p"],"rateLimit":{"perMinute":3},"tokenBudget":{"limit":10}},"eventStream":{"byteLimit":10,"eventCount":2,"path":"/events","truncated":false},"worker":{"adapter":"runtime","cwd":"/worker","handleId":"handle"}}"#;
    assert_eq!(
        js_json::stringify_lossless(&js_json::to_value(&copied).unwrap()),
        expected
    );
}

#[test]
fn gap_control_store_abort_and_clock_rejections_preserve_values_and_sample_order() {
    use pi_js_compat::{abort::AbortReason, callback_error::CallbackError, js_json};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let failure = pi_js_compat::js_json!({"detail":"callback failed"});
    for throw_at in [1, 2] {
        let calls = Arc::new(AtomicUsize::new(0));
        let clock_calls = calls.clone();
        let rejection = failure.clone();
        let store = MultiAgentStore::new(MultiAgentStoreOptions {
            now: Some(Arc::new(move || {
                if clock_calls.fetch_add(1, Ordering::SeqCst) + 1 == throw_at {
                    return Err(CallbackError::from_rejection(AbortReason::Value(rejection.clone())));
                }
                Ok("2026-12-05T00:00:00.000Z".into())
            })),
        });
        let error = store.record_outbound_session_message(&input()).unwrap_err();
        let AbortReason::Value(raw) = CallbackError::from(error).thrown_value() else {
            panic!("expected raw rejection")
        };
        assert_eq!(raw, failure);
        assert_eq!(calls.load(Ordering::SeqCst), throw_at);
        assert!(store.list_mailbox_messages().unwrap().is_empty());
        assert_eq!(
            store.record_outbound_session_message(&input()).unwrap().id,
            format!("message_{throw_at}")
        );
        let invoked = Arc::new(AtomicUsize::new(0));
        let callback_count = invoked.clone();
        let abort_failure = failure.clone();
        let _registration = store.register_agent_abort_handler(&"child".into(), move || {
            callback_count.fetch_add(1, Ordering::SeqCst);
            Err(CallbackError::from_rejection(AbortReason::Value(abort_failure.clone())))
        });
        let AbortReason::Value(raw) = store.abort_agent_handle(&"child".into()).unwrap_err().thrown_value() else {
            panic!("expected raw abort rejection")
        };
        assert_eq!(js_json::stringify_lossless(&raw), r#"{"detail":"callback failed"}"#);
        assert!(!store.abort_agent_handle(&"child".into()).unwrap());
        assert_eq!(invoked.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn gap_control_store_slot_projection_uses_locale_order_and_first_insertion_conflict() {
    for ids in [["z", "ä", "A", "a"], ["ä", "a", "z", "A"]] {
        let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
        for id in ids.into_iter().chain(["target"]) {
            let mut agent = running_agent();
            agent.id = id.into();
            agent.display_name = id.into();
            if id != "target" {
                agent.slot = Some(AgentSlot { index: 1, pinned: true });
            }
            store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
        }
        let order: Vec<_> = store
            .get_projection_snapshot()
            .unwrap()
            .slots
            .into_iter()
            .map(|slot| slot.agent_id)
            .collect();
        assert_eq!(order, ["a", "A", "ä", "z"]);
        assert_eq!(store.select_agent_slot(1).unwrap().id, ids[0]);
        let AgentMetadataCommandResult::SlotConflict { occupant, .. } =
            store.pin_agent_slot(&"target".into(), 1, 1).unwrap()
        else {
            panic!("expected conflict")
        };
        assert_eq!(occupant.id, ids[0]);
    }
}

#[test]
fn terminal_snapshot_suppression_prevents_owner_notifications() {
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let agent:AgentSnapshot=serde_json::from_value(json!({"id":"child","parentId":"main","displayName":"child","agentType":"worker","lifecycle":"completed","revision":2,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true},"detached":true,"suppressTerminalNotification":true})).unwrap();
    store.publish_terminal_outbox_snapshot(&agent).unwrap();
    assert!(store.list_mailbox_messages().unwrap().is_empty());
}
