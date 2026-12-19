use super::*;
use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, RuntimeMailboxMessageKind, register_runtime_mailbox_listener,
};
use std::time::Duration;

#[tokio::test(start_paused = true)]
async fn child_inactivity_warning_wakes_parent_wait_agents() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    seed_child(&store, &test, "child", "child-session");
    let (parent_handles, _parent_runner, parent_ctx) = wait_slice_fixture(&test, &store, None).await;
    let (_, mut child_runner, _) = wait_slice_fixture(&test, &store, Some("child".into())).await;
    let parent_id = parent_ctx.session_manager().unwrap().get_session_id();
    let mut child = context_actions(
        test.control_db_path.clone(),
        Some("child".into()),
        true,
        Some(store.clone()),
    );
    child.get_multi_agent_parent_session_id = Some(Arc::new({
        let id = parent_id.clone();
        move || Some(id.clone())
    }));
    child_runner.bind_core(actions(), child, None).unwrap();
    let parent = RuntimeMailboxAddress {
        session_id: parent_id,
        agent_id: None,
    };
    register_runtime_mailbox_listener(
        &test.control_db_path,
        &parent,
        std::process::id(),
        Some(&test.session_path),
        Default::default(),
    )
    .expect("register parent mailbox listener");

    emit_event(&child_runner, json!({"type":"agent_start"})).await;
    emit_event(&child_runner, json!({"type":"model_request_start"})).await;
    let waiting = wait_agents(&store, &parent_handles, None, Some(&parent_ctx));
    tokio::pin!(waiting);
    tokio::select! {
        biased;
        _ = &mut waiting => panic!("parent wait returned before the child stalled"),
        () = std::future::ready(()) => {}
    }
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(600)).await;
    tokio::task::yield_now().await;
    let rows = list_runtime_mailbox_messages(&test.control_db_path).expect("read runtime mailbox");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].recipient, parent);
    let result = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the inactivity warning should wake the parent wait")
        .expect("parent wait should succeed");

    let prompt = text(&result);
    assert!(prompt.contains("no progress"), "{prompt:?}");
    let warning = &rows[0];
    assert_eq!(warning.kind, RuntimeMailboxMessageKind::ParentRequest);
    let details = result.details.expect("coordination delivery details");
    assert_eq!(
        details["runtimeMailboxDelivery"]["messages"][0]["id"],
        json!(warning.id)
    );
}
