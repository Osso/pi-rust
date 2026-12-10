use super::*;

#[tokio::test]
async fn rejected_child_spawn_tool_call_does_not_mirror_lifecycle_notifications_into_the_child_mailbox() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child_session_dir = test._dir.path().join("child-sessions").display().to_string();
    let mut child_session = SessionManager::create(
        &JsString::from(&test.cwd),
        Some(&JsString::from(&child_session_dir)),
        None,
    )
    .expect("child session");
    let control_db_path = JsString::from(&test.control_db_path);
    child_session
        .set_metadata_control_db_path(Some(&control_db_path), Default::default())
        .expect("child control database");
    child_session.persist_for_recovery().expect("persist child session");
    let child_session_id = child_session.get_session_id().to_owned();
    let requester = seed_child_named_under_parent(
        &store,
        &test,
        "requester",
        &child_session_id.to_utf8().expect("scalar session ID"),
        "Requester",
        "main".into(),
        false,
    );
    let (_runner, ctx) = test_context_with_extensions(
        &test,
        Arc::new(Mutex::new(child_session)),
        None,
        Some(requester.id.to_utf8().expect("scalar requester ID")),
        true,
        Vec::new(),
        Some(Arc::clone(&store)),
    )
    .await;
    let options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        runtime_handles: Some(create_multi_agent_runtime_handles()),
        ..Default::default()
    };
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result = multi_agent_extension(pi, &options);
            Box::pin(async move { result })
        }),
        &JsString::from(&test.cwd),
        Arc::new(EventBusController::new()),
        create_extension_runtime(),
        &JsString::from("<first-party:agents-core>"),
    )
    .await
    .expect("child agents-core extension");
    let execute = extension
        .read()
        .tools
        .get("spawn_agent")
        .expect("spawn tool")
        .definition
        .execute
        .clone();
    assert!(
        execute(
            "invalid-consultation".to_owned(),
            json!({"prompt": "work"}),
            None,
            None,
            Some(ctx)
        )
        .await
        .is_err(),
        "child calls without explore type must fail"
    );

    let mut terminal_notice = seed_explore_consultation_under_parent(
        &store,
        &requester.id,
        "consultation-notice",
        &child_session_id,
        &test.cwd,
    );
    terminal_notice.lifecycle = AgentLifecycle::Completed;
    terminal_notice.revision += 1;
    store
        .publish_terminal_outbox_snapshot(&terminal_notice)
        .expect("publish terminal notice");

    let runtime_messages = list_runtime_mailbox_messages(&test.control_db_path).expect("runtime messages");
    assert!(!runtime_messages.iter().any(|message| {
        message.recipient.session_id == child_session_id && message.recipient.agent_id.as_ref() == Some(&requester.id)
    }));
}

#[test]
fn rename_agent_store_validates_before_lookup_and_requires_persistence() {
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let missing_id = JsString::from("missing");
    let validation_error = "Agent display name must be non-blank and contain no control or line separator characters";
    for invalid_name in [
        "",
        " \u{00a0}\u{feff}",
        "a\u{0000}b",
        "a\u{0085}b",
        "a\u{2028}b",
        "a\u{2029}b",
    ] {
        let error = store
            .rename_agent(&missing_id, &JsString::from(invalid_name))
            .unwrap_err();
        assert_eq!(error.message(), validation_error);
    }

    assert_eq!(
        store.rename_agent(&missing_id, &JsString::from("New name")).unwrap(),
        AgentTranscriptCommandResult::NotFound {
            agent_id: missing_id.clone()
        }
    );

    let in_memory_store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let agent = empty_agent("agent_in_memory");
    in_memory_store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    let error = in_memory_store
        .rename_agent(&agent.id, &JsString::from("New name"))
        .unwrap_err();
    assert_eq!(error.message(), "Renaming an agent requires a persisted store");
}

#[test]
fn rename_agent_rejects_a_missing_persisted_row() {
    let test = test_dir();
    let store = MultiAgentStore::new(MultiAgentStoreOptions::default());
    let persistence = TestPersistence {
        control_db_path: test.control_db_path.clone(),
        session_path: test.session_path,
    };
    store.set_persistence_session_manager(Some(&persistence));
    let agent = empty_agent("agent_missing_persisted_row");
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();

    let error = store.rename_agent(&agent.id, &JsString::from("New name")).unwrap_err();
    assert_eq!(
        error.message(),
        "Persisted agent agent_missing_persisted_row metadata update was rejected"
    );
    assert_eq!(store.get_agent(&agent.id).unwrap().display_name, agent.display_name);
}

#[test]
fn rename_agent_propagates_clock_failure_before_persistence() {
    let test = test_dir();
    let store = MultiAgentStore::new(MultiAgentStoreOptions {
        now: Some(Arc::new(|| Err(CallbackError::new("clock failure")))),
    });
    let persistence = TestPersistence {
        control_db_path: test.control_db_path.clone(),
        session_path: test.session_path.clone(),
    };
    store.set_persistence_session_manager(Some(&persistence));
    let agent = empty_agent("agent_clock_failure");
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();

    let error = store.rename_agent(&agent.id, &JsString::from("New name")).unwrap_err();
    assert_eq!(error.message(), "clock failure");
    assert_eq!(store.get_agent(&agent.id).unwrap().display_name, agent.display_name);
    assert!(
        read_multi_agent_agent(&test.control_db_path, &test.session_path, &agent.id)
            .expect("read persisted agent")
            .is_none()
    );
}

#[tokio::test]
async fn rename_agent_tool_guards_child_context_and_store_presence() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_child_named(
        &store,
        &test,
        "agent_rename_guard",
        "rename-guard-session",
        "Original task",
    );
    let params = |agent_id: &str, display_name: &str| RenameAgentParams {
        agent_id: agent_id.into(),
        display_name: display_name.into(),
    };

    let (_runner, child_context) = test_context_with_store(
        &test,
        Some(Arc::clone(&store)),
        Some(child.id.to_utf8().expect("agent id is scalar")),
        false,
    )
    .await;
    let error = rename_agent(&child_context, params("agent_rename_guard", "Changed")).unwrap_err();
    assert_eq!(error.to_string(), "rename_agent is controlled by the main thread");

    let (_runner, required_context) = test_context_with_store(&test, None, None, true).await;
    let error = rename_agent(&required_context, params("agent_rename_guard", "Changed")).unwrap_err();
    assert_eq!(error.to_string(), "rename_agent is controlled by the main thread");

    let (_runner, missing_store_context) = test_context_with_store(&test, None, None, false).await;
    let error = rename_agent(&missing_store_context, params("agent_rename_guard", "Changed")).unwrap_err();
    assert_eq!(error.to_string(), "rename_agent requires a multi-agent store");

    let (_runner, main_context) = test_context_with_store(&test, Some(Arc::clone(&store)), None, false).await;
    let error = rename_agent(&main_context, params("missing", "Changed")).unwrap_err();
    assert_eq!(error.to_string(), "Agent not found: missing");
    assert_eq!(store.get_agent(&child.id).unwrap().display_name, "Original task");
}

#[tokio::test]
async fn rename_agent_tool_trims_name_and_preserves_child_identity() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_child_named(
        &store,
        &test,
        "agent_rename_success",
        "rename-success-session",
        "Original task",
    );
    let updates = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&updates);
    let _subscription = store.subscribe_agent_updates(move |previous, current| {
        observed.lock().expect("update observations").push((
            previous.expect("rename updates an existing agent").display_name.clone(),
            current.display_name.clone(),
        ));
        Ok(())
    });
    let (_runner, context) = test_context_with_store(&test, Some(Arc::clone(&store)), None, false).await;
    let result = rename_agent(
        &context,
        RenameAgentParams {
            agent_id: child.id.clone(),
            display_name: "  Renamed task  ".into(),
        },
    )
    .expect("rename tool");

    let agent_id = child.id.to_utf8().expect("agent id is scalar");
    assert_eq!(
        text(&result).to_utf8().expect("result text is scalar"),
        format!("Renamed {agent_id} to \"Renamed task\".")
    );
    let details = result.details.as_ref().expect("tool details");
    let expected_name = JsString::from("Renamed task");
    assert_eq!(details["agentId"].as_string(), Some(&child.id));
    assert_eq!(details["displayName"].as_string(), Some(&expected_name));

    let updated = store.get_agent(&child.id).expect("renamed child");
    assert_eq!(updated.id, child.id);
    assert_eq!(updated.display_name, expected_name);
    assert_eq!(updated.lifecycle, child.lifecycle);
    assert_eq!(updated.transcript, child.transcript);
    assert_eq!(updated.model, child.model);
    assert_eq!(updated.updated_at, child.updated_at);
    assert_eq!(
        updates.lock().expect("update observations").as_slice(),
        &[(child.display_name.clone(), expected_name.clone())]
    );
    let persisted = read_multi_agent_agent(&test.control_db_path, &test.session_path, &child.id)
        .expect("read persisted agent")
        .expect("persisted child");
    assert_eq!(persisted.display_name, expected_name);
    assert_eq!(persisted.transcript, child.transcript);
    let listing = list_agents(&store, &ListAgentsParams::default()).expect("list renamed agent");
    let listing_text = text(&listing).to_utf8().expect("agent list text is scalar");
    assert!(listing_text.contains(&format!("id={agent_id}")));
    assert!(listing_text.contains("Renamed task"));
    assert_eq!(
        store.list_agents().iter().filter(|agent| agent.id == child.id).count(),
        1
    );

    let mut completed = updated;
    completed.lifecycle = AgentLifecycle::Completed;
    completed.result = Some(AgentResult {
        duration_ms: None,
        file_refs: None,
        summary: Some("Finished".into()),
        tool_call_id: None,
    });
    store
        .publish_terminal_outbox_snapshot(&completed)
        .expect("publish renamed child completion");
    let notifications = store
        .list_pending_lifecycle_notifications_for_agent(&child.id, LifecycleNotificationLifecycle::Completed)
        .expect("list completion notifications");
    assert_eq!(notifications.len(), 1);
    assert_eq!(
        notifications[0].body.as_ref(),
        Some(&JsString::from("Renamed task completed: Finished"))
    );
}

#[test]
fn renaming_terminal_agent_preserves_completion_age_and_restores_name() {
    let test = test_dir();
    let persistence = TestPersistence {
        control_db_path: test.control_db_path.clone(),
        session_path: test.session_path.clone(),
    };
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let agent_id = JsString::from("agent_terminal_rename");
    let terminal_agent = json!({
        "id": agent_id,
        "parentId": "main",
        "displayName": "Completed task",
        "agentType": "implement",
        "lifecycle": "completed",
        "revision": 2,
        "createdAt": now,
        "updatedAt": now,
        "cwd": test.cwd,
        "permission": {"policy": "on-request", "narrowed": true},
        "result": {"summary": "done"}
    });
    bootstrap_multi_agent_agent(&test.control_db_path, &test.session_path, &agent_id, &terminal_agent)
        .expect("persist terminal agent");
    let store = MultiAgentStore::from_session_manager(&persistence, MultiAgentStoreOptions::default())
        .expect("restore terminal agent");
    let before = store.get_agent(&agent_id).expect("terminal agent");

    let result = store.rename_agent(&agent_id, &JsString::from("  Renamed task  "));
    let AgentTranscriptCommandResult::Ok(renamed) = result.expect("rename terminal agent") else {
        panic!("terminal agent was not renamed");
    };
    assert_eq!(renamed.display_name, "Renamed task");
    assert_eq!(renamed.lifecycle, before.lifecycle);
    assert_eq!(renamed.created_at, before.created_at);
    assert_eq!(renamed.updated_at, before.updated_at);
    assert_eq!(renamed.result, before.result);

    let persisted = read_multi_agent_agent(&test.control_db_path, &test.session_path, &agent_id)
        .expect("read persisted terminal agent")
        .expect("persisted terminal agent");
    assert_eq!(persisted.display_name, renamed.display_name);
    assert_eq!(persisted.updated_at, before.updated_at);
    let restored = MultiAgentStore::from_session_manager(&persistence, MultiAgentStoreOptions::default())
        .expect("restore renamed terminal agent");
    assert_eq!(restored.get_agent(&agent_id).expect("restored agent"), *renamed);
}

#[tokio::test]
async fn background_command_reports_unavailable_and_validation_errors() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let ui = Arc::new(RecordingUi::default());
    let mut options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    };
    options.runtime_handles = Some(create_multi_agent_runtime_handles());
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let options = options.clone();
            let result = multi_agent_extension(pi, &options);
            Box::pin(async move { result })
        }),
        &JsString::from(&(test.cwd)),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        create_extension_runtime(),
        &JsString::from("<first-party:agents-core>"),
    )
    .await
    .expect("extension");
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session"),
    ));
    let (runner, _ctx) = test_context_with_extensions(
        &test,
        session_manager,
        Some(ui.clone() as Arc<dyn ExtensionUiContext>),
        None,
        false,
        vec![extension],
        None,
    )
    .await;
    let command = runner.get_command("bg").expect("bg command").handler;
    command(String::new().into(), runner.create_command_context())
        .await
        .expect("bg command");
    let notifications = ui.notifications.lock().expect("notifications").clone();
    assert_eq!(
        notifications[0],
        (
            JsString::from("Background jobs are unavailable: no child session runtime is configured."),
            Some(NotifyType::Error)
        )
    );
}

#[tokio::test]
async fn jobs_command_lists_background_agents() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let ui = Arc::new(RecordingUi::default());
    let (_runner, ctx) = test_context(&test, Some(ui.clone() as Arc<dyn ExtensionUiContext>), None, false).await;
    let command_ctx = pi_coding_agent::core::extensions::types::ExtensionCommandContext { context: ctx };
    pi_coding_agent::bundled_extensions::agents_core::runtime::jobs_command(&store, &command_ctx).expect("jobs");
    assert_eq!(
        ui.notifications.lock().expect("notifications").clone(),
        vec![(JsString::from("No background jobs."), Some(NotifyType::Info))]
    );

    let mut agent = pi_js_compat::js_json::from_value::<AgentSnapshot>(&json!({
        "id": "job",
        "displayName": "Background Job",
        "agentType": "background",
        "lifecycle": "running",
        "revision": 1,
        "createdAt": pi_coding_agent::utils::iso_time::now_iso_string(),
        "updatedAt": pi_coding_agent::utils::iso_time::now_iso_string(),
        "cwd": "/repo",
        "permission": {"policy": "on-request", "narrowed": true}
    }))
    .expect("agent");
    agent.extra = Default::default();
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    pi_coding_agent::bundled_extensions::agents_core::runtime::jobs_command(&store, &command_ctx).expect("jobs");
    let notifications = ui.notifications.lock().expect("notifications").clone();
    assert_eq!(notifications[1].0, "job Background Job is running.");
}

#[tokio::test]
async fn attach_session_agent_attaches_a_saved_session() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let session_path = test.session_path.to_utf8().expect("utf-8 test path");
    let session_dir = std::path::Path::new(&session_path).parent().expect("parent");
    let mut saved = SessionManager::create(
        &JsString::from(&test.cwd),
        Some(&JsString::from(session_dir.display().to_string())),
        None,
    )
    .expect("saved session");
    saved
        .set_session_name(Some(&JsString::from("Saved Session")), None)
        .expect("in-memory name");
    saved.persist_for_recovery().expect("persist header");
    let saved_id = saved.get_session_id().to_owned();
    let saved_path = saved.get_session_file().expect("saved path").to_owned();
    drop(saved);

    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let result = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
            create_attached_session: None,
            ctx,
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            params: pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
                agent_type: None,
                display_name: None,
                name: None,
                parent_id: None,
                path: Some(saved_path.clone()),
                prompt: None,
                session_id: None,
            },
            ownerships: Arc::clone(&handles.ownerships),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        },
    )
    .await
    .expect("attach");
    let details = result.details.clone().expect("details");
    assert_eq!(details["dispatched"], json!(false));
    assert_eq!(details["agent"]["lifecycle"], json!("waiting_for_input"));
    assert_eq!(
        details["agent"]["transcript"]["sessionId"],
        json!(saved_id),
        "attach must preserve the freshly persisted session header"
    );
    assert_eq!(
        details["agent"]["displayName"],
        json!(JsString::join([JsString::from("Session "), saved_id.clone()], ""))
    );
    assert_eq!(details["agent"]["transcript"]["path"], json!(saved_path));
    assert!(text(&result).starts_with("Attached "));
}

#[tokio::test]
async fn attach_session_agent_rejects_a_missing_transcript_without_creating_it() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let missing_path = test._dir.path().join("missing-target.jsonl");
    let missing_path_text = missing_path.display().to_string();
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();

    let result = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
            create_attached_session: None,
            ctx,
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            params: pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
                path: Some(missing_path_text.clone().into()),
                ..Default::default()
            },
            ownerships: Arc::clone(&handles.ownerships),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        },
    )
    .await
    .expect("attach result");

    assert_eq!(
        text(&result),
        format!("Could not attach session: no transcript at {missing_path_text}.")
    );
    assert!(!missing_path.exists());
    assert!(store.list_agents().is_empty());
}

#[tokio::test]
async fn attach_session_agent_finds_ids_in_the_default_session_tree() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let sessions_root = pi_coding_agent::config::get_sessions_dir().expect("sessions directory");
    let sessions_root_path = std::path::PathBuf::from(pi_js_compat::js_json::encode_node_utf8(&sessions_root));
    std::fs::create_dir_all(&sessions_root_path).expect("create default sessions directory");
    let global_dir = tempfile::tempdir_in(&sessions_root_path).expect("temporary global session directory");
    let global_dir_text = JsString::from(global_dir.path().display().to_string());
    for id in ["repin-lookup-one", "repin-lookup-one-extra"] {
        let mut saved = SessionManager::create(
            &JsString::from(&test.cwd),
            Some(&global_dir_text),
            Some(pi_coding_agent::core::session_manager::NewSessionOptions {
                id: Some(id.into()),
                ..Default::default()
            }),
        )
        .expect("saved global session");
        saved.persist_for_recovery().expect("persist global session");
    }
    let local_session_dir = JsString::from(test._dir.path().join("sessions").display().to_string());
    let local_session =
        SessionManager::open(&test.session_path, Some(&local_session_dir), None).expect("open local session");
    let (_runner, ctx) = test_context_with(&test, Arc::new(Mutex::new(local_session)), None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let attach = |session_id: &str| {
        pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentRuntimeInput {
            create_attached_session: None,
            ctx: ctx.clone(),
            desktop_notifier: Arc::new(RecordingNotifier::default()),
            dispatches: Arc::clone(&handles.dispatches),
            handles: Some(Arc::clone(&handles.sessions)),
            params: pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::AttachSessionAgentParams {
                session_id: Some(session_id.into()),
                ..Default::default()
            },
            ownerships: Arc::clone(&handles.ownerships),
            store: Arc::clone(&store),
            waiting_desktop_notifications: Arc::new(Mutex::new(HashMap::new())),
        }
    };

    let exact = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(&attach(
        "repin-lookup-one",
    ))
    .await
    .expect("exact attach");
    let exact_details = exact.details.expect("details");
    let transcript = &exact_details["agent"]["transcript"];
    assert_eq!(transcript["sessionId"], json!("repin-lookup-one"));

    let prefix = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(&attach(
        "repin-lookup-one-e",
    ))
    .await
    .expect("prefix attach");
    assert_eq!(
        prefix.details.expect("details")["agent"]["transcript"]["sessionId"],
        json!("repin-lookup-one-extra")
    );

    let ambiguous = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &attach("repin-lookup"),
    )
    .await
    .expect("ambiguous attach");
    assert_eq!(
        text(&ambiguous),
        "Could not attach session: repin-lookup matches multiple sessions."
    );

    std::fs::copy(
        pi_js_compat::js_json::encode_node_utf8(transcript["path"].as_string().expect("transcript path")),
        global_dir.path().join("copy_repin-lookup-one.jsonl"),
    )
    .expect("copy transcript with the same exact ID");
    let duplicate = pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::attach_session_agent(
        &attach("repin-lookup-one"),
    )
    .await
    .expect("duplicate exact ID");
    assert_eq!(
        text(&duplicate),
        "Could not attach session: repin-lookup-one matches multiple sessions."
    );
}
