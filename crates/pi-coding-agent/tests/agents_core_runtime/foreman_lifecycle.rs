use super::*;
use pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles;
use pi_coding_agent::core::lifecycle_coordinator::OwnedLifecycleCommandInput;

fn append_success(session: &FakeSession, tool: &str, arguments: Value, details: Value) {
    let mut call = pi_ai::types::AssistantMessage::empty("faux", "faux-1", "faux", 2.0);
    let id = format!("{tool}-{}", session.messages().len());
    let invocation = pi_ai::types::ToolCall::new(id.clone(), tool, arguments.into_object().unwrap());
    call.content.push(pi_ai::types::AssistantContent::ToolCall(invocation));
    call.stop_reason = pi_ai::types::StopReason::ToolUse;
    let result: AgentMessage = json::from_value(&json!({
        "role":"toolResult", "toolCallId":id, "toolName":tool, "details":details,
        "content":[{"type":"text","text":"ok"}], "isError":false, "timestamp":3
    }))
    .unwrap();
    session
        .messages
        .lock()
        .unwrap()
        .extend([Arc::new(AgentMessage::Assistant(Box::new(call))), Arc::new(result)]);
}

#[tokio::test]
async fn foreman_survives_turn_end_accepts_mail_and_stops_only_on_close() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let id = start_foreman(&store, &handles, &ctx).await;
    let agent = store.get_agent(&id).unwrap();
    assert_eq!(agent.lifecycle, AgentLifecycle::Running);
    assert!(handles.sessions.lock().unwrap().contains_key(&id));
    send_follow_up(&store, &ctx, &id).await;
    let rows = list_runtime_mailbox_messages(&test.control_db_path).unwrap();
    assert!(rows.iter().any(|row| row.recipient.session_id == "foreman-session"));
    let params = CancelAgentParams {
        agent_id: id.clone(),
        reason: Some("accepted".into()),
    };
    let result = cancel_agent(&store, &handles, &params, &test.session_id).await.unwrap();
    assert_eq!(result.is_error, None);
    assert_eq!(store.get_agent(&id).unwrap().lifecycle, AgentLifecycle::Aborted);
    assert!(!handles.sessions.lock().unwrap().contains_key(&id));
}

fn append_message(session: &FakeSession, message: Value) {
    let message: AgentMessage = json::from_value(&message).unwrap();
    session.messages.lock().unwrap().push(Arc::new(message));
}

/// Live trace 2026-12-15: after a successful end_turn the model narrated, retried end_turn
/// (rejected by the foreman gate) and stopped with an empty assistant message.
fn append_post_turn_retry(session: &FakeSession) {
    let assistant = |content: Value| json!({"role":"assistant","content":content,"api":"faux","provider":"faux","model":"faux-1","usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":4});
    append_message(session, assistant(json!([{"type":"text","text":"I sent the report."}])));
    let retry = json!([{"type":"toolCall","id":"retry","name":"end_turn","arguments":{"reason":"again"}}]);
    append_message(session, assistant(retry));
    append_message(
        session,
        json!({"role":"toolResult","toolCallId":"retry","toolName":"end_turn","content":[{"type":"text","text":"Continue the goal"}],"isError":true,"timestamp":5}),
    );
    append_message(session, assistant(json!([])));
}

#[tokio::test]
async fn foreman_close_after_report_preserves_last_report_and_completed_notice() {
    assert_close_completes_with_report(|_| {}).await;
}

#[tokio::test]
async fn foreman_close_after_rejected_end_turn_retry_still_completes_with_report() {
    assert_close_completes_with_report(append_post_turn_retry).await;
}

async fn assert_close_completes_with_report(after_turn: fn(&FakeSession)) {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let report = "build green: cargo test exit 0";
    let (id, session) = running_foreman(&store, &handles, &ctx).await;
    for (id, body) in [("message-1", "checking"), ("message-2", report)] {
        append_success(
            &session,
            "contact_parent",
            json!({"body":body}),
            json!({"message":{"id":id,"body":body,"status":"pending"}}),
        );
    }
    append_success(&session, "end_turn", json!({"reason":"Done"}), Value::Null);
    after_turn(&session);
    assert_eq!(store.get_agent(&id).unwrap().lifecycle, AgentLifecycle::Running);
    let params = CancelAgentParams {
        agent_id: id.clone(),
        reason: Some("accepted".into()),
    };
    let result = cancel_agent(&store, &handles, &params, &test.session_id).await.unwrap();
    let agent = store.get_agent(&id).unwrap();
    assert_eq!(agent.lifecycle, AgentLifecycle::Completed);
    assert_eq!(agent.result.unwrap().summary, Some(report.into()));
    assert!(text(&result).contains(report));
    assert_eq!(result.details.unwrap()["agent"]["result"]["summary"], json!(report));
    assert!(!handles.sessions.lock().unwrap().contains_key(&id));
    let notifications = store.list_pending_lifecycle_notifications().unwrap();
    assert!(
        notifications.iter().any(|notice| {
            notice.message.from_agent_id == id
                && notice.lifecycle == LifecycleNotificationLifecycle::Completed
                && notice.message.body.as_ref().is_some_and(|body| body.contains(report))
        }),
        "normal completed notice with last report expected: {notifications:?}"
    );
}

/// Live 2026-12-23: the stop of a detached job only settles after its process ended. A foreman
/// closed meanwhile stayed in `cancelling` until the next restart.
#[tokio::test]
async fn foreman_closed_while_its_detached_job_still_stops_is_aborted_after_the_job() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let detached = Arc::new(Mutex::new(None));
    let factory = detached_child_parent_factory(
        store.clone(),
        detached.clone(),
        pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap(),
        test.session_id.clone(),
    );
    let params = json!({"agentType":"foreman", "prompt":"Run the job."});
    let spawned = spawn_agent(spawn_runtime_input(store.clone(), ctx, &handles, factory, params))
        .await
        .unwrap();
    let id = spawned.details.unwrap()["agent"]["id"].as_string().unwrap().clone();
    wait_until(|| detached.lock().unwrap().is_some()).await;
    let (coordinator, job, ownership) = detached.lock().unwrap().take().unwrap();
    let read_job = || {
        read_multi_agent_agent(&test.control_db_path, &test.session_path, &job.id)
            .unwrap()
            .unwrap()
    };

    let params = CancelAgentParams {
        agent_id: id.clone(),
        reason: None,
    };
    let stop_job_late = async {
        wait_until(|| store.get_agent(&id).unwrap().lifecycle == AgentLifecycle::Cancelling).await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(store.get_agent(&id).unwrap().lifecycle, AgentLifecycle::Cancelling);
        let stopping = read_job();
        assert_eq!(stopping.lifecycle, AgentLifecycle::Cancelling);
        coordinator
            .acknowledge_cancellation(&OwnedLifecycleCommandInput {
                agent: stopping,
                ownership,
            })
            .unwrap();
    };
    let (closed, ()) = tokio::join!(cancel_agent(&store, &handles, &params, &test.session_id), stop_job_late);

    assert_eq!(read_job().lifecycle, AgentLifecycle::Aborted);
    assert_eq!(store.get_agent(&id).unwrap().lifecycle, AgentLifecycle::Aborted);
    assert!(text(&closed.unwrap()).starts_with("Cancelled "));
    let persisted = read_multi_agent_agent(&test.control_db_path, &test.session_path, &id).unwrap();
    assert_eq!(persisted.unwrap().lifecycle, AgentLifecycle::Aborted);
}

async fn wait_until(condition: impl Fn() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !condition() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition within 2 s");
}

#[tokio::test]
async fn foreman_bridge_spawns_a_child_that_reports_to_its_mailbox() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_main, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let id = start_foreman(&store, &handles, &ctx).await;
    let (_child, child_ctx) =
        test_context_with_store(&test, Some(store.clone()), Some(id.to_utf8().unwrap()), true).await;
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(store.clone()),
        runtime_handles: Some(handles.clone()),
        create_child_session: Some(fake_factory("child evidence", true)),
        ..Default::default()
    });
    let request = json!({"method":"agents.spawn","params":{"agentType":"implement","prompt":"Build"}});
    let result = handler.handle(&request, &child_ctx, None, None).await.unwrap();
    assert_eq!(result["agent"]["parentId"], json!(id));
    let child_id = result["agent"]["id"].as_string().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while store.get_agent(child_id).unwrap().lifecycle != AgentLifecycle::Completed {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let wait = wait_agents(&store, &handles, None, Some(&ctx));
    let wake = tokio::time::timeout(std::time::Duration::from_millis(150), wait).await;
    assert!(wake.is_err(), "main wait must not consume the foreman's child result");
    let notifications = store.list_pending_lifecycle_notifications().unwrap();
    assert!(
        notifications
            .iter()
            .any(|n| n.message.to_agent_id == id && &n.message.from_agent_id == child_id)
    );
    cancel_agent(
        &store,
        &handles,
        &CancelAgentParams {
            agent_id: id,
            reason: None,
        },
        &test.session_id,
    )
    .await
    .unwrap();
}

pub(super) async fn start_foreman(
    store: &Arc<MultiAgentStore>,
    handles: &MultiAgentRuntimeHandles,
    ctx: &ExtensionContext,
) -> JsString {
    running_foreman(store, handles, ctx).await.0
}

async fn running_foreman(
    store: &Arc<MultiAgentStore>,
    handles: &MultiAgentRuntimeHandles,
    ctx: &ExtensionContext,
) -> (JsString, Arc<FakeSession>) {
    let session = Arc::new(FakeSession::new("proof ready", Some("foreman-session")));
    let child = session.clone();
    let factory = ChildAgentSessionFactory::new(move |_| {
        let child = child.clone();
        Box::pin(async move { Ok(child as Arc<dyn ChildAgentSession>) })
    });
    let goal = "Verify the build and report its exit status.";
    let params = json!({"agentType":"foreman", "prompt":goal});
    let result = spawn_agent(spawn_runtime_input(
        store.clone(),
        ctx.clone(),
        handles,
        factory,
        params,
    ))
    .await
    .unwrap();
    let id = result.details.unwrap()["agent"]["id"].as_string().unwrap().clone();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while session.messages().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        json::to_value(session.messages()[0].as_ref()).unwrap()["content"],
        json!(goal)
    );
    (id, session)
}

async fn send_follow_up(store: &Arc<MultiAgentStore>, ctx: &ExtensionContext, id: &JsString) {
    let params = SendAgentMessageParams {
        to_agent_id: id.clone(),
        message: "Check the release build too.".into(),
        file_refs: None,
        thread_id: None,
        to_host: None,
        to_session_id: None,
    };
    let sent = send_agent_message(store, &params, Some(ctx), None).await.unwrap();
    assert_eq!(sent.is_error, None, "{:?}", text(&sent));
}
