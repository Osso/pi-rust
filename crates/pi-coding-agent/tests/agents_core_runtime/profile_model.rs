//! QA r145 EEC O1: an agent profile whose model the registry does not have fails `spawn_agent`
//! instead of running the child on the parent's model (user decision 2026-12-11).

use super::*;
use pi_coding_agent::bundled_extensions::agents_core::shared::SpawnContext;
use pi_coding_agent::core::settings_manager::SettingsManager;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A parent context with a current model and the given settings.
fn parent_context(test: &TestDir, settings: Value) -> (ExtensionRunner, ExtensionContext) {
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session"),
    ));
    let agent_dir = test._dir.path();
    std::fs::write(
        agent_dir.join("settings.json"),
        pi_js_compat::js_json::stringify_lossless(&settings),
    )
    .unwrap();
    let settings = SettingsManager::create(
        &test.cwd.clone().into(),
        Some(&agent_dir.to_str().unwrap().into()),
        Default::default(),
    )
    .unwrap();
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
    let profiles = json!({"agents": {"hungerg": {"model": "opencode-go/hungerg-free"}}});
    let (_runner, ctx) = parent_context(&test, json!({"agents":{"hungerg":{"model":"demo/old"}}}));
    std::fs::write(
        test._dir.path().join("settings.json"),
        pi_js_compat::js_json::stringify_lossless(&profiles),
    )
    .unwrap();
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

fn acp_settings(sandbox_profile: &str) -> Value {
    json!({"agents": {"agy": {"acp": ["agy", "acp"], "context": "inherit"}}, "sandboxProfile": sandbox_profile})
}

/// A session whose turn does not end.
struct WorkingSession;

impl ChildAgentSession for WorkingSession {
    fn dispose(&self) -> BoxFuture<'static, Result<(), JsString>> {
        Box::pin(async { Ok(()) })
    }

    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        Vec::new()
    }

    fn prompt(&self, _text: JsString, _expand_prompt_templates: bool) -> BoxFuture<'static, Result<(), JsString>> {
        Box::pin(std::future::pending())
    }

    fn transcript(&self) -> Option<pi_coding_agent::core::multi_agent_store::AgentTranscriptMetadata> {
        None
    }
}

fn unused_factory() -> ChildAgentSessionFactory {
    ChildAgentSessionFactory::production(|_input| Box::pin(async { Err("no session expected".into()) }))
}

#[tokio::test]
async fn acp_profile_gets_a_fresh_task_and_refuses_later_messages() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let (_runner, ctx) = parent_context(&test, acp_settings("full-access"));
    let contexts = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&contexts);
    let factory = ChildAgentSessionFactory::production(move |input| {
        seen.lock().unwrap().push(input.context);
        Box::pin(async { Ok(Arc::new(WorkingSession) as Arc<dyn ChildAgentSession>) })
    });
    let handles = create_multi_agent_runtime_handles();
    let params = json!({"agentType": "agy", "prompt": "go", "context": "inherit"});
    spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx.clone(),
        &handles,
        factory,
        params,
    ))
    .await
    .expect("spawn");

    assert_eq!(*contexts.lock().unwrap(), [SpawnContext::Fresh]);
    let agent = store.list_agents().remove(0);
    let model = agent.model.expect("model");
    assert_eq!((model.provider_id.as_str(), model.model_id.as_str()), ("acp", "agy"));

    let message = SendAgentMessageParams {
        to_agent_id: agent.id.clone(),
        message: "also do this".into(),
        ..Default::default()
    };
    let sent = send_agent_message(&store, &message, Some(&ctx), None)
        .await
        .expect("message");
    assert_eq!(sent.is_error, Some(true));
    assert!(text(&sent).contains("takes one complete task"));

    let steered = request_agent_steering(
        &store,
        &AgentSteeringRequest {
            agent_id: agent.id,
            message: "also do this".into(),
            file_refs: None,
            from_user: None,
            target_checkpoint: None,
        },
        &AgentSteeringRuntimeBinding {
            actor_agent_id: None,
            control_db_path: test.control_db_path.clone().into(),
            session_id: test.session_path.clone(),
        },
        None,
    )
    .expect("steering");
    let pi_coding_agent::bundled_extensions::agents_core::control_runtime::AgentSteeringRequestResult::Err {
        error,
        ..
    } = steered
    else {
        panic!("an ACP agent accepted steering");
    };
    assert!(error.to_utf8_lossy().contains("takes one complete task"));
}

#[tokio::test]
async fn acp_profile_is_refused_where_pi_restricts_the_child() {
    let cases = [
        ("workspace-write", json!({"agentType": "agy", "prompt": "go"})),
        (
            "full-access",
            json!({"agentType": "agy", "prompt": "go", "networkAccess": "disabled"}),
        ),
    ];
    for (sandbox_profile, params) in cases {
        let test = test_dir();
        let store = store_with_persistence(&test);
        let (_runner, ctx) = parent_context(&test, acp_settings(sandbox_profile));
        let handles = create_multi_agent_runtime_handles();
        let spawn = spawn_runtime_input(Arc::clone(&store), ctx, &handles, unused_factory(), params);
        let error = spawn_agent(spawn).await.expect_err("restricted session");
        assert!(
            error.message.to_utf8_lossy().contains("outside Pi's sandbox"),
            "{error:?}"
        );
        assert!(store.list_agents().is_empty(), "no agent record is created");
    }
}

#[tokio::test]
async fn foreman_profile_with_an_acp_program_is_refused() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let settings = json!({"agents": {"foreman": {"acp": ["agy", "acp"]}}, "sandboxProfile": "full-access"});
    let (_runner, ctx) = parent_context(&test, settings);
    let params = json!({"agentType": "foreman", "prompt": "go"});
    let handles = create_multi_agent_runtime_handles();
    let error = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        unused_factory(),
        params,
    ))
    .await
    .expect_err("ACP foreman");
    assert!(
        error
            .message
            .to_utf8_lossy()
            .contains("foreman cannot run in an ACP program"),
        "{error:?}"
    );
    assert!(store.list_agents().is_empty(), "no agent record is created");
}
