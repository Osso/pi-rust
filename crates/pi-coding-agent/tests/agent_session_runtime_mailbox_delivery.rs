use super::finalize::oracle;
use super::*;
use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
use pi_coding_agent::core::extensions::types::{
    ExtensionContext, LoadExtensionsResult, RuntimeMailboxEvent, RuntimeMailboxEventResult,
};
use pi_coding_agent::core::extensions::{ExtensionFactory, create_extension_runtime, load_extension_from_factory};
use pi_coding_agent::core::runtime_mailbox_transcript::is_mailbox_store_ref_accepted;
use pi_coding_agent::core::session_control_db::RuntimeMailboxStoreRef;
use pi_js_compat::js_json::{JsValue, from_value};
use serde_json::{Value, json};

#[tokio::test(start_paused = true)]
async fn intercept_acceptance_precedes_next_interceptor_and_only_unhandled_messages_prompt() {
    let source_dir = tempfile::tempdir().unwrap();
    let mut source = oracle::TsOracle::spawn("storage-mailbox-oracle.mts", "packages/coding-agent/src/core");
    for handle_all in [true, false] {
        let trace = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let session_manager_cell = Arc::new(std::sync::Mutex::new(None::<SharedSessionManager>));
        let refs_cell = Arc::new(std::sync::Mutex::new(Vec::<RuntimeMailboxStoreRef>::new()));
        let handler_trace = Arc::clone(&trace);
        let handler_session_manager = Arc::clone(&session_manager_cell);
        let handler_refs = Arc::clone(&refs_cell);
        let runtime = create_extension_runtime();
        let factory: ExtensionFactory = Arc::new(move |api| {
            let trace = Arc::clone(&handler_trace);
            let session_manager = Arc::clone(&handler_session_manager);
            let refs = Arc::clone(&handler_refs);
            api.on_runtime_mailbox(move |event: RuntimeMailboxEvent, _context: ExtensionContext| {
                let trace = Arc::clone(&trace);
                let session_manager = Arc::clone(&session_manager);
                let refs = Arc::clone(&refs);
                Box::pin(async move {
                    let session_manager = session_manager.lock().unwrap().as_ref().unwrap().clone();
                    let entries = lock_session_manager(&session_manager).get_entries();
                    let accepted_count = refs
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|store_ref| is_mailbox_store_ref_accepted(&entries, store_ref).unwrap())
                        .count();
                    let id = event.message.store_ref.message_id;
                    trace
                        .lock()
                        .unwrap()
                        .push(json!({"id":id,"acceptedCount":accepted_count}));
                    Ok(Some(RuntimeMailboxEventResult {
                        handled: handle_all || id == "first",
                    }))
                })
                    as pi_ai::request::BoxFuture<
                        'static,
                        Result<
                            Option<RuntimeMailboxEventResult>,
                            pi_coding_agent::core::extensions::types::HandlerError,
                        >,
                    >
            })
            .unwrap();
            Box::pin(async { Ok(()) })
        });
        let bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
        let extension = load_extension_from_factory(
            factory,
            &"/fixture".into(),
            bus,
            runtime.clone(),
            &"/fixture/mailbox.rs".into(),
        )
        .await
        .unwrap();
        let env = test_env_with_resources(
            false,
            Vec::new(),
            Some(LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
        )
        .await;
        *session_manager_cell.lock().unwrap() = Some(Arc::clone(&env.session_manager));
        env.session
            .bind_extensions(ExtensionBindings {
                control_db_path: Some(env.control_db.clone().into()),
                ..Default::default()
            })
            .await
            .unwrap();
        env.faux
            .set_responses(vec![faux_assistant_message("done", Default::default()).into()]);
        let ids = [
            enqueue_stored_message(&env, "First 漢😀", "first", None),
            enqueue_stored_message(&env, "Second 漢😀", "second", None),
        ];
        let messages = ids
            .iter()
            .map(|id| read_runtime_mailbox_message(&env.control_db, *id).unwrap().unwrap())
            .collect::<Vec<_>>();
        *refs_cell.lock().unwrap() = messages.iter().map(|message| message.store_ref.clone()).collect();
        let directory = source_dir.path().join(if handle_all { "all" } else { "mixed" });
        std::fs::create_dir(&directory).unwrap();
        let expected = source.request(&json!({"id":1,"op":"deliveryTrace","dir":directory,
            "db":directory.join("control.sqlite"),"messages":messages,"recipientSessionId":session_id(&env),
            "handled":if handle_all{vec!["first","second"]}else{vec!["first"]}}));
        assert_eq!(expected["ok"], true, "{expected}");
        env.session.drain_runtime_coordination().await.unwrap();
        assert_eq!(json!(*trace.lock().unwrap()), expected["output"]["trace"]);
        assert_eq!(
            expected["output"]["trace"],
            json!([{"id":"first","acceptedCount":0},{"id":"second","acceptedCount":1}])
        );
        let prompt = user_texts(&env.session).first().cloned();
        assert_eq!(serde_json::to_value(prompt).unwrap(), expected["output"]["prompt"]);
        assert_eq!(user_texts(&env.session).len(), usize::from(!handle_all));
        let entries = lock_session_manager(&env.session_manager).get_entries();
        let expected_refs = expected["output"]["refs"].as_array().unwrap();
        assert_eq!(expected_refs.len(), 2);
        for reference in expected_refs {
            let store_ref: RuntimeMailboxStoreRef = from_value(&JsValue::from(reference)).unwrap();
            assert!(is_mailbox_store_ref_accepted(&entries, &store_ref).unwrap());
        }
        for id in ids {
            assert!(read_runtime_mailbox_message(&env.control_db, id).unwrap().is_none());
        }
        assert!(!env.session.is_streaming());
    }
}

#[tokio::test]
async fn detached_job_lifecycle_controller_requires_persistence_and_control_db() {
    let env_without_store = test_env(false).await;
    assert!(
        env_without_store
            .session
            .get_detached_job_lifecycle_controller()
            .is_none()
    );
    drop(env_without_store);

    let env = test_env(true).await;
    let store = Arc::clone(env.store.as_ref().expect("multi-agent store"));
    assert!(env.session.get_detached_job_lifecycle_controller().is_some());

    store.set_persistence_session_manager(None);
    assert!(env.session.get_detached_job_lifecycle_controller().is_none());

    let persistence = TestPersistence {
        control_db_path: env.control_db.clone(),
        session_path: session_path(&env),
    };
    store.set_persistence_session_manager(Some(&persistence));
    lock_session_manager(&env.session_manager)
        .set_metadata_control_db_path(None, Default::default())
        .expect("clear control database path");
    assert!(env.session.get_detached_job_lifecycle_controller().is_none());
}

fn detached_completion_session_data(session: &SessionManager) -> JsValue {
    let entries = session.get_entries();
    entries
        .iter()
        .find_map(|entry| {
            let known = entry.known()?;
            match known.as_ref() {
                pi_coding_agent::core::session_manager::KnownSessionEntry::Custom(custom)
                    if custom.custom_type
                        == pi_coding_agent::core::agent_session::DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE =>
                {
                    custom.data.clone()
                }
                _ => None,
            }
        })
        .unwrap_or_else(|| panic!("detached completion custom entry missing: {entries:#?}"))
}

#[test]
fn detached_completion_entry_matches_frozen_field_order_and_session_write() {
    let temp = tempfile::tempdir().expect("temporary directory");
    let mut source = oracle::TsOracle::spawn(
        "agent-session-detached-tools-oracle.ts",
        "packages/coding-agent/src/core/agent-session-detached-tools.ts",
    );
    let frozen_agent = json!({
        "id": "agent_2",
        "lifecycle": "completed",
        "result": {
            "summary": "Detached work completed.",
            "toolCallId": "toolcall-abc"
        }
    });
    let expected = source.request(&json!({"id":1,"operation":"build","agent":frozen_agent}));
    assert_eq!(expected["ok"], true, "{expected}");
    let expected_data_json = expected["output"]["dataJson"].as_str().expect("frozen completion data");
    assert_eq!(
        expected_data_json,
        r#"{"agentId":"agent_2","lifecycle":"completed","toolCallId":"toolcall-abc","summary":"Detached work completed."}"#
    );

    let mut agent = pi_coding_agent::bundled_extensions::agents_core::shared::empty_agent("agent_2");
    agent.lifecycle = AgentLifecycle::Completed;
    agent.result = Some(pi_coding_agent::core::multi_agent_store::AgentResult {
        duration_ms: None,
        file_refs: None,
        summary: Some("Detached work completed.".into()),
        tool_call_id: Some("toolcall-abc".into()),
    });
    let entry = pi_coding_agent::core::agent_session::build_detached_tool_call_completion_entry(Some(&agent))
        .expect("terminal detached completion");
    let rust_data = pi_js_compat::js_json::to_value(&entry).expect("serialize completion data");
    assert_eq!(
        pi_js_compat::js_json::stringify_lossless(&rust_data),
        expected_data_json,
        "Rust completion data must keep the frozen property order"
    );

    let source_write = source.request(&json!({
        "id": 2,
        "operation": "write",
        "dir": temp.path().display().to_string(),
        "agent": frozen_agent
    }));
    assert_eq!(source_write["ok"], true, "{source_write}");
    assert_eq!(source_write["output"]["count"], 1, "{source_write}");
    assert_eq!(source_write["output"]["dataJson"], expected["output"]["dataJson"]);
    let session_file = source_write["output"]["sessionFile"]
        .as_str()
        .expect("TypeScript session file");
    let rust_session =
        SessionManager::open(&JsString::from(session_file), None, None).expect("Rust opens TypeScript session");
    let rust_data = detached_completion_session_data(&rust_session);
    assert_eq!(
        pi_js_compat::js_json::stringify_lossless(&rust_data),
        expected_data_json,
        "Rust must read the TypeScript custom-entry data exactly"
    );
}

#[tokio::test(start_paused = true)]
async fn detached_completion_mail_is_persisted_once_for_frozen_session_reader() {
    let mut source = oracle::TsOracle::spawn(
        "agent-session-detached-tools-oracle.ts",
        "packages/coding-agent/src/core/agent-session-detached-tools.ts",
    );
    let frozen_agent = json!({
        "id": "agent_2",
        "lifecycle": "completed",
        "result": {
            "summary": "Detached work completed.",
            "toolCallId": "toolcall-abc"
        }
    });
    let expected = source.request(&json!({"id":1,"operation":"build","agent":frozen_agent}));
    assert_eq!(expected["ok"], true, "{expected}");

    let env = test_env(true).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    let store = Arc::clone(env.store.as_ref().expect("multi-agent store"));
    let _parent = reserve_agent(&store, &env, "agent_1", None);
    let child = reserve_agent(&store, &env, "agent_2", Some("agent_1"));
    let child_id = child.id.clone();
    let ownership = pi_coding_agent::core::session_control_db::read_multi_agent_runtime_ownership(
        &env.control_db,
        session_path(&env),
        &child_id,
    )
    .expect("read child runtime ownership")
    .expect("child runtime ownership");
    let finalized = create_lifecycle_coordinator(&store)
        .expect("lifecycle coordinator")
        .finalize_child(
            &pi_coding_agent::core::lifecycle_coordinator::FinalizeChildCommandInput {
                agent: child,
                ownership,
                error: None,
                result: Some(pi_coding_agent::core::multi_agent_store::AgentResult {
                    duration_ms: None,
                    file_refs: None,
                    summary: Some("Detached work completed.".into()),
                    tool_call_id: Some("toolcall-abc".into()),
                }),
                terminal_lifecycle: "completed".to_owned(),
            },
        )
        .expect("finalize detached child");
    let pi_coding_agent::core::lifecycle_coordinator::LifecycleCommandResult::Ok { agent } = finalized else {
        panic!("child finalization failed: {finalized:?}");
    };
    store
        .publish_lifecycle_coordinator_snapshot(&agent)
        .expect("publish terminal child snapshot");

    for message_id in ["detached-completion-one", "detached-completion-two"] {
        let session_file = session_path(&env);
        upsert_multi_agent_mailbox_message(
            &env.control_db,
            &session_file,
            message_id,
            &pi_js_compat::js_json!({
                "body": "Detached worker completed",
                "fromAgentId": child_id,
                "id": message_id,
                "kind": "message",
                "status": "pending",
                "toAgentId": "agent_1"
            }),
        )
        .expect("persist mailbox message");
        enqueue_runtime_mailbox_message(
            &env.control_db,
            &EnqueueRuntimeMailboxMessageInput {
                recipient_host: None,
                kind: RuntimeMailboxMessageKind::Message,
                recipient: RuntimeMailboxAddress {
                    agent_id: Some("agent_1".into()),
                    session_id: session_id(&env),
                },
                sender: RuntimeMailboxAddress {
                    agent_id: Some(child_id.clone()),
                    session_id: session_id(&env),
                },
                store_ref: RuntimeMailboxStoreRef {
                    message_id: message_id.into(),
                    session_path: session_file,
                },
            },
        )
        .expect("enqueue runtime mailbox message");
    }
    env.faux.set_responses(vec![
        faux_assistant_message("completion received", Default::default()).into(),
    ]);
    env.session
        .drain_runtime_coordination()
        .await
        .expect("drain completion mailbox messages");

    let transcript_path = pi_js_compat::js_json::encode_node_utf8(&session_path(&env));
    let transcript = std::fs::read_to_string(transcript_path).expect("read persisted transcript");
    let entry_count = transcript
        .lines()
        .filter(|line| line.contains(r#""customType":"detached_tool_call_completion""#))
        .count();
    assert_eq!(entry_count, 1, "{transcript}");
    let frozen_read = source.request(&json!({
        "id": 2,
        "operation": "read",
        "sessionFile": pi_js_compat::js_json::encode_node_utf8(&session_path(&env))
    }));
    assert_eq!(frozen_read["ok"], true, "{frozen_read}");
    assert_eq!(frozen_read["output"]["count"], 1, "{frozen_read}");
    assert_eq!(
        frozen_read["output"]["dataJson"], expected["output"]["dataJson"],
        "frozen SessionManager must read the Rust-written completion entry exactly"
    );
}
