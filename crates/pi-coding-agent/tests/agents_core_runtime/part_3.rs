use super::*;

#[tokio::test]
async fn steer_without_runtime_identity_reports_unavailable_identity() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, true).await;
    let result = steer_agent(
        &store,
        &pi_coding_agent::bundled_extensions::agents_core::control_runtime::SteerAgentParams {
            agent_id: "missing".to_owned().into(),
            message: "hello".to_owned().into(),
            ..Default::default()
        },
        Some(&ctx),
    )
    .await
    .expect("steer");
    assert_eq!(
        text(&result),
        "Could not steer agent: subagent runtime identity is unavailable."
    );
    assert_eq!(result.is_error, Some(true));
}

#[tokio::test]
async fn steering_requests_reject_unknown_agents() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let result = request_agent_steering(
        &store,
        &AgentSteeringRequest {
            agent_id: "missing".to_owned().into(),
            message: "hello".to_owned().into(),
            file_refs: None,
            from_user: None,
            target_checkpoint: None,
        },
        &AgentSteeringRuntimeBinding {
            actor_agent_id: None,
            control_db_path: test.control_db_path.clone().into(),
            session_id: test.session_path,
        },
    )
    .expect("steering");
    match result {
        pi_coding_agent::bundled_extensions::agents_core::control_runtime::AgentSteeringRequestResult::Err {
            error,
            ..
        } => assert_eq!(error, "Could not steer missing: not_found"),
        other => panic!("unexpected steering result: {other:?}"),
    }
}

#[tokio::test]
async fn federation_tool_rejects_unlisted_and_malformed_addresses_without_queueing() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    for host in ["unlisted-federation-user@remote", "@remote", "user@@remote", "user@"] {
        let result = send_agent_message(
            &store,
            &SendAgentMessageParams {
                message: "private message".into(),
                to_agent_id: "main".into(),
                to_session_id: Some("remote-session".into()),
                to_host: Some(host.into()),
                ..Default::default()
            },
            Some(&ctx),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, Some(true), "{host}: {:?}", text(&result));
        let details = result.details.unwrap();
        assert_eq!(details["agent"], json!(empty_agent("main")));
        assert_eq!(details["message"]["status"], json!("failed"));
        assert!(store.list_mailbox_messages().unwrap().is_empty());
        assert!(list_runtime_mailbox_messages(&test.control_db_path).unwrap().is_empty());
    }
}

#[tokio::test]
async fn federation_tool_queues_allowlisted_address_and_normalizes_own_user() {
    use pi_coding_agent::core::federation::{federated_identity, local_federation_user};
    use pi_coding_agent::core::host_relay_store::{MailboxLinkKind, next_relay_mailbox_for_link};
    use pi_coding_agent::core::settings_manager::{
        InMemorySettingsStorage, SettingsManager, SettingsManagerCreateOptions, SettingsScope,
    };

    let test = test_dir();
    let store = store_with_persistence(&test);
    let user = local_federation_user();
    let peer = if user == "allison" { "osso" } else { "allison" };
    let peer = federated_identity(&peer.into(), &"remote".into());
    // A peer user's daemon on this host relays to that user's other hosts.
    let local_host = JsString::from(gethostname::gethostname().to_str().unwrap());
    let local_peer = federated_identity(&"relaying-peer".into(), &local_host);
    let settings = json!({"server":{"federation":{"allow":[peer, local_peer]}}});
    let mut settings_storage = InMemorySettingsStorage::new();
    settings_storage.set(SettingsScope::Global, Some(json::stringify_lossless(&settings)));
    settings_storage.set(
        SettingsScope::Project,
        Some(json::stringify_lossless(&json!({"server":{"federation":{"allow":[]}}}))),
    );
    let settings = SettingsManager::from_storage(Box::new(settings_storage), SettingsManagerCreateOptions::default());
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).unwrap(),
    ));
    let auth = pi_coding_agent::core::auth_storage::AuthStorage::in_memory(json::JsObject::new());
    let registry = Arc::new(pi_coding_agent::core::model_registry::ModelRegistry::in_memory(auth).unwrap());
    let mut runner = ExtensionRunner::new(
        Vec::new(),
        create_extension_runtime(),
        &test.cwd,
        session_manager,
        registry,
        Some(Arc::new(Mutex::new(settings))),
    );
    runner
        .bind_core(
            actions(),
            context_actions(test.control_db_path.clone(), None, false, None),
            None,
        )
        .unwrap();
    let ctx = runner.create_context();
    let path = JsString::from(&test.control_db_path);
    let empty = send_agent_message(
        &store,
        &SendAgentMessageParams {
            to_agent_id: "main".into(),
            to_session_id: Some("remote-session".into()),
            to_host: Some(peer.clone()),
            ..Default::default()
        },
        Some(&ctx),
        None,
    )
    .await
    .unwrap();
    assert_eq!(empty.is_error, Some(true));
    assert!(list_runtime_mailbox_messages(&path).unwrap().is_empty());
    let peer_elsewhere = federated_identity(&"relaying-peer".into(), &"elsewhere".into());
    for (target, expected, link_peer) in [
        (peer.clone(), peer.clone(), peer),
        (
            federated_identity(&user, &"own-remote".into()),
            "own-remote".into(),
            "own-remote".into(),
        ),
        (peer_elsewhere.clone(), peer_elsewhere, local_peer),
    ] {
        let result = send_agent_message(
            &store,
            &SendAgentMessageParams {
                message: "approved message".into(),
                to_agent_id: "main".into(),
                to_session_id: Some("remote-session".into()),
                to_host: Some(target),
                ..Default::default()
            },
            Some(&ctx),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, None);
        let link = if expected == "own-remote" {
            MailboxLinkKind::Host
        } else {
            MailboxLinkKind::Federation
        };
        let mailbox = next_relay_mailbox_for_link(&path, &link_peer, None, link)
            .unwrap()
            .unwrap();
        assert_eq!(mailbox.data.get("recipientHost"), Some(&Value::String(expected)));
        pi_coding_agent::core::host_relay_store::ack_relay_mailbox(&path, &mailbox).unwrap();
    }
}

#[tokio::test]
async fn messages_send_to_another_main_returns_running_main_sender() {
    use pi_coding_agent::core::session_control_db::{
        RuntimeMailboxAddress, RuntimeMailboxMessageStatus, register_runtime_mailbox_listener,
    };

    let test = test_dir();
    let store = store_with_persistence(&test);
    let receiver = test_dir();
    let timestamp = pi_coding_agent::utils::iso_time::now_iso_string();
    let metadata = json!({
        "sessionPath": receiver.session_path,
        "id": receiver.session_id,
        "cwd": receiver.cwd,
        "createdAt": timestamp,
        "modifiedAt": timestamp,
        "messageCount": 0,
        "firstMessage": "",
    });
    write_session_metadata(&test.control_db_path, &json::from_value(&metadata).unwrap()).unwrap();
    let recipient = RuntimeMailboxAddress {
        session_id: receiver.session_id.clone(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(
        &test.control_db_path,
        &recipient,
        std::process::id(),
        Some(&receiver.session_path),
        Default::default(),
    )
    .unwrap();

    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(store),
        ..Default::default()
    });
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let sender_session = ctx.session_manager().unwrap().get_session_id();
    assert_ne!(sender_session, recipient.session_id);
    let request = json!({
        "method": "messages.send",
        "params": {"toAgentId": "main", "toSessionId": recipient.session_id, "body": "Hello, other main"},
    });
    let details = handler.handle(&request, &ctx, None, None).await.unwrap();

    let sender = &details["agent"];
    assert_eq!(sender["id"], json!("main"));
    assert_eq!(sender["agentType"], json!("main"));
    assert_eq!(sender["lifecycle"], json!("running"));
    let created_at = sender["createdAt"].as_string().unwrap();
    assert_ne!(created_at, "1970-01-01T00:00:00.000Z");
    assert_eq!(sender["updatedAt"], sender["createdAt"]);
    assert_eq!(details["message"]["fromAgentId"], json!("main"));
    assert_eq!(details["message"]["status"], json!("pending"));

    let rows = list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    let [row] = rows.as_slice() else {
        panic!("expected one queued message, got {rows:?}");
    };
    assert_eq!(row.recipient, recipient);
    assert_eq!(row.sender.session_id, sender_session);
    assert_eq!(row.sender.agent_id, None);
    assert_eq!(row.body, "Hello, other main");
    assert_eq!(row.status, RuntimeMailboxMessageStatus::Pending);
    assert_eq!(json!(row.store_ref.message_id), details["message"]["id"]);
}

#[tokio::test]
async fn messages_send_delivers_body_verbatim_without_tool_callback() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let timestamp = pi_coding_agent::utils::iso_time::now_iso_string();
    let metadata = json!({
        "sessionPath": format!("{}/child.jsonl", test.cwd),
        "id": "child-session",
        "cwd": test.cwd,
        "createdAt": timestamp,
        "modifiedAt": timestamp,
        "messageCount": 0,
        "firstMessage": "",
    });
    write_session_metadata(&test.control_db_path, &json::from_value(&metadata).unwrap()).unwrap();

    let callback_sessions = Arc::new(Mutex::new(Vec::new()));
    let recorded_sessions = Arc::clone(&callback_sessions);
    let options = MultiAgentExtensionOptions {
        store: Some(store),
        on_session_message_sent: Some(Arc::new(move |_, session_id| {
            recorded_sessions.lock().unwrap().push(session_id.clone());
            Ok(())
        })),
        ..Default::default()
    };
    let handler = create_multi_agent_pi_request_handler(&options);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let body = " \tCafé 📨\nsecond line  \n";
    let params = json!({"toAgentId": "child", "toSessionId": "child-session", "body": body});
    let request = json!({"method": "messages.send", "params": params});
    let details = handler.handle(&request, &ctx, None, None).await.unwrap();
    assert_eq!(details["agent"]["id"], json!("child"));
    assert_eq!(details["message"]["body"], json!(body));
    assert_eq!(details["message"]["fromAgentId"], json!("main"));
    assert_eq!(details["message"]["toAgentId"], json!("child"));

    let rows = list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].body, body);
    assert_eq!(rows[0].recipient.session_id, "child-session");
    assert_eq!(rows[0].recipient.agent_id, Some("child".into()));
    assert_eq!(rows[0].sender.agent_id, None);
    assert!(callback_sessions.lock().unwrap().is_empty());

    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result =
                pi_coding_agent::bundled_extensions::agents_core::runtime::register_agents_mailbox_tools(pi, &options);
            Box::pin(async move { result })
        }),
        &test.cwd.as_str().into(),
        Arc::new(EventBusController::new()),
        create_extension_runtime(),
        &"<mailbox-registration>".into(),
    )
    .await
    .unwrap();
    let execute = extension.read().tools["send_agent_message"].definition.execute.clone();
    let result = execute("send".into(), params, None, None, Some(ctx)).await.unwrap();
    assert_eq!(text(&result), "Sent message to child in session child-session.");
    assert_eq!(*callback_sessions.lock().unwrap(), [JsString::from("child-session")]);
}

#[tokio::test]
async fn messages_send_accepts_legacy_message_and_prefers_it_to_body() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(store),
        ..Default::default()
    });
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    for (params, expected) in [
        (json!({"toAgentId": "child", "message": "legacy only"}), "legacy only"),
        (
            json!({"toAgentId": "child", "message": "legacy wins", "body": "ignored"}),
            "legacy wins",
        ),
    ] {
        let request = json!({"method": "messages.send", "params": params});
        let details = handler.handle(&request, &ctx, None, None).await.unwrap();
        assert_eq!(details["message"]["body"], json!(expected));
    }
    let rows = list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|row| row.body == "legacy only"));
    assert!(rows.iter().any(|row| row.body == "legacy wins"));
}

#[tokio::test]
async fn send_agent_message_rejects_completed_direct_child_without_queueing() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut child = seed_child(&store, &test, "child", "child-session");
    child.lifecycle = AgentLifecycle::Completed;
    child.revision += 1;
    store.publish_lifecycle_coordinator_snapshot(&child).unwrap();

    let timestamp = pi_coding_agent::utils::iso_time::now_iso_string();
    let session_metadata = json!({
        "sessionPath": format!("{}/child.jsonl", test.cwd),
        "id": "child-session",
        "cwd": test.cwd,
        "createdAt": timestamp,
        "modifiedAt": pi_coding_agent::utils::iso_time::now_iso_string(),
        "messageCount": 0,
        "firstMessage": "",
    });
    let session_metadata = pi_js_compat::js_json::from_value(&session_metadata).unwrap();
    write_session_metadata(&test.control_db_path, &session_metadata).unwrap();

    let (_runner, ctx) = test_context(&test, None, None, false).await;
    for (to_session_id, target) in [
        (None, "child"),
        (Some(JsString::from("child-session")), "child in session child-session"),
    ] {
        let result = send_agent_message(
            &store,
            &SendAgentMessageParams {
                file_refs: None,
                message: "do not queue".into(),
                thread_id: None,
                to_agent_id: "child".into(),
                to_session_id,
                to_host: None,
            },
            Some(&ctx),
            None,
        )
        .await
        .expect("send result");

        assert_eq!(
            text(&result),
            format!("Could not send agent message to {target}: agent is closed; use attach_session_agent.")
        );
        assert_eq!(result.is_error, Some(true));
        let details = result.details.expect("result details");
        assert_eq!(details["message"]["status"], json!("failed"));
        assert_eq!(details["message"]["body"], json!("do not queue"));
        assert!(store.list_mailbox_messages().unwrap().is_empty());
        assert!(list_runtime_mailbox_messages(&test.control_db_path).unwrap().is_empty());
    }
}

#[tokio::test]
async fn send_agent_message_rejects_child_blocked_on_ask_questions_and_allows_nonblocking() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let question = |request_id: &str, blocking| pi_coding_agent::core::session_control_db::OpenQuestion {
        question_id: format!("ask_questions:child:{request_id}").into(),
        agent_id: "child".into(),
        request_id: request_id.into(),
        body: "Which option?".into(),
        blocking,
    };
    store.open_question(&question("queued-1", false)).unwrap();
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let send = |message: &str| SendAgentMessageParams {
        file_refs: None,
        message: message.into(),
        thread_id: None,
        to_agent_id: "child".into(),
        to_session_id: None,
        to_host: None,
    };

    let delivered = send_agent_message(&store, &send("fyi"), Some(&ctx), None)
        .await
        .expect("send result");
    assert_ne!(delivered.is_error, Some(true), "{:?}", text(&delivered));
    assert_eq!(list_runtime_mailbox_messages(&test.control_db_path).unwrap().len(), 1);

    store.open_question(&question("blocked-1", true)).unwrap();
    let rejected = send_agent_message(&store, &send("Option A"), Some(&ctx), None)
        .await
        .expect("send result");
    assert_eq!(
        text(&rejected),
        "Could not send agent message to child: agent is waiting on ask_questions requestId blocked-1; \
         use answer_question with agentId \"child\" and requestId \"blocked-1\"."
    );
    assert_eq!(rejected.is_error, Some(true));
    assert_eq!(list_runtime_mailbox_messages(&test.control_db_path).unwrap().len(), 1);
}

fn record_saved_session(test: &TestDir) -> JsString {
    let session_path = JsString::from("/tmp/saved-session.jsonl");
    let created_at = pi_coding_agent::utils::iso_time::now_iso_string();
    let session_metadata = json!({
        "sessionPath": session_path,
        "id": "saved-session",
        "cwd": test.cwd,
        "createdAt": created_at,
        "modifiedAt": pi_coding_agent::utils::iso_time::now_iso_string(),
        "messageCount": 0,
        "firstMessage": "",
    });
    let session_metadata = pi_js_compat::js_json::from_value(&session_metadata).unwrap();
    write_session_metadata(&test.control_db_path, &session_metadata).unwrap();
    session_path
}

#[tokio::test]
async fn main_route_rejects_attached_child_session_and_keeps_direct_child_delivery() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_child(&store, &test, "child", "saved-session");
    let session_path = record_saved_session(&test);

    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let offline_body = JsString::from("Queue for offline main thread");
    let offline_result = send_agent_message(
        &store,
        &SendAgentMessageParams {
            file_refs: None,
            message: offline_body.clone(),
            thread_id: None,
            to_agent_id: "main".into(),
            to_session_id: Some("saved-session".into()),
            to_host: None,
        },
        Some(&ctx),
        None,
    )
    .await
    .expect("offline main message");
    assert_eq!(text(&offline_result), "Sent.");
    assert_eq!(offline_result.is_error, None);

    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &test.control_db_path,
        &pi_coding_agent::core::session_control_db::RuntimeMailboxAddress {
            session_id: "saved-session".into(),
            agent_id: Some(child.id.clone()),
        },
        identity.pid,
        Some(&session_path),
        pi_coding_agent::core::session_control_db::RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(pi_coding_agent::core::session_control_db::serialize_process_identity(
                &identity,
            )),
            ..Default::default()
        },
    )
    .unwrap();

    assert_attached_child_rejects_main_routes(&store, &test, &ctx).await;

    let child_body = JsString::from("Approval delivered through child ID");
    let child_result = send_agent_message(
        &store,
        &SendAgentMessageParams {
            file_refs: None,
            message: child_body.clone(),
            thread_id: None,
            to_agent_id: child.id.clone(),
            to_session_id: None,
            to_host: None,
        },
        Some(&ctx),
        None,
    )
    .await
    .expect("child-addressed message");
    assert_eq!(text(&child_result), "Sent message to child.");
    assert_eq!(child_result.is_error, None);

    let messages = store.list_mailbox_messages().unwrap();
    assert_eq!(messages.len(), 2);
    assert!(
        messages
            .iter()
            .any(|message| message.body.as_ref() == Some(&offline_body))
    );
    assert!(
        messages
            .iter()
            .any(|message| message.body.as_ref() == Some(&child_body))
    );
    let runtime_rows = list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    assert_eq!(runtime_rows.len(), 2);
    let offline_route = runtime_rows
        .iter()
        .find(|row| row.recipient.agent_id.is_none())
        .expect("offline main-session route remains queued");
    assert_eq!(offline_route.recipient.session_id, "saved-session");
    let child_route = runtime_rows
        .iter()
        .find(|row| row.recipient.agent_id.as_ref() == Some(&child.id))
        .expect("correct child-ID route");
    assert_eq!(child_route.recipient.session_id, "saved-session");
}

#[tokio::test]
async fn detached_terminal_lifecycle_mirror_does_not_create_redundant_transport() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let mut agent = seed_child(&store, &test, "detached", "detached-transcript");
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    });
    handler
        .handle(&json!({"method":"agents.list"}), &ctx, None, None)
        .await
        .unwrap();
    agent.detached = Some(true);
    agent.lifecycle = AgentLifecycle::Completed;
    agent.revision += 1;
    store.publish_terminal_outbox_snapshot(&agent).unwrap();
    assert!(
        list_runtime_mailbox_messages(&test.control_db_path).unwrap().is_empty(),
        "detached terminal delivery has its own transport authority"
    );
}

#[tokio::test]
async fn attached_parent_contact_uses_runtime_parent_identity_not_legacy_header() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut agent = seed_child(&store, &test, "child", "child-transcript");
    agent.parent_id = None;
    agent.origin = Some(pi_coding_agent::core::multi_agent_store::AgentOrigin::Attached);
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    let manager = SessionManager::create(
        &test.cwd.clone().into(),
        None,
        Some(pi_coding_agent::core::session_manager::NewSessionOptions {
            parent_session: Some("/tmp/legacy-parent.jsonl".into()),
            is_subagent: true,
            ..Default::default()
        }),
    )
    .unwrap();
    let expected = manager.get_session_id().clone();
    let (_runner, ctx) = test_context_with(
        &test,
        Arc::new(Mutex::new(manager)),
        None,
        Some(agent.id.to_utf8().unwrap()),
        true,
    )
    .await;
    let result = contact_parent(
        &store,
        &ContactParentParams {
            message: "request".into(),
            file_refs: None,
            thread_id: None,
        },
        Some(&ctx),
    )
    .unwrap();
    assert!(text(&result).starts_with("Contacted parent"));
    let rows = list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].recipient.session_id, expected);
    assert_eq!(store.list_mailbox_messages().unwrap()[0].to_agent_id, "main");
}

/// Live 2026-12-15 (aso agent_351): a remote child's contact_parent failed with "agent runtime
/// identity is unavailable". Its worker knows its parent only from `--subagent-of`.
#[tokio::test]
async fn remote_child_contact_parent_queues_a_parent_request_for_its_owner_main_host() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let manager = SessionManager::create(
        &test.cwd.clone().into(),
        None,
        Some(pi_coding_agent::core::session_manager::NewSessionOptions {
            parent_session: Some("pi-host://agent-server/owner-main/agent_351".into()),
            is_subagent: true,
            ..Default::default()
        }),
    )
    .unwrap();
    let own_session = manager.get_session_id().clone();
    let (_runner, ctx) = test_context_with(&test, Arc::new(Mutex::new(manager)), None, None, false).await;
    let params = ContactParentParams {
        message: "report\nready".into(),
        file_refs: None,
        thread_id: None,
    };
    let result = contact_parent(&store, &params, Some(&ctx)).unwrap();
    assert_eq!(
        text(&result),
        "Queued message to parent for relay to host agent-server."
    );
    let rows = list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].recipient.session_id, "owner-main");
    assert_eq!(rows[0].recipient.agent_id, None);
    assert_eq!(rows[0].sender.session_id, own_session);
    assert_eq!(rows[0].sender.agent_id, Some("agent_351".into()));
    assert_eq!(
        rows[0].kind,
        pi_coding_agent::core::session_control_db::RuntimeMailboxMessageKind::ParentRequest
    );
    assert_eq!(rows[0].body, "report\nready");
    let relayed = pi_coding_agent::core::host_relay_store::next_relay_mailbox(
        &test.control_db_path.as_str().into(),
        &"agent-server".into(),
        None,
    )
    .unwrap()
    .expect("queued for the relay to agent-server");
    assert_eq!(relayed.data["kind"], pi_js_compat::js_json!("parent_request"));
}

#[tokio::test]
async fn contact_parent_delivers_to_parent_session() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");

    let (_runner, ctx) = test_context(&test, None, Some("child".to_owned()), false).await;
    let result = contact_parent(
        &store,
        &ContactParentParams {
            file_refs: None,
            message: "need input".to_owned().into(),
            thread_id: None,
        },
        Some(&ctx),
    )
    .expect("contact");
    assert_eq!(text(&result), "Contacted parent for Child.");
    let runtime_rows = list_runtime_mailbox_messages(&test.control_db_path).expect("runtime mailbox");
    assert_eq!(runtime_rows.len(), 1);
    assert_eq!(runtime_rows[0].recipient.agent_id, None);
    assert_eq!(
        runtime_rows[0].recipient.session_id,
        ctx.session_manager().expect("session").get_session_id()
    );
    assert_eq!(runtime_rows[0].sender.agent_id.clone(), Some(JsString::from("child")));
}

#[tokio::test]
async fn wait_coordination_wake_returns_the_supplied_prompt() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "active", "active-transcript");
    let handles = create_multi_agent_runtime_handles();
    let waiting_store = Arc::clone(&store);
    let waiting_handles = handles.clone();
    let waiting = tokio::spawn(async move { wait_agents(&waiting_store, &waiting_handles, None, None).await });
    tokio::task::yield_now().await;
    pi_coding_agent::bundled_extensions::agents_core::runtime::wake_wait_agents_after_coordination(
        &handles,
        &"Coordination marker 🦀".into(),
    );
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(text(&result), "Coordination marker 🦀");
    assert_eq!(result.details, Some(json!({})));
}

#[tokio::test]
async fn wait_tool_claims_coordination_but_bridge_wait_leaves_mail_for_session_delivery() {
    use pi_coding_agent::core::session_control_db::{
        EnqueueRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
        RuntimeMailboxMessageStatus, RuntimeMailboxStoreRef, enqueue_runtime_mailbox_message,
        read_runtime_mailbox_message, register_runtime_mailbox_listener, release_runtime_mailbox_message_claim,
    };
    for bridge in [false, true] {
        let test = test_dir();
        let store = store_with_persistence(&test);
        let (_runner, ctx) = test_context(&test, None, None, false).await;
        let recipient = RuntimeMailboxAddress {
            session_id: ctx.session_manager().unwrap().get_session_id(),
            agent_id: None,
        };
        register_runtime_mailbox_listener(
            &test.control_db_path,
            &recipient,
            std::process::id(),
            Some(&test.session_path),
            Default::default(),
        )
        .unwrap();
        let message = store
            .record_outbound_session_message(
                &pi_coding_agent::core::multi_agent_store::RecordOutboundSessionMessageInput {
                    from_agent_id: "sender".into(),
                    to_agent_id: "main".into(),
                    body: "Receive this once persisted".into(),
                    thread_id: None,
                    file_refs: None,
                },
            )
            .unwrap();
        let id = enqueue_runtime_mailbox_message(
            &test.control_db_path,
            &EnqueueRuntimeMailboxMessageInput {
                recipient_host: None,
                recipient: recipient.clone(),
                sender: RuntimeMailboxAddress {
                    session_id: "sender-session".into(),
                    agent_id: None,
                },
                kind: RuntimeMailboxMessageKind::Message,
                store_ref: RuntimeMailboxStoreRef {
                    session_path: test.session_path.clone(),
                    message_id: message.id.clone(),
                },
            },
        )
        .unwrap();
        let handles = create_multi_agent_runtime_handles();
        if bridge {
            let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
                store: Some(Arc::clone(&store)),
                runtime_handles: Some(handles),
                ..Default::default()
            });
            assert_eq!(
                handler
                    .handle(&json!({"method":"agents.wait"}), &ctx, None, None)
                    .await
                    .unwrap(),
                Value::Null
            );
            assert_eq!(
                read_runtime_mailbox_message(&test.control_db_path, id)
                    .unwrap()
                    .unwrap()
                    .status,
                RuntimeMailboxMessageStatus::Pending
            );
        } else {
            let result = wait_agents(&store, &handles, None, Some(&ctx)).await.unwrap();
            assert!(text(&result).contains("Receive this once persisted"));
            assert_eq!(
                result.details.unwrap()["runtimeMailboxDelivery"],
                json!({"controlDbPath":test.control_db_path,"messages":[{"id":id,"storeRef":{"sessionPath":test.session_path,"messageId":message.id}}]})
            );
            assert_eq!(
                read_runtime_mailbox_message(&test.control_db_path, id)
                    .unwrap()
                    .unwrap()
                    .status,
                RuntimeMailboxMessageStatus::Claimed
            );
            release_runtime_mailbox_message_claim(&test.control_db_path, id).unwrap();
        }
        assert_eq!(
            store
                .list_mailbox_messages()
                .unwrap()
                .into_iter()
                .find(|row| row.id == message.id)
                .unwrap()
                .status,
            pi_coding_agent::core::multi_agent_store::MailboxMessageStatus::Pending
        );
    }
}

#[tokio::test]
async fn mail_to_an_agent_of_another_session_names_the_main_as_the_address() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    record_saved_session(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let reply = SendAgentMessageParams {
        file_refs: None,
        message: "the answer".into(),
        thread_id: None,
        to_agent_id: "agent_14673".into(),
        to_session_id: Some("saved-session".into()),
        to_host: None,
    };
    let refused = send_agent_message(&store, &reply, Some(&ctx), None)
        .await
        .expect("send result");
    assert_eq!(refused.is_error, Some(true));
    let text = text(&refused).to_utf8_lossy();
    assert!(
        text.ends_with(
            "only the main agent of another session receives mail; use toAgentId \"main\" with toSessionId \
             \"saved-session\" and name agent_14673 in the message"
        ),
        "{text}"
    );
}

#[tokio::test]
async fn mail_to_an_agent_that_is_no_direct_child_names_its_parent() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let foreman = seed_child_named_under_parent(
        &store,
        &test,
        "agent_1",
        "foreman-session",
        "Foreman",
        "main".into(),
        false,
    );
    seed_child_named_under_parent(&store, &test, "agent_2", "worker-session", "Worker", foreman.id, false);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let message = SendAgentMessageParams {
        file_refs: None,
        message: "a question".into(),
        thread_id: None,
        to_agent_id: "agent_2".into(),
        to_session_id: None,
        to_host: None,
    };
    let refused = send_agent_message(&store, &message, Some(&ctx), None)
        .await
        .expect("send result");
    assert_eq!(refused.is_error, Some(true));
    assert_eq!(
        text(&refused).to_utf8_lossy(),
        "Could not send agent message from main to agent_2: only a parent and its direct child can write to each \
         other; send it through agent_1, the parent of agent_2"
    );
}
