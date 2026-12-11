//! QA r145 EEC O1: an agent profile whose model the registry does not have fails `spawn_agent`
//! instead of running the child on the parent's model (user decision 2026-12-11).

use super::*;
use pi_coding_agent::core::settings_manager::SettingsManager;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A parent context with a current model and the `hungerg` profile, whose model is not registered.
fn parent_context_with_missing_profile_model(test: &TestDir) -> (ExtensionRunner, ExtensionContext) {
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session"),
    ));
    let profiles = json!({"agents": {"hungerg": {"model": "opencode-go/hungerg-free"}}});
    let settings = SettingsManager::in_memory(profiles.as_object().expect("settings").clone(), Default::default());
    let storage = pi_coding_agent::core::auth_storage::AuthStorage::in_memory(pi_js_compat::js_json::JsObject::new());
    let registry = Arc::new(pi_coding_agent::core::model_registry::ModelRegistry::in_memory(storage).unwrap());
    let mut runner = ExtensionRunner::new(
        Vec::new(),
        create_extension_runtime(),
        &test.cwd,
        session_manager,
        registry,
        Some(Arc::new(Mutex::new(settings))),
    );
    let mut context_actions = context_actions(test.control_db_path.clone(), None, false, None);
    let parent_model = crate::shared_bundled::test_model(false);
    context_actions.get_model = Arc::new(move || Some(parent_model.clone()));
    runner.bind_core(actions(), context_actions, None).unwrap();
    let ctx = runner.create_context();
    (runner, ctx)
}

#[tokio::test]
async fn spawn_agent_fails_when_the_profile_model_is_not_registered() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = parent_context_with_missing_profile_model(&test);
    let created = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&created);
    let factory = ChildAgentSessionFactory::production(move |_input| {
        counter.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(Arc::new(FakeSession::new("child done", Some("child-session"))) as Arc<dyn ChildAgentSession>)
        })
    });

    let error = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &create_multi_agent_runtime_handles(),
        factory,
        json!({"agentType": "hungerg", "prompt": "go"}),
    ))
    .await
    .expect_err("a missing profile model fails the spawn");

    assert_eq!(
        error.message,
        "spawn_agent: model opencode-go/hungerg-free from agent profile hungerg was not found"
    );
    assert_eq!(created.load(Ordering::SeqCst), 0, "no child session is created");
    assert!(store.list_agents().is_empty(), "no agent record is created");
}
