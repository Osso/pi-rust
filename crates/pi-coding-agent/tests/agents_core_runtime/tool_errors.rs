//! QA r145 EEC F3: failed multi-agent tool operations return `isError: true` results.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn spawn_agent_rejects_an_empty_prompt_as_an_error_result() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = test_context(&test, None, None, false).await;
    let handles = create_multi_agent_runtime_handles();
    let created = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&created);
    let factory = ChildAgentSessionFactory::production(move |_input| {
        counter.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(Arc::new(FakeSession::new("child done", Some("child-session"))) as Arc<dyn ChildAgentSession>)
        })
    });

    let result = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        factory,
        json!({"prompt": "   "}),
    ))
    .await
    .expect("spawn result");

    assert_eq!(text(&result), "spawn_agent requires a non-empty prompt");
    assert_eq!(result.is_error, Some(true));
    assert_eq!(created.load(Ordering::SeqCst), 0, "no child session is created");
    assert!(store.list_active_agents().is_empty());
}

#[tokio::test]
async fn close_agent_reports_an_unknown_agent_as_an_error_result() {
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));

    let result = cancel_agent(
        &store,
        &create_multi_agent_runtime_handles(),
        &CancelAgentParams {
            agent_id: "agent_99".into(),
            reason: None,
        },
        &"owner-session".into(),
    )
    .await
    .expect("cancel result");

    assert_eq!(text(&result), "Could not cancel agent_99: agent_not_found");
    assert_eq!(result.is_error, Some(true));
    assert!(store.get_agent(&"agent_99".into()).is_none());
}
