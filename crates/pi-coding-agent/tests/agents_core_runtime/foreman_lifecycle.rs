use super::*;
use pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles;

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
    id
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
