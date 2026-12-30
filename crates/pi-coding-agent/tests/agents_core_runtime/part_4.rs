use super::*;

/// QA r73: a wait that claimed 150 messages produced 14 KB of text; the 10 KB tool-output cap kept
/// only the tail, so claimed messages were visible only in the spill file. The wait now claims only
/// what fits, names how many stay queued, and the next wait delivers them.
#[tokio::test]
async fn wait_claims_only_coordination_messages_that_fit_in_the_tool_output_cap() {
    use pi_coding_agent::core::session_control_db::{
        EnqueueRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
        RuntimeMailboxMessageStatus, RuntimeMailboxStoreRef, enqueue_runtime_mailbox_message,
        read_runtime_mailbox_message, register_runtime_mailbox_listener,
    };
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
    let mut ids = Vec::new();
    for index in 0..60 {
        let message = store
            .record_outbound_session_message(
                &pi_coding_agent::core::multi_agent_store::RecordOutboundSessionMessageInput {
                    from_agent_id: "sender".into(),
                    to_agent_id: "main".into(),
                    body: format!("marker-{index:02} {}", "x".repeat(400)).into(),
                    thread_id: None,
                    file_refs: None,
                },
            )
            .unwrap();
        ids.push(
            enqueue_runtime_mailbox_message(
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
            .unwrap(),
        );
    }
    let status = |id| {
        read_runtime_mailbox_message(&test.control_db_path, id)
            .unwrap()
            .unwrap()
            .status
    };

    let handles = create_multi_agent_runtime_handles();
    let first = wait_agents(&store, &handles, None, Some(&ctx)).await.unwrap();
    let first_text = text(&first).to_utf8_lossy();
    let claimed = first.details.unwrap()["runtimeMailboxDelivery"]["messages"]
        .as_array()
        .unwrap()
        .len();

    assert!(first_text.len() <= 10 * 1024, "{} bytes", first_text.len());
    assert!((1..60).contains(&claimed), "claimed {claimed}");
    for (index, id) in ids.iter().enumerate() {
        let expected = if index < claimed {
            RuntimeMailboxMessageStatus::Claimed
        } else {
            RuntimeMailboxMessageStatus::Pending
        };
        assert_eq!(status(*id), expected, "message {index}");
        assert_eq!(
            first_text.contains(&format!("marker-{index:02} ")),
            index < claimed,
            "message {index}"
        );
    }
    assert!(
        first_text.ends_with(&format!(
            "[{} more coordination messages are queued; call wait_agent again to read them.]",
            60 - claimed
        )),
        "{first_text}"
    );

    let second = wait_agents(&store, &handles, None, Some(&ctx)).await.unwrap();
    assert!(text(&second).to_utf8_lossy().contains(&format!("marker-{claimed:02} ")));
}

/// 2026-12-16: another Pi process retired the main listener for a few seconds while a wait
/// started. The wait kept that missing recipient for its whole life, so mail that arrived after the
/// heartbeat restored the listener never woke it. The wait now resolves its recipient at each check.
#[tokio::test(start_paused = true)]
async fn wait_wakes_on_mail_after_its_listener_is_restored() {
    use pi_coding_agent::core::session_control_db::{
        EnqueueRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind, RuntimeMailboxStoreRef,
        enqueue_runtime_mailbox_message, register_runtime_mailbox_listener,
    };
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let recipient = RuntimeMailboxAddress {
        session_id: ctx.session_manager().unwrap().get_session_id(),
        agent_id: None,
    };
    let handles = create_multi_agent_runtime_handles();
    let signal = pi_js_compat::abort::AbortController::new();
    let waiting = tokio::spawn({
        let store = store.clone();
        let handles = handles.clone();
        let ctx = ctx.clone();
        let signal = signal.signal();
        async move { wait_agents(&store, &handles, Some(signal), Some(&ctx)).await.unwrap() }
    });
    tokio::task::yield_now().await;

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
                body: "late-mail-marker".into(),
                thread_id: None,
                file_refs: None,
            },
        )
        .unwrap();
    enqueue_runtime_mailbox_message(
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
    for _ in 0..5 {
        tokio::time::advance(std::time::Duration::from_secs(3)).await;
        tokio::task::yield_now().await;
    }
    let finished = waiting.is_finished();
    signal.abort(None);
    let result = waiting.await.unwrap();
    assert!(finished, "mail after the listener returns must wake the wait");
    assert!(text(&result).to_utf8_lossy().contains("late-mail-marker"));
}

#[tokio::test]
async fn wait_leaves_a_pyrun_bridge_request_for_its_handler() {
    use pi_coding_agent::core::session_control_db::{
        EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
        RuntimeMailboxMessageStatus, RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message,
        has_pending_runtime_coordination_message, read_runtime_mailbox_message, register_runtime_mailbox_listener,
    };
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
    let enqueue = |message_id: &str, kind, kind_name: &str, body: &str| {
        enqueue_stored_runtime_mailbox_message(
            &test.control_db_path,
            &EnqueueStoredRuntimeMailboxMessageInput {
                recipient_host: None,
                recipient: recipient.clone(),
                sender: RuntimeMailboxAddress {
                    session_id: recipient.session_id.clone(),
                    agent_id: Some("job".into()),
                },
                kind,
                store_ref: RuntimeMailboxStoreRef {
                    session_path: test.session_path.clone(),
                    message_id: message_id.into(),
                },
                message: json!({
                    "id": message_id, "kind": kind_name, "body": body, "status": "pending",
                    "fromAgentId": "job", "toAgentId": "main",
                }),
                updated_at: None,
            },
        )
        .unwrap()
    };
    let request = enqueue(
        "pyrun-request:job:1",
        RuntimeMailboxMessageKind::System,
        "system",
        "bridge-request-marker",
    );

    assert!(!has_pending_runtime_coordination_message(&test.control_db_path, &recipient).unwrap());

    enqueue("mail", RuntimeMailboxMessageKind::Message, "message", "mail-marker");
    let handles = create_multi_agent_runtime_handles();
    let result = wait_agents(&store, &handles, None, Some(&ctx)).await.unwrap();
    let result = text(&result).to_utf8_lossy();

    assert!(result.contains("mail-marker"), "{result}");
    assert!(!result.contains("bridge-request-marker"), "{result}");
    assert_eq!(
        read_runtime_mailbox_message(&test.control_db_path, request)
            .unwrap()
            .unwrap()
            .status,
        RuntimeMailboxMessageStatus::Pending
    );
}

#[test]
fn waiting_for_input_notice_remains_pending_without_waking_coordination() {
    use pi_coding_agent::core::session_control_db::{
        EnqueueRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
        RuntimeMailboxMessageStatus, RuntimeMailboxStoreRef, enqueue_runtime_mailbox_message,
        has_pending_runtime_coordination_message, read_runtime_mailbox_message,
    };
    let test = test_dir();
    let store = store_with_persistence(&test);
    let child = seed_parked_child(&store, &test, "waiting-fixture", "child-session");
    let notices = store.list_mailbox_messages().unwrap();
    assert_eq!(notices.len(), 1);
    let notice = &notices[0];
    assert_eq!(notice.thread_id, Some("agent-waiting-for-input:waiting-fixture".into()));
    assert_eq!(notice.body, Some("Idle child is waiting for input.".into()));
    let recipient = RuntimeMailboxAddress {
        session_id: test.session_id.clone(),
        agent_id: None,
    };
    let notice_id = enqueue_runtime_mailbox_message(
        &test.control_db_path,
        &EnqueueRuntimeMailboxMessageInput {
            recipient_host: None,
            recipient: recipient.clone(),
            sender: RuntimeMailboxAddress {
                session_id: "child-session".into(),
                agent_id: Some(child.id.clone()),
            },
            kind: RuntimeMailboxMessageKind::System,
            store_ref: RuntimeMailboxStoreRef {
                session_path: test.session_path.clone(),
                message_id: notice.id.clone(),
            },
        },
    )
    .unwrap();
    assert!(!has_pending_runtime_coordination_message(&test.control_db_path, &recipient).unwrap());
    assert_eq!(
        read_runtime_mailbox_message(&test.control_db_path, notice_id)
            .unwrap()
            .unwrap()
            .status,
        RuntimeMailboxMessageStatus::Pending
    );
    assert_eq!(
        store.list_mailbox_messages().unwrap()[0].status,
        pi_coding_agent::core::multi_agent_store::MailboxMessageStatus::Pending
    );
    let message = store
        .record_outbound_session_message(
            &pi_coding_agent::core::multi_agent_store::RecordOutboundSessionMessageInput {
                from_agent_id: child.id.clone(),
                to_agent_id: "main".into(),
                body: "A real coordination message".into(),
                thread_id: None,
                file_refs: None,
            },
        )
        .unwrap();
    enqueue_runtime_mailbox_message(
        &test.control_db_path,
        &EnqueueRuntimeMailboxMessageInput {
            recipient_host: None,
            recipient: recipient.clone(),
            sender: RuntimeMailboxAddress {
                session_id: "child-session".into(),
                agent_id: Some(child.id),
            },
            kind: RuntimeMailboxMessageKind::Message,
            store_ref: RuntimeMailboxStoreRef {
                session_path: test.session_path.clone(),
                message_id: message.id,
            },
        },
    )
    .unwrap();
    assert!(has_pending_runtime_coordination_message(&test.control_db_path, &recipient).unwrap());
}

#[tokio::test]
async fn bridge_wait_leaves_shared_channel_post_for_session_delivery() {
    use pi_coding_agent::core::session_control_db::{
        PostSharedChannelMessageInput, RuntimeMailboxAddress, initialize_shared_channel_cursor_at_tail,
        post_shared_channel_message, read_shared_channel_cursor, register_runtime_mailbox_listener,
    };

    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let recipient = RuntimeMailboxAddress {
        session_id: ctx.session_manager().expect("session").get_session_id(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(
        &test.control_db_path,
        &recipient,
        std::process::id(),
        Some(&test.session_path),
        Default::default(),
    )
    .expect("register main listener");
    initialize_shared_channel_cursor_at_tail(&test.control_db_path, &recipient).expect("initialize cursor");
    let initial_cursor = read_shared_channel_cursor(&test.control_db_path, &recipient).expect("read initial cursor");
    post_shared_channel_message(
        &test.control_db_path,
        &PostSharedChannelMessageInput {
            sender: RuntimeMailboxAddress {
                session_id: "other-session".into(),
                agent_id: None,
            },
            body: "Restart /tmp/shared after the bridge wait".into(),
        },
    )
    .expect("post shared channel message");
    let handles = create_multi_agent_runtime_handles();
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        runtime_handles: Some(handles.clone()),
        ..Default::default()
    });

    assert_eq!(
        handler
            .handle(&json!({"method":"agents.wait"}), &ctx, None, None)
            .await
            .expect("bridge wait"),
        Value::Null
    );
    assert_eq!(
        read_shared_channel_cursor(&test.control_db_path, &recipient).expect("cursor after bridge wait"),
        initial_cursor
    );

    let delivered = wait_agents(&store, &handles, None, Some(&ctx))
        .await
        .expect("session wait");
    assert!(text(&delivered).contains("Restart /tmp/shared after the bridge wait"));
    assert_ne!(
        read_shared_channel_cursor(&test.control_db_path, &recipient).expect("cursor after session delivery"),
        initial_cursor
    );
}

/// Verifier finding on 6b747fbdc: a shared-channel backlog was delivered whole after the mailbox
/// prompts and could still exceed the 10 KB tool-output cap. Channel posts now share the budget and
/// the cursor only moves past the posts that were delivered.
#[tokio::test]
async fn wait_delivers_a_shared_channel_backlog_in_batches_within_the_tool_output_cap() {
    use pi_coding_agent::core::session_control_db::{
        PostSharedChannelMessageInput, RuntimeMailboxAddress, initialize_shared_channel_cursor_at_tail,
        post_shared_channel_message, read_shared_channel_cursor, register_runtime_mailbox_listener,
    };

    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let recipient = RuntimeMailboxAddress {
        session_id: ctx.session_manager().expect("session").get_session_id(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(
        &test.control_db_path,
        &recipient,
        std::process::id(),
        Some(&test.session_path),
        Default::default(),
    )
    .expect("register main listener");
    initialize_shared_channel_cursor_at_tail(&test.control_db_path, &recipient).expect("initialize cursor");
    let post_ids: Vec<i64> = (0..40)
        .map(|index| {
            post_shared_channel_message(
                &test.control_db_path,
                &PostSharedChannelMessageInput {
                    sender: RuntimeMailboxAddress {
                        session_id: "other-session".into(),
                        agent_id: None,
                    },
                    body: format!("post-{index:02} {}", "y".repeat(400)).into(),
                },
            )
            .expect("post shared channel message")
        })
        .collect();
    let cursor = || read_shared_channel_cursor(&test.control_db_path, &recipient).expect("cursor");
    let handles = create_multi_agent_runtime_handles();

    let first = wait_agents(&store, &handles, None, Some(&ctx))
        .await
        .expect("first wait")
        .content;
    let first = match &first[0] {
        pi_ai::types::TextOrImageContent::Text(text) => text.text.to_utf8_lossy(),
        pi_ai::types::TextOrImageContent::Image(_) => panic!("expected text"),
    };
    let delivered = (0..40)
        .take_while(|index| first.contains(&format!("post-{index:02} ")))
        .count();
    assert!(first.len() <= 10 * 1024, "{} bytes", first.len());
    assert!((1..40).contains(&delivered), "delivered {delivered}");
    assert!(!first.contains(&format!("post-{delivered:02} ")));
    assert!(
        first.ends_with(&format!(
            "[{} more coordination messages are queued; call wait_agent again to read them.]",
            40 - delivered
        )),
        "{first}"
    );
    assert_eq!(cursor(), Some(post_ids[delivered - 1]));

    let mut rest = String::new();
    while cursor() != Some(post_ids[39]) {
        let next = wait_agents(&store, &handles, None, Some(&ctx))
            .await
            .expect("next wait");
        rest.push_str(&text(&next).to_utf8_lossy());
    }
    for index in delivered..40 {
        assert_eq!(rest.matches(&format!("post-{index:02} ")).count(), 1, "post {index}");
    }
}

#[tokio::test]
async fn wait_agent_returns_empty_when_no_agents_are_active() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let result = wait_agents(&store, &handles, None, Some(&ctx)).await.expect("wait");
    assert!(result.content.is_empty());
    assert_eq!(result.details, Some(json!({})));
}

#[tokio::test]
async fn request_handler_validates_wait_params_and_selects_main_thread() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    };
    options.runtime_handles = Some(create_multi_agent_runtime_handles());
    let handler = create_multi_agent_pi_request_handler(&options);
    let (_runner, ctx) = test_context(&test, None, None, false).await;

    let error = handler
        .handle(
            &json!({"method": "agents.wait", "params": {"parentId": "main"}}),
            &ctx,
            None,
            None,
        )
        .await
        .expect_err("wait params");
    assert_eq!(error.message, "pi.agents.wait does not accept parameters");

    let selected = handler
        .handle(&json!({"method": "agents.current"}), &ctx, None, None)
        .await
        .expect("current");
    assert_eq!(selected["agent"]["id"], json!("main"));
    assert_eq!(selected["agent"]["displayName"], json!("Main thread"));
    assert_eq!(selected["agent"]["lifecycle"], json!("current"));
    assert_eq!(selected["agent"]["selected"], json!(true));

    let unknown = handler
        .handle(
            &json!({"method": "agents.select", "params": "missing"}),
            &ctx,
            None,
            None,
        )
        .await
        .expect_err("select");
    assert_eq!(unknown.message, "Agent not found: missing");
    handler.dispose();
}

#[tokio::test]
async fn request_handler_returns_last_session_message_summary() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut options = MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    };
    options.runtime_handles = Some(create_multi_agent_runtime_handles());
    let handler = create_multi_agent_pi_request_handler(&options);
    let mut session_manager = SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session");
    let mut assistant = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux", 2.0);
    assistant
        .content
        .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
            "x".repeat(2500),
        )));
    session_manager
        .append_message(AgentMessage::Assistant(Box::new(assistant)))
        .expect("append message");
    let (_runner, ctx) = test_context_with(&test, Arc::new(Mutex::new(session_manager)), None, None, false).await;
    let details = handler
        .handle(&json!({"method": "messages.last"}), &ctx, None, None)
        .await
        .expect("last");
    assert_eq!(details["role"], json!("assistant"));
    assert_eq!(details["truncated"], json!(true));
    assert_eq!(details["text"].as_string().expect("text").len(), 2000);
    assert_eq!(details["content"], details["text"]);
}

#[tokio::test]
async fn mailbox_registration_includes_question_relay_tools() {
    let extension = load_extension_from_factory(
        Arc::new(move |pi| {
            let result = pi_coding_agent::bundled_extensions::agents_core::runtime::register_agents_mailbox_tools(
                pi,
                &MultiAgentExtensionOptions::default(),
            );
            Box::pin(async move { result })
        }),
        &JsString::from("/repo"),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        create_extension_runtime(),
        &JsString::from("<mailbox-registration>"),
    )
    .await
    .unwrap();
    let names = extension.read().tools.keys().cloned().collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "send_agent_message",
            "contact_parent",
            "ask_questions",
            "manage_questions",
            "answer_question"
        ]
    );
    let extension = extension.read();
    let parent = &extension.tools.get("contact_parent").unwrap().definition;
    let send = &extension.tools.get("send_agent_message").unwrap().definition;
    let common_guideline = JsString::from(
        "For send_agent_message and contact_parent, put the complete outgoing message in the required body argument. It is sent verbatim; assistant narration and reasoning are never read. No assistant text is required, and multiple calls in one turn can send distinct bodies.",
    );
    assert_eq!(
        parent.description,
        "Send the required body verbatim as a child-agent mailbox request to its direct parent. Supply the complete message in body; assistant narration and reasoning are never read."
    );
    assert_eq!(
        parent.prompt_guidelines.as_deref(),
        Some(std::slice::from_ref(&common_guideline))
    );
    assert_eq!(
        send.description,
        "Send the required body verbatim across a direct parent-child edge, or to another session via toSessionId (with toAgentId 'main'). For another host, also pass toHost; the message queues locally until relay delivery. For managed main-to-main mail, omit toHost only on the same host. Do not attach files. Supply the complete message in body; assistant narration and reasoning are never read."
    );
    assert_eq!(send.prompt_guidelines.as_deref().unwrap(), [common_guideline, "For a cross-host reply, use the sender's hostname as toHost plus its session ID as toSessionId. Never infer host ownership from a session ID.".into()]);
    let parent_schema = serde_json::json!({
        "type":"object", "required":["body"], "additionalProperties":false,
        "properties": {
            "body":{"type":"string","minLength":1,"description":"Required nonblank message body, sent verbatim. Independent of assistant text or reasoning."},
            "fileRefs":{"type":"array","items":{"type":"object","required":["path"],"properties":{"path":{"type":"string"},"label":{"type":"string"}}},"description":"Optional file references to attach."},
            "threadId":{"type":"string","description":"Optional thread identifier for conversation correlation."}
        }
    });
    assert_eq!(parent.parameters, parent_schema);
    let mut send_schema = parent_schema;
    send_schema["required"] = serde_json::json!(["body", "toAgentId"]);
    send_schema["properties"]["toAgentId"] = serde_json::json!({"type":"string","description":"Target agent ID, or 'main' when sending to another session's main thread."});
    send_schema["properties"]["toHost"] = serde_json::json!({"type":"string","description":"Target hostname or user@host federated address for a session on another host or user; requires toSessionId. Omit for local delivery."});
    send_schema["properties"]["toSessionId"] = serde_json::json!({"type":"string","description":"Optional target session ID for direct cross-session mailbox delivery."});
    assert_eq!(send.parameters, send_schema);
}

#[tokio::test]
async fn registration_exposes_the_source_tools_and_commands() {
    let test = test_dir();
    let store = store_with_persistence(&test);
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

    assert_registration_order(extension.read().tools.keys().map(String::as_str));
    let spawn = extension
        .read()
        .tools
        .get("spawn_agent")
        .expect("spawn tool")
        .definition
        .clone();
    assert_eq!(spawn.label, "Spawn Agent");
    assert_eq!(
        spawn.description,
        "Spawn a child agent locally or on a Pi server host. A local foreman owns the goal in its prompt until its parent calls close_agent."
    );
    assert_eq!(
        spawn.prompt_guidelines.as_ref().unwrap().as_slice(),
        [
            JsString::from(
                "For read-only codebase research or exploration, prefer spawn_agent with agentType \"explore\"."
            ),
            JsString::from(
                "Except for foremen, child agents can only request one read-only \"explore\" consultation at a time. Omit parentId; the tool waits for the consultation to finish and the result arrives through the mailbox."
            ),
            JsString::from(
                "In main sessions, context defaults to \"inherit\"; choose \"fresh\" explicitly for isolated work, verification, or falsification. Reviewer profiles default to fresh context. Set host to run the child on another pi server machine."
            ),
            JsString::from(
                "In main sessions, use agentType \"implement\" for scoped code changes, \"verifier\" to try to disprove a claim before completion, and \"reviewer\" for final code review or second opinions."
            ),
            JsString::from(
                "A main session can spawn a local agentType \"foreman\". Within its goal, a foreman may push, merge, deploy, restart services and spawn any agent type except foreman. It reports to its parent and waits for mail after end_turn."
            ),
        ]
    );
    for child_agent in [false, true] {
        use pi_coding_agent::core::system_prompt::{BuildSystemPromptOptions, build_system_prompt};

        let prompt = build_system_prompt(&BuildSystemPromptOptions {
            cwd: test.cwd.clone().into(),
            selected_tools: Some(vec!["spawn_agent".to_owned()]),
            prompt_guidelines: spawn.prompt_guidelines.clone(),
            child_agent,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            prompt.contains("prefer spawn_agent with agentType \"explore\""),
            !child_agent
        );
        assert!(prompt.contains("child agents can only request one read-only \"explore\" consultation"));
    }
    assert_eq!(
        Value::from(spawn.parameters),
        json!({
            "type": "object",
            "required": ["prompt"],
            "properties": {
                "agentType": {"type": "string"},
                "context": {
                    "anyOf": [
                        {"type": "string", "const": "fresh"},
                        {"type": "string", "const": "inherit"}
                    ]
                },
                "displayName": {"type": "string", "description": "Short task slug shown in the agent status list, e.g. fix-footer-count (max ~24 chars)."},
                "parentId": {"type": "string"},
                "prompt": {"type": "string"},
                "host": {"type":"string","description":"pi server host ID of another machine (e.g. aso); the child runs there as a fresh session, started through the server.hub. This machine's host ID runs the child locally."},
                "cwd": {"type":"string","description":"Working directory for the child, on host when set. Defaults to the current cwd."},
                "grantHostAccess": {"type":"boolean","description":"Requires host. Lets the child run tools and sub-agents on this machine even when this machine refuses remote execution; revoked when the child finishes."},
                "networkAccess": {"type":"string","const":"disabled","description":"Runs the child's tools, Pyrun and their descendants without network access; the child's own sub-agents inherit it. Omit for normal network access."}
            }
        })
    );
    assert_attach_tool_registration(&extension);
    assert_wait_and_background_command_registration(&extension);
}

fn assert_registration_order<'a>(names: impl Iterator<Item = &'a str>) {
    assert_eq!(
        names.collect::<Vec<_>>(),
        [
            "spawn_agent",
            "set_agent_model",
            "list_agents",
            "attach_session_agent",
            "wait_agent",
            "close_agent",
            "steer_agent",
            "rename_agent",
            "agent_viewer",
            "send_agent_message",
            "contact_parent",
            "ask_questions",
            "manage_questions",
            "answer_question",
        ]
    );
}
