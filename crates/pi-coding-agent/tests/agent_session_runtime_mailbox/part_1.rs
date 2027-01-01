use super::*;

#[tokio::test(start_paused = true)]
async fn acceptance_tracks_distinct_messages_once_and_releases_only_unaccepted_claims() {
    use pi_coding_agent::core::runtime_mailbox_acceptance::{
        RuntimeMailboxAcceptance, RuntimeMailboxAcceptanceRef, release_unaccepted_runtime_mailbox_messages,
    };
    use pi_coding_agent::core::session_control_db::{
        claim_runtime_mailbox_messages, register_runtime_mailbox_listener,
    };
    let env = test_env(false).await;
    let recipient = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session_id(&env),
    };
    register_runtime_mailbox_listener(
        &env.control_db,
        &recipient,
        std::process::id(),
        Some(&JsString::from(&session_path(&env))),
        Default::default(),
    )
    .expect("listener");
    let first_id = enqueue_stored_message(&env, "first", "first", None);
    let second_id = enqueue_stored_message(&env, "second", "second", None);
    let claims = claim_runtime_mailbox_messages(&env.control_db, &recipient, 10).expect("claim");
    let refs = claims.iter().map(RuntimeMailboxAcceptanceRef::from).collect::<Vec<_>>();
    assert_eq!(refs.len(), 2);
    let first: AgentMessage =
        js_json::from_value(&json!({"role":"user", "content":"first", "timestamp":1})).expect("first user");
    let second: AgentMessage =
        js_json::from_value(&json!({"role":"user", "content":"second", "timestamp":2})).expect("second user");
    let mut acceptance = RuntimeMailboxAcceptance::default();
    {
        let mut manager = lock_session_manager(&env.session_manager);
        acceptance
            .accept_messages(&mut manager, &JsString::from(&env.control_db), &refs[..1], Some(&first))
            .expect("accept first before any assistant");
        release_unaccepted_runtime_mailbox_messages(&manager, &JsString::from(&env.control_db), &refs)
            .expect("release second");
    }
    assert!(
        read_runtime_mailbox_message(&env.control_db, first_id)
            .expect("first removed")
            .is_none()
    );
    assert_eq!(
        read_runtime_mailbox_message(&env.control_db, second_id)
            .expect("read second")
            .expect("second pending")
            .status,
        RuntimeMailboxMessageStatus::Pending
    );
    assert!(!acceptance.consume_persisted_message(&second));
    assert!(acceptance.consume_persisted_message(&first));
    assert!(!acceptance.consume_persisted_message(&first));
    let second_claim = claim_runtime_mailbox_messages(&env.control_db, &recipient, 10).expect("reclaim second");
    let second_refs = second_claim
        .iter()
        .map(RuntimeMailboxAcceptanceRef::from)
        .collect::<Vec<_>>();
    acceptance
        .accept_messages(
            &mut lock_session_manager(&env.session_manager),
            &JsString::from(&env.control_db),
            &second_refs,
            Some(&second),
        )
        .expect("accept distinct second");
    assert!(!acceptance.consume_persisted_message(&first));
    assert!(acceptance.consume_persisted_message(&second));
    assert!(!acceptance.consume_persisted_message(&second));
    assert_receipts_accepted(
        &env,
        &refs.iter().map(|message| message.store_ref.clone()).collect::<Vec<_>>(),
    );
}

#[tokio::test(start_paused = true)]
async fn rejected_unpersisted_acceptance_keeps_claim_until_finally_release() {
    use pi_coding_agent::core::runtime_mailbox_acceptance::{
        RuntimeMailboxAcceptance, RuntimeMailboxAcceptanceRef, release_unaccepted_runtime_mailbox_messages,
    };
    use pi_coding_agent::core::session_control_db::{
        claim_runtime_mailbox_messages, register_runtime_mailbox_listener,
    };
    let env = test_env(false).await;
    let recipient = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session_id(&env),
    };
    register_runtime_mailbox_listener(
        &env.control_db,
        &recipient,
        std::process::id(),
        Some(&JsString::from(&session_path(&env))),
        Default::default(),
    )
    .expect("listener");
    let id = enqueue_stored_message(&env, "retry me", "retry", None);
    let claims = claim_runtime_mailbox_messages(&env.control_db, &recipient, 10).expect("claim");
    let refs = claims.iter().map(RuntimeMailboxAcceptanceRef::from).collect::<Vec<_>>();
    let mut recipient_session =
        SessionManager::in_memory(Some(&JsString::from(&env.cwd)), None).expect("memory session");
    let failure = RuntimeMailboxAcceptance::default()
        .accept_messages(&mut recipient_session, &JsString::from(&env.control_db), &refs, None)
        .expect_err("must persist receipt");
    assert_eq!(
        failure.message(),
        "Mailbox acceptance requires a persisted recipient session"
    );
    assert_eq!(
        read_runtime_mailbox_message(&env.control_db, id)
            .expect("read claim")
            .expect("claim remains")
            .status,
        RuntimeMailboxMessageStatus::Claimed
    );
    release_unaccepted_runtime_mailbox_messages(&recipient_session, &JsString::from(&env.control_db), &refs)
        .expect("finally release");
    assert_eq!(
        read_runtime_mailbox_message(&env.control_db, id)
            .expect("read release")
            .expect("retry remains")
            .status,
        RuntimeMailboxMessageStatus::Pending
    );
}

const QUESTION_ANSWER_ID: &str = "ask_questions:child:call";

async fn prepare_question_tool_result() -> (TestEnv, i64) {
    let route = Arc::new(std::sync::Mutex::new((String::new(), JsString::default())));
    let target = route.clone();
    let mut tool = pi_coding_agent::core::tools::ask_questions::create_ask_questions_tool_definition();
    tool.name = "receive_answer".into();
    tool.parameters = serde_json::json!({"type":"object","properties":{}});
    tool.execute = Arc::new(move |_, _, _, _, _| {
        let (db, session) = target.lock().unwrap().clone();
        Box::pin(async move {
            let claims = pi_coding_agent::core::session_control_db::take_runtime_mailbox_messages_for_delivery(
                &db,
                &RuntimeMailboxAddress {
                    session_id: session,
                    agent_id: None,
                },
                |_| Ok(true),
                1,
            )
            .unwrap();
            assert_eq!(claims.len(), 1);
            Ok(pi_agent_core::AgentToolResult {
                content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                    "Parent answered questions: A",
                ))],
                details: Some(
                    json!({"runtimeMailboxDelivery":{"controlDbPath":db,"messages":[{"id":claims[0].id,"storeRef":claims[0].store_ref}]}}),
                ),
                is_error: None,
                terminate: None,
            })
        })
    });
    let env = test_env_with_tools(false, vec![tool]).await;
    *route.lock().unwrap() = (env.control_db.clone(), session_id(&env));
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &env.control_db,
        &RuntimeMailboxAddress {
            session_id: session_id(&env),
            agent_id: None,
        },
        std::process::id(),
        Some(&JsString::from(&session_path(&env))),
        Default::default(),
    )
    .unwrap();
    let id = enqueue_stored_message(&env, "answer", QUESTION_ANSWER_ID, None);
    env.session
        .set_active_tools_by_name(&["receive_answer".into()])
        .unwrap();
    env.faux.set_responses(vec![
        faux_assistant_message(
            vec![pi_ai::providers::faux::faux_tool_call(
                "receive_answer",
                Default::default(),
                Some("call".into()),
            )],
            Default::default(),
        )
        .into(),
        faux_assistant_message("done", Default::default()).into(),
    ]);
    (env, id)
}

#[tokio::test(start_paused = true)]
async fn question_tool_result_persists_receipt_before_consuming_answer() {
    let (env, id) = prepare_question_tool_result().await;
    env.session.prompt("ask", PromptOptions::default()).await.unwrap();
    assert_receipts_accepted(&env, &[mailbox_store_ref(&env, QUESTION_ANSWER_ID)]);
    assert!(read_runtime_mailbox_message(&env.control_db, id).unwrap().is_none());
    let records = std::fs::read_to_string(pi_js_compat::js_json::encode_node_utf8(&session_path(&env))).unwrap();
    assert_eq!(
        records
            .lines()
            .filter(|line| line.contains("\"role\":\"toolResult\""))
            .count(),
        1,
        "tool result persisted once"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn question_tool_result_recovers_receipt_after_full_transcript_disk() {
    use pi_coding_agent::core::session_control_db::take_runtime_mailbox_messages_for_delivery;
    use std::{fs, os::unix::fs::symlink, path::PathBuf};

    let (env, id) = prepare_question_tool_result().await;
    lock_session_manager(&env.session_manager)
        .persist_for_recovery()
        .unwrap();
    let session_file = session_path(&env);
    let path = PathBuf::from(pi_js_compat::js_json::encode_node_utf8(&session_file));
    let saved = path.with_extension("saved");
    fs::rename(&path, &saved).unwrap();
    symlink("/dev/full", &path).unwrap();

    env.session.prompt("ask", PromptOptions::default()).await.unwrap();

    assert!(lock_session_manager(&env.session_manager).has_unsaved_entries());
    let receipt = mailbox_store_ref(&env, QUESTION_ANSWER_ID);
    assert_receipts_accepted(&env, std::slice::from_ref(&receipt));
    assert_eq!(
        read_runtime_mailbox_message(&env.control_db, id)
            .unwrap()
            .unwrap()
            .status,
        RuntimeMailboxMessageStatus::Claimed,
        "an unsaved receipt must neither delete nor release the answer"
    );
    let recipient = RuntimeMailboxAddress {
        session_id: session_id(&env),
        agent_id: None,
    };
    assert!(
        take_runtime_mailbox_messages_for_delivery(&env.control_db, &recipient, |_| Ok(true), 1)
            .unwrap()
            .is_empty(),
        "the same answer must not be delivered again while the receipt is unsaved"
    );

    fs::rename(&saved, &path).unwrap();
    lock_session_manager(&env.session_manager)
        .save_unsaved_entries()
        .unwrap();
    let reopened = SessionManager::open_read_only(&session_file, None).unwrap();
    let messages: Vec<_> = reopened
        .get_branch(None)
        .into_iter()
        .filter(|entry| entry.message().is_some())
        .collect();
    let roles: Vec<_> = messages.iter().map(|entry| entry.message().unwrap().role()).collect();
    assert_eq!(roles, ["user", "assistant", "toolResult", "assistant"]);
    assert!(is_mailbox_store_ref_accepted(&messages[2..3], &receipt).unwrap());
}

#[tokio::test(start_paused = true)]
async fn idle_mailbox_prompt_completes_tool_result_and_next_assistant_turn() {
    let env = test_env(false).await;
    assert!(!env.session.runtime_coordination_inbound_disabled());
    env.session.set_active_tools_by_name(&["read".to_owned()]).unwrap();
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    pi_coding_agent::core::session_control_db::register_runtime_mailbox_listener(
        &env.control_db,
        &RuntimeMailboxAddress {
            agent_id: None,
            session_id: session_id(&env),
        },
        std::process::id(),
        Some(&JsString::from(&session_path(&env))),
        Default::default(),
    )
    .expect("listener ready for idle drain");
    advance(30_000).await;
    let fixture_path = std::path::Path::new(&env.cwd).join("mailbox-tool.txt");
    std::fs::write(&fixture_path, "mailbox tool result").expect("tool fixture");
    env.faux.set_responses(vec![
        faux_assistant_message(
            vec![pi_ai::providers::faux::faux_tool_call(
                "read",
                json!({"path":fixture_path}).as_object().unwrap().clone(),
                Some("mailbox-read".to_owned()),
            )],
            FauxAssistantMessageOptions::default(),
        )
        .into(),
        faux_assistant_message("mailbox prompt completed", FauxAssistantMessageOptions::default()).into(),
    ]);
    let id = enqueue_stored_message(&env, "Read the fixture", "mailbox-tool-turn", None);
    assert!(!env.session.is_streaming());

    tokio::time::timeout(Duration::from_secs(5), env.session.drain_runtime_coordination())
        .await
        .unwrap_or_else(|_| {
            panic!(
                "idle mailbox prompt deadlocked after its tool result: {:#?}",
                env.session.messages()
            )
        })
        .expect("mailbox prompt");

    let messages = env.session.messages();
    let result_index = messages
        .iter()
        .position(|message| {
            matches!(message, AgentMessage::ToolResult(result)
            if result.tool_call_id == "mailbox-read" && !result.is_error)
        })
        .unwrap_or_else(|| panic!("successful read tool result missing: {messages:#?}"));
    assert!(
        messages[result_index + 1..].iter().any(|message| matches!(
            message,
            AgentMessage::Assistant(assistant) if assistant.content.iter().any(|block| matches!(
                block,
                pi_ai::types::AssistantContent::Text(text) if text.text == "mailbox prompt completed"
            ))
        )),
        "assistant must continue after the tool result"
    );
    assert_eq!(user_texts(&env.session).len(), 1, "one accepted mailbox prompt");
    assert!(
        read_runtime_mailbox_message(&env.control_db, id)
            .expect("accepted row")
            .is_none()
    );
    assert_receipts_accepted(&env, &[mailbox_store_ref(&env, "mailbox-tool-turn")]);
}

#[tokio::test(start_paused = true)]
async fn idle_drain_delivers_after_tool_result_steer_when_turn_ended_without_tool_result() {
    use pi_coding_agent::core::session_control_db::{
        EnqueueStoredRuntimeMailboxMessageInput, enqueue_stored_runtime_mailbox_message,
        register_runtime_mailbox_listener,
    };
    use pi_js_compat::js_json::encode_node_utf8;

    let env = test_env(false).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    let recipient = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session_id(&env),
    };
    let session_file = session_path(&env);
    register_runtime_mailbox_listener(
        &env.control_db,
        &recipient,
        std::process::id(),
        Some(&session_file),
        Default::default(),
    )
    .expect("listener ready for idle drain");

    let message_id = JsString::from("after-tool-result-steer");
    let id = enqueue_stored_runtime_mailbox_message(
        &env.control_db,
        &EnqueueStoredRuntimeMailboxMessageInput {
            recipient_host: None,
            recipient: recipient.clone(),
            sender: RuntimeMailboxAddress {
                agent_id: Some("supervisor".into()),
                session_id: "parent-session".into(),
            },
            kind: RuntimeMailboxMessageKind::Steer,
            store_ref: RuntimeMailboxStoreRef {
                session_path: session_file,
                message_id: message_id.clone(),
            },
            message: json!({
                "id": message_id,
                "fromAgentId": "supervisor",
                "toAgentId": "main",
                "kind": "steer",
                "status": "pending",
                "body": "Apply the second correction after a tool result",
                "targetCheckpoint": "after_tool_result",
            }),
            updated_at: None,
        },
    )
    .expect("enqueue after-tool-result steer");
    env.faux.set_responses(vec![
        faux_assistant_message("applied the second correction", Default::default()).into(),
    ]);

    env.session
        .drain_runtime_coordination()
        .await
        .expect("idle coordination drain");
    env.session.agent().wait_for_idle().await;

    let prompts = user_texts(&env.session)
        .iter()
        .map(encode_node_utf8)
        .collect::<Vec<_>>();
    assert!(
        prompts
            .iter()
            .any(|prompt| prompt.contains("Apply the second correction after a tool result")),
        "after-tool-result steer was not delivered: {prompts:?}"
    );
    assert!(
        env.session.messages().iter().any(|message| matches!(message,
            AgentMessage::Assistant(assistant) if assistant.content.iter().any(|block| matches!(
                block,
                pi_ai::types::AssistantContent::Text(text) if text.text == "applied the second correction"
            ))
        )),
        "steered response was not recorded: {:#?}",
        env.session.messages()
    );
    assert!(read_runtime_mailbox_message(&env.control_db, id).unwrap().is_none());
    assert_eq!(user_texts(&env.session).len(), 1);
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn listener_heartbeat_refreshes_without_copying_unrelated_history() {
    use pi_coding_agent::core::session_control_db::read_runtime_mailbox_listener;
    if crate::peak_memory::run_isolated() {
        return;
    }
    let env = test_env(false).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let recipient = RuntimeMailboxAddress {
        session_id: session_id(&env),
        agent_id: None,
    };
    let read_listener = || {
        read_runtime_mailbox_listener(&env.control_db, &recipient)
            .unwrap()
            .unwrap()
    };
    let before = read_listener();
    let data = js_json::JsValue::String(JsString::from_utf16(vec![120; 8 * 1024 * 1024]));
    lock_session_manager(&env.session_manager)
        .append_custom_entry(&"unrelated".into(), Some(data))
        .unwrap();
    let measure = crate::peak_memory::measure_growth_kib();
    advance(60_001).await;
    let growth = measure();
    let after = read_listener();
    assert_eq!(after.pid, std::process::id());
    assert!(
        after.updated_at > before.updated_at,
        "listener was not refreshed: {after:?}"
    );
    eprintln!("heartbeat peak growth: {growth} KiB");
    assert!(growth < 8192, "listener copied unrelated history: {growth} KiB");
    env.session.dispose();
}

#[tokio::test(start_paused = true)]
async fn polling_claims_mailbox_messages_only_after_listener_binding() {
    let env = test_env(false).await;
    let message_id = enqueue_stored_message(&env, "Constructor poll wake", "runtime_test_poll", None);

    // The constructor poll timer watches the initial control DB; the target row
    // lives in a different database with no listener yet.
    advance(30_000).await;
    assert!(user_texts(&env.session).is_empty());
    let message = read_runtime_mailbox_message(&env.control_db, message_id)
        .expect("read message")
        .expect("message");
    assert_eq!(message.status, RuntimeMailboxMessageStatus::Pending);

    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    env.faux.set_responses(vec![
        faux_assistant_message("mailbox reply", FauxAssistantMessageOptions::default()).into(),
    ]);
    let second_id = enqueue_stored_message(&env, "Second distinct message", "runtime_test_poll_second", None);
    let second = read_runtime_mailbox_message(&env.control_db, second_id)
        .expect("read second")
        .expect("second");
    let expected_prompt = pi_js_compat::js_format!(
        "{}\n\n{}",
        format_runtime_mailbox_prompt(&message, session_id(&env)).expect("first prompt"),
        format_runtime_mailbox_prompt(&second, session_id(&env)).expect("second prompt")
    );
    advance(30_000).await;
    assert_eq!(user_texts(&env.session), vec![expected_prompt]);
    assert_receipts_accepted(
        &env,
        &[
            mailbox_store_ref(&env, "runtime_test_poll"),
            mailbox_store_ref(&env, "runtime_test_poll_second"),
        ],
    );
    let transcript =
        std::fs::read_to_string(pi_js_compat::js_json::encode_node_utf8(&session_path(&env))).expect("transcript");
    let user_records = transcript
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("record"))
        .filter(|entry| entry["type"] == "message" && entry["message"]["role"] == "user")
        .count();
    assert_eq!(
        user_records, 1,
        "accepted prompt must not be appended again at MessageEnd"
    );
    assert!(
        read_runtime_mailbox_message(&env.control_db, second_id)
            .expect("second removed")
            .is_none()
    );
    // Frozen session-control-db.ts:1092-1101 deletes delivered canonical rows.
    assert!(
        read_runtime_mailbox_message(&env.control_db, message_id)
            .expect("read message")
            .is_none()
    );
    assert_ne!(env.control_db, env.initial_control_db);
}

#[tokio::test(start_paused = true)]
async fn polling_does_not_claim_messages_without_a_matching_listener() {
    let env = test_env(false).await;
    env.session
        .bind_extensions(ExtensionBindings {
            control_db_path: Some(env.control_db.clone().into()),
            ..Default::default()
        })
        .await
        .expect("bind runtime mailbox extensions");
    let other_session = "another-session";
    let message_id = enqueue_stored_message_for(
        &env,
        "Other recipient",
        "runtime_test_other",
        None,
        JsString::from(other_session),
    );
    advance(30_000).await;
    assert!(user_texts(&env.session).is_empty());
    let message = read_runtime_mailbox_message(&env.control_db, message_id)
        .expect("read message")
        .expect("message");
    assert_eq!(message.status, RuntimeMailboxMessageStatus::Pending);
}
