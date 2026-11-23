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

const LARGE_TRANSCRIPT_BYTES: usize = 200 * 1024 * 1024;
const LARGE_TRANSCRIPT_ENTRIES: usize = 1024;
const LARGE_TRANSCRIPT_PADDING_CHARS: usize = 1800;

fn append_large_transcript(session_path: &JsString) -> usize {
    use std::io::Write;

    let padding = "x".repeat(LARGE_TRANSCRIPT_PADDING_CHARS);
    let mut chunk = Vec::new();
    for index in 0..LARGE_TRANSCRIPT_ENTRIES {
        let entry = serde_json::json!({
            "type": "message",
            "id": format!("padding-{index}"),
            "parentId": index.checked_sub(1).map(|parent| format!("padding-{parent}")),
            "timestamp": "2026-11-23T00:00:00.000Z",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "thinking", "thinking": format!("Checking the resolver output {index}. {padding}")},
                    {"type": "text", "text": format!("Rerun the navigation probe {index}.")},
                    {
                        "type": "toolCall",
                        "id": format!("call-{index}"),
                        "name": "bash",
                        "arguments": {"command": format!("cargo test navigation_{index}"), "timeout": 600}
                    }
                ],
                "api": "openai-codex-responses",
                "provider": "openai-codex",
                "model": "gpt-6.1-terra",
                "usage": {"input": 1200, "output": 340, "cacheRead": 280000, "cacheWrite": 0, "totalTokens": 281540},
                "stopReason": "toolUse",
                "timestamp": 1761660000000u64
            }
        });
        serde_json::to_writer(&mut chunk, &entry).expect("serialize transcript padding");
        chunk.push(b'\n');
    }
    let mut transcript = std::fs::OpenOptions::new()
        .append(true)
        .open(pi_js_compat::js_json::encode_node_utf8(session_path))
        .expect("open recipient transcript");
    let mut bytes_written = 0;
    while bytes_written < LARGE_TRANSCRIPT_BYTES {
        transcript.write_all(&chunk).expect("pad recipient transcript");
        bytes_written += chunk.len();
    }
    transcript.sync_all().expect("sync recipient transcript");
    bytes_written
}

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

#[tokio::test(start_paused = true)]
async fn mailbox_interceptor_failure_releases_unaccepted_claim() {
    let runtime = create_extension_runtime();
    let factory: ExtensionFactory = Arc::new(|api| {
        api.on_runtime_mailbox(|_event: RuntimeMailboxEvent, _context: ExtensionContext| {
            Box::pin(async {
                Err(pi_coding_agent::core::extensions::types::HandlerError::new(
                    "mailbox interceptor failed",
                ))
            })
                as pi_ai::request::BoxFuture<
                    'static,
                    Result<Option<RuntimeMailboxEventResult>, pi_coding_agent::core::extensions::types::HandlerError>,
                >
        })
        .expect("register mailbox interceptor");
        Box::pin(async { Ok(()) })
    });
    let bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    let extension = load_extension_from_factory(
        factory,
        &"/fixture".into(),
        bus,
        runtime.clone(),
        &"/fixture/mailbox-error.rs".into(),
    )
    .await
    .expect("load error interceptor");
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
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind mailbox");
    let id = enqueue_stored_message(&env, "fail before acceptance", "before-acceptance", None);

    let error = env.session.drain_runtime_coordination().await.unwrap_err();

    assert_eq!(error.message(), &JsString::from("mailbox interceptor failed"));
    assert_eq!(
        read_runtime_mailbox_message(&env.control_db, id)
            .unwrap()
            .unwrap()
            .status,
        RuntimeMailboxMessageStatus::Pending
    );
    assert!(user_texts(&env.session).is_empty());
}

#[tokio::test(start_paused = true)]
async fn mailbox_provider_failure_after_acceptance_keeps_message_delivered() {
    use pi_ai::providers::faux::FauxResponseStep;

    let env = test_env(false).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind mailbox");
    let response: pi_ai::providers::faux::FauxResponseFactory =
        Arc::new(|_, _, _, _| Box::pin(async { Err(pi_ai::request::CallbackError::new("turn failed later")) }));
    env.faux.set_responses(vec![FauxResponseStep::Factory(response)]);
    let id = enqueue_stored_message(&env, "accepted then failed", "after-acceptance", None);

    env.session
        .drain_runtime_coordination()
        .await
        .expect("record provider failure as assistant error");

    assert_eq!(
        env.session.agent().error_message(),
        Some(JsString::from("turn failed later"))
    );
    assert!(read_runtime_mailbox_message(&env.control_db, id).unwrap().is_none());
    assert_receipts_accepted(&env, &[mailbox_store_ref(&env, "after-acceptance")]);
}

#[tokio::test(start_paused = true)]
async fn accepted_mailbox_delivery_does_not_reopen_a_large_transcript() {
    let env = test_env(false).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind mailbox");
    let session_path = session_path(&env);
    lock_session_manager(&env.session_manager)
        .persist_for_recovery()
        .expect("persist recipient session before padding");
    let padded_bytes = append_large_transcript(&session_path);
    assert!(padded_bytes >= LARGE_TRANSCRIPT_BYTES);
    env.faux
        .set_responses(vec![faux_assistant_message("done", Default::default()).into()]);
    let id = enqueue_stored_message(&env, "child finished", "large-transcript", None);
    let started_at = std::time::Instant::now();

    env.session
        .drain_runtime_coordination()
        .await
        .expect("deliver accepted message");

    let elapsed = started_at.elapsed();
    assert!(elapsed < Duration::from_millis(150), "delivery took {elapsed:?}");
    assert!(read_runtime_mailbox_message(&env.control_db, id).unwrap().is_none());
    assert_receipts_accepted(&env, &[mailbox_store_ref(&env, "large-transcript")]);
}
