use super::finalize::oracle;
use super::*;
use pi_coding_agent::bundled_extensions::pyrun::detached_bridge::{
    EnqueueDetachedPyrunBridgeRequestInput, enqueue_detached_pyrun_bridge_request,
};
use pi_coding_agent::bundled_extensions::pyrun::index::{
    PyrunExtensionOptions, PyrunPiRequestHandler, install_pyrun_extension,
};
use pi_coding_agent::core::detached_job_runner::{
    DetachedJobAgentType, DetachedJobLifecycleController, DetachedJobLifecycleControllerOptions, DetachedJobOwnership,
    RegisterDetachedJobInput, create_detached_job_terminal_input,
};
use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
use pi_coding_agent::core::extensions::types::{
    ExtensionContext, LoadExtensionsResult, RuntimeMailboxEvent, RuntimeMailboxEventResult,
};
use pi_coding_agent::core::extensions::{ExtensionFactory, create_extension_runtime, load_extension_from_factory};
use pi_coding_agent::core::runtime_mailbox_transcript::is_mailbox_store_ref_accepted;
use pi_coding_agent::core::session_control_db::{
    DetachedJobOutcome, DetachedJobOwnershipIdentity, FinalizeDetachedJobInput, FinalizeDetachedJobResult,
    RuntimeMailboxMessage, RuntimeMailboxStoreRef, finalize_detached_job, list_runtime_mailbox_messages,
    read_multi_agent_agent,
};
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
        let factory = mailbox_interceptor_factory(handler_trace, handler_session_manager, handler_refs, handle_all);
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

fn mailbox_interceptor_factory(
    handler_trace: Arc<std::sync::Mutex<Vec<Value>>>,
    handler_session_manager: Arc<std::sync::Mutex<Option<SharedSessionManager>>>,
    handler_refs: Arc<std::sync::Mutex<Vec<RuntimeMailboxStoreRef>>>,
    handle_all: bool,
) -> ExtensionFactory {
    Arc::new(move |api| {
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
                    Result<Option<RuntimeMailboxEventResult>, pi_coding_agent::core::extensions::types::HandlerError>,
                >
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    })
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

struct PyrunMailboxFixture {
    env: TestEnv,
    controller: DetachedJobLifecycleController,
    dispatched: Arc<std::sync::Mutex<Vec<JsValue>>>,
}

impl PyrunMailboxFixture {
    async fn new() -> Self {
        let dispatched = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = dispatched.clone();
        let runtime = create_extension_runtime();
        let factory: ExtensionFactory = Arc::new(move |api| {
            let recorded = recorded.clone();
            let options = PyrunExtensionOptions {
                pi_request_handlers: vec![PyrunPiRequestHandler {
                    dispatch: Arc::new(move |request, _, _, _| {
                        recorded.lock().unwrap().push(request.params);
                        Box::pin(async { Ok(Some(JsValue::String("dispatched".into()))) })
                    }),
                    dispose: None,
                }],
                ..Default::default()
            };
            // Register the real mailbox hook without requiring an installed Python runner.
            let command = pi_js_compat::process_env::get("PI_PYRUN_RUNNER_COMMAND");
            pi_js_compat::process_env::set("PI_PYRUN_RUNNER_COMMAND", "/bin/true");
            let installed = install_pyrun_extension(api, options);
            match command {
                Some(command) => pi_js_compat::process_env::set("PI_PYRUN_RUNNER_COMMAND", &command),
                None => pi_js_compat::process_env::remove("PI_PYRUN_RUNNER_COMMAND"),
            }
            Box::pin(async move { installed })
        });
        let extension = load_extension_from_factory(
            factory,
            &"/fixture".into(),
            Arc::new(EventBusController::new()),
            runtime.clone(),
            &"/fixture/pyrun.rs".into(),
        )
        .await
        .expect("load Pyrun extension");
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
        env.faux
            .set_responses(vec![faux_assistant_message("done", Default::default()).into()]);
        let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
        store.set_persistence_session_manager(Some(&TestPersistence {
            control_db_path: env.control_db.clone(),
            session_path: session_path(&env),
        }));
        let controller = DetachedJobLifecycleController::new(DetachedJobLifecycleControllerOptions {
            artifact_root: env.cwd.clone().into(),
            control_db_path: env.control_db.clone().into(),
            coordinator: create_lifecycle_coordinator(&store).expect("lifecycle coordinator"),
            owner_agent_id: None,
            owner_session_id: session_id(&env),
            session_path: session_path(&env),
            store,
            write_bash_launch_manifest: None,
        });
        Self {
            env,
            controller,
            dispatched,
        }
    }

    fn register_job(&self, job_id: &str) -> DetachedJobOwnership {
        self.controller
            .register(&RegisterDetachedJobInput {
                agent_type: DetachedJobAgentType::Pyrun,
                cwd: self.env.cwd.clone().into(),
                display_name: "Pyrun evaluation".into(),
                job_id: job_id.into(),
                process_identity: pi_coding_agent::core::runtime_process::read_process_identity(std::process::id())
                    .expect("runner process identity"),
                worker_handle_id: "pyrun".into(),
                tool_call_id: Some("pyrun-call".into()),
                detached: Some(true),
                file_refs: None,
            })
            .expect("register detached Pyrun job")
    }

    fn enqueue_request(&self, identity: &DetachedJobOwnershipIdentity) -> RuntimeMailboxMessage {
        let owner_session_id = session_id(&self.env);
        let request_id = enqueue_detached_pyrun_bridge_request(EnqueueDetachedPyrunBridgeRequestInput {
            control_db_path: self.env.control_db.clone().into(),
            identity: identity.clone(),
            method: "test.record".into(),
            params: JsValue::String(identity.job_id.clone()),
            runner_address: RuntimeMailboxAddress {
                agent_id: Some(identity.job_id.clone()),
                session_id: owner_session_id.clone(),
            },
            session_path: session_path(&self.env),
            tool_call_id: Some("pyrun-call".into()),
            supervisor_address: RuntimeMailboxAddress {
                agent_id: None,
                session_id: owner_session_id,
            },
        })
        .expect("enqueue bridge request");
        let message_id = pi_js_compat::js_format!("pyrun-request:{}:{}", identity.job_id, request_id);
        list_runtime_mailbox_messages(&self.env.control_db)
            .unwrap()
            .into_iter()
            .find(|message| message.store_ref.message_id == message_id)
            .expect("durable queued bridge request")
    }

    fn abort_job(&self, job: &DetachedJobOwnership) {
        std::fs::write(pi_js_compat::js_json::encode_node_utf8(&job.artifacts.output_path), "").unwrap();
        let terminal = create_detached_job_terminal_input(
            &job.artifacts,
            &job.identity,
            DetachedJobOutcome::Aborted { reason: None },
            &pi_coding_agent::utils::iso_time::now_iso_string().into(),
            Some(10),
            Some(&"pyrun-call".into()),
        )
        .expect("build terminal outcome");
        let result = finalize_detached_job(
            &self.env.control_db,
            &FinalizeDetachedJobInput {
                session_path: session_path(&self.env),
                terminal,
            },
        )
        .unwrap();
        assert!(matches!(result, FinalizeDetachedJobResult::Ok { .. }), "{result:?}");
        let persisted = read_multi_agent_agent(&self.env.control_db, &session_path(&self.env), &job.identity.job_id)
            .unwrap()
            .expect("persisted job");
        assert_eq!(persisted.lifecycle, AgentLifecycle::Aborted);
    }

    fn responses_to(&self, request: &RuntimeMailboxMessage) -> Vec<RuntimeMailboxMessage> {
        let request =
            pi_coding_agent::bundled_extensions::pyrun::detached_bridge::parse_detached_pyrun_bridge_request(request)
                .expect("parse queued request");
        let message_id = pi_js_compat::js_format!("pyrun-response:{}:{}", request.identity.job_id, request.request_id);
        list_runtime_mailbox_messages(&self.env.control_db)
            .unwrap()
            .into_iter()
            .filter(|message| message.store_ref.message_id == message_id)
            .collect()
    }
}

#[tokio::test(start_paused = true)]
async fn detached_pyrun_bridge_consumes_own_request_aborted_before_delivery() {
    let fixture = PyrunMailboxFixture::new().await;
    let job = fixture.register_job("pyrun_1");
    assert_eq!(job.agent.lifecycle, AgentLifecycle::Running);
    let request = fixture.enqueue_request(&job.identity);
    assert_eq!(request.status, RuntimeMailboxMessageStatus::Pending);
    fixture.abort_job(&job);
    let next_job = fixture.register_job("pyrun_2");
    let next_request = fixture.enqueue_request(&next_job.identity);

    fixture
        .env
        .session
        .drain_runtime_coordination()
        .await
        .expect("consume the aborted job's queued request without blocking the following live request");

    assert!(
        read_runtime_mailbox_message(&fixture.env.control_db, request.id)
            .unwrap()
            .is_none()
    );
    assert!(
        read_runtime_mailbox_message(&fixture.env.control_db, next_request.id)
            .unwrap()
            .is_none()
    );
    assert_receipts_accepted(
        &fixture.env,
        &[request.store_ref.clone(), next_request.store_ref.clone()],
    );
    assert!(fixture.responses_to(&request).is_empty());
    assert_eq!(
        *fixture.dispatched.lock().unwrap(),
        vec![JsValue::String(next_job.identity.job_id)]
    );
    assert_eq!(fixture.responses_to(&next_request).len(), 1);

    fixture.env.session.drain_runtime_coordination().await.unwrap();
    assert!(fixture.responses_to(&request).is_empty());
    assert_eq!(fixture.dispatched.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn detached_pyrun_bridge_rejects_mismatched_ownership_even_after_abort() {
    let fixture = PyrunMailboxFixture::new().await;
    let job = fixture.register_job("pyrun_1");
    let mut stale = job.identity.clone();
    stale.process_identity.start_time_ticks += 1;
    let request = fixture.enqueue_request(&stale);
    fixture.abort_job(&job);

    let error = fixture.env.session.drain_runtime_coordination().await.unwrap_err();

    assert!(
        error
            .message()
            .starts_with("Detached Pyrun bridge request is stale or foreign:")
    );
    let queued = read_runtime_mailbox_message(&fixture.env.control_db, request.id)
        .unwrap()
        .expect("rejected request remains queued");
    assert_eq!(queued.status, RuntimeMailboxMessageStatus::Pending);
    let entries = lock_session_manager(&fixture.env.session_manager).get_entries();
    assert!(!is_mailbox_store_ref_accepted(&entries, &request.store_ref).unwrap());
    assert!(fixture.dispatched.lock().unwrap().is_empty());
    assert!(fixture.responses_to(&request).is_empty());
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

    enqueue_duplicate_detached_completion(&env, &child_id);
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

fn enqueue_duplicate_detached_completion(env: &TestEnv, child_id: &JsString) {
    for message_id in ["detached-completion-one", "detached-completion-two"] {
        let session_file = session_path(env);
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
                    session_id: session_id(env),
                },
                sender: RuntimeMailboxAddress {
                    agent_id: Some(child_id.clone()),
                    session_id: session_id(env),
                },
                store_ref: RuntimeMailboxStoreRef {
                    message_id: message_id.into(),
                    session_path: session_file,
                },
            },
        )
        .expect("enqueue runtime mailbox message");
    }
}

#[tokio::test(start_paused = true)]
async fn delivers_fresh_channel_post_before_newer_expired_relay_tail() {
    use pi_coding_agent::core::host_relay_store::{RelayChannelFrame, import_relay_channel};
    use pi_coding_agent::core::runtime_coordination_format::format_shared_channel_prompt;
    use pi_coding_agent::core::session_control_db::{
        MAILBOX_MESSAGE_RETENTION_MS, PostSharedChannelMessageInput, initialize_shared_channel_cursor_at_tail,
        list_shared_channel_messages_after, post_shared_channel_message, read_shared_channel_cursor,
        read_shared_channel_tail, with_control_db,
    };
    use pi_js_compat::js_json::JsValue;

    let env = test_env(false).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind shared-channel database");
    let recipient = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session_id(&env),
    };
    let initial_cursor = initialize_shared_channel_cursor_at_tail(&env.control_db, &recipient).unwrap();
    let fresh_id = post_shared_channel_message(
        &env.control_db,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                agent_id: None,
                session_id: "sender-session-1".into(),
            },
            body: "Pause writes to /shared/active-index.".into(),
        },
    )
    .unwrap();
    let now = pi_js_compat::date::js_now_millis() as i64;
    import_relay_channel(
        &JsString::from(&env.control_db),
        &RelayChannelFrame {
            origin_host: "agent-server".into(),
            origin_id: 7,
            sender_session_id: "remote-session".into(),
            sender_agent_id: None,
            body: "Release /shared/old-index.".into(),
            created_at: pi_coding_agent::utils::iso_time::format_iso_millis(now + MAILBOX_MESSAGE_RETENTION_MS).into(),
        },
    )
    .unwrap();
    let tail_id = read_shared_channel_tail(&env.control_db).unwrap();
    assert!(initial_cursor < fresh_id);
    assert!(fresh_id < tail_id);

    let expired_at = pi_coding_agent::utils::iso_time::format_iso_millis(now - MAILBOX_MESSAGE_RETENTION_MS - 1);
    let updated_rows = with_control_db(&JsString::from(&env.control_db), |db| {
        Ok(db.execute(
            "UPDATE shared_channel_messages SET created_at = ? WHERE id = ?",
            rusqlite::params![expired_at, tail_id],
        )?)
    })
    .unwrap();
    assert_eq!(updated_rows, 1);
    let fresh_messages =
        list_shared_channel_messages_after(&env.control_db, initial_cursor, i64::MAX, tail_id).unwrap();
    assert_eq!(fresh_messages.len(), 1);
    assert_eq!(fresh_messages[0].id, fresh_id);
    let expected_prompt = format_shared_channel_prompt(&fresh_messages, recipient.session_id.clone());
    let shared_channel_type = JsString::from("shared_channel");

    env.faux
        .set_responses(vec![faux_assistant_message("channel reply", Default::default()).into()]);
    env.session.drain_runtime_coordination().await.unwrap();
    env.session.agent().wait_for_idle().await;

    let delivered = env.session.messages().iter().any(|message| {
        let AgentMessage::Custom(custom) = message else {
            return false;
        };
        custom.get("customType").and_then(JsValue::as_string) == Some(&shared_channel_type)
            && custom.get("content").and_then(JsValue::as_string) == Some(&expected_prompt)
    });
    assert!(delivered, "fresh channel prompt missing: {:#?}", env.session.messages());
    assert_eq!(
        read_shared_channel_cursor(&env.control_db, &recipient).unwrap(),
        Some(tail_id)
    );
}
