//! `spawn_agent` `networkAccess: "disabled"`: validation, inheritance and recorded agent state.

use super::*;
use pi_coding_agent::core::multi_agent_store::NetworkAccess;
use pi_coding_agent::core::settings_manager::{Settings, SettingsManager};

/// A requester context whose session already runs without network access when `disabled`, using
/// `model` as its current model.
fn requester_context(
    test: &TestDir,
    disabled: bool,
    model: Option<pi_ai::types::Model>,
) -> (ExtensionRunner, ExtensionContext) {
    let session_manager = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from(&test.cwd)), None).expect("session"),
    ));
    let mut settings = SettingsManager::in_memory(Settings::default(), Default::default());
    if disabled {
        settings.disable_session_network();
    }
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
    context_actions.get_model = Arc::new(move || model.clone());
    runner.bind_core(actions(), context_actions, None).unwrap();
    let ctx = runner.create_context();
    (runner, ctx)
}

type ObservedNetworkAccess = Arc<Mutex<Vec<Option<NetworkAccess>>>>;

/// Child factory that records the network access each spawned child receives.
fn recording_factory(observed: &ObservedNetworkAccess) -> ChildAgentSessionFactory {
    let observed = Arc::clone(observed);
    ChildAgentSessionFactory::new(move |input| {
        observed.lock().unwrap().push(input.agent.network_access);
        Box::pin(async {
            Ok(Arc::new(FakeSession::new("child done", Some("child-session"))) as Arc<dyn ChildAgentSession>)
        })
    })
}

async fn spawn_with(
    test: &TestDir,
    store: &Arc<MultiAgentStore>,
    requester_disabled: bool,
    observed: &ObservedNetworkAccess,
    params: Value,
) -> Result<AgentToolResult, pi_coding_agent::core::extensions::types::HandlerError> {
    let (_runner, ctx) = requester_context(test, requester_disabled, None);
    let handles = create_multi_agent_runtime_handles();
    spawn_agent(spawn_runtime_input(
        Arc::clone(store),
        ctx,
        &handles,
        recording_factory(observed),
        params,
    ))
    .await
}

#[tokio::test]
async fn spawn_agent_rejects_invalid_network_access_and_remote_placement() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let observed = ObservedNetworkAccess::default();
    for (requester_disabled, params, message) in [
        (
            false,
            json!({"prompt":"work", "networkAccess":"enabled"}),
            "spawn_agent networkAccess must be \"disabled\"",
        ),
        (
            false,
            json!({"prompt":"work", "networkAccess":false}),
            "spawn_agent networkAccess must be \"disabled\"",
        ),
        (
            false,
            json!({"prompt":"work", "networkAccess":"disabled", "host":"spoke"}),
            "spawn_agent networkAccess \"disabled\" is not supported with host=",
        ),
        (
            true,
            json!({"prompt":"work", "host":"spoke"}),
            "spawn_agent networkAccess \"disabled\" is not supported with host=",
        ),
    ] {
        let error = spawn_with(&test, &store, requester_disabled, &observed, params.clone())
            .await
            .expect_err("invalid network access must fail before starting a child");
        assert_eq!(error.message, message, "{params:?}");
    }
    assert!(observed.lock().unwrap().is_empty());
    assert!(store.list_active_agents().is_empty());
}

/// The requested restriction reaches the child factory and the agent record; a requester that is
/// itself network-disabled passes it to every child, even one that omits the option.
#[tokio::test]
async fn spawn_agent_records_requested_and_inherited_network_access() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let observed = ObservedNetworkAccess::default();
    for (requester_disabled, params, expected) in [
        (false, json!({"prompt":"work"}), None),
        (false, json!({"prompt":"work", "networkAccess":null}), None),
        (
            false,
            json!({"prompt":"work", "networkAccess":"disabled"}),
            Some(NetworkAccess::Disabled),
        ),
        (true, json!({"prompt":"work"}), Some(NetworkAccess::Disabled)),
    ] {
        observed.lock().unwrap().clear();
        let result = spawn_with(&test, &store, requester_disabled, &observed, params.clone())
            .await
            .expect("spawn");
        assert_eq!(*observed.lock().unwrap(), vec![expected], "{params:?}");
        let agent = &result.details.as_ref().expect("spawn details")["agent"];
        let recorded = agent.get("networkAccess").cloned();
        assert_eq!(
            recorded,
            expected.map(|_| json!("disabled")),
            "{params:?}: recorded agent {agent:?}"
        );
        let id = agent["id"].as_string().expect("agent id").clone();
        assert_eq!(store.get_agent(&id).expect("stored agent").network_access, expected);
    }
}

#[tokio::test]
async fn spawn_agent_rejects_network_disabled_child_on_claude_bridge_model() {
    let test = test_dir();
    let store = store_with_persistence(&test);
    let mut model = crate::shared_bundled::test_model(false);
    model.api = "claude-bridge".to_owned();
    model.provider = "claude-bridge".to_owned();
    let (_runner, ctx) = requester_context(&test, false, Some(model));
    let handles = create_multi_agent_runtime_handles();
    let observed = ObservedNetworkAccess::default();
    let error = spawn_agent(spawn_runtime_input(
        Arc::clone(&store),
        ctx,
        &handles,
        recording_factory(&observed),
        json!({"prompt":"work", "networkAccess":"disabled"}),
    ))
    .await
    .expect_err("claude-bridge cannot run a network-disabled child");
    assert_eq!(
        error.message,
        "spawn_agent networkAccess \"disabled\" is not supported with the claude-bridge model provider"
    );
    assert!(observed.lock().unwrap().is_empty());
}
