use crate::shared_bundled as bundled;
use pi_js_compat::js_json::JsString;

use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxProviderHandle, FauxResponseStep,
    RegisterFauxProviderOptions, faux_assistant_message, faux_provider,
};
use pi_coding_agent::bundled_extensions::agents_core::session_factories::AgentSessionChildSession;
use pi_coding_agent::core::agent_session::{AgentSession, PromptOptions};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::multi_agent_store::{AgentSnapshot, MultiAgentStore, MultiAgentStoreOptions};
use pi_coding_agent::core::resource_loader::StaticResourceLoader;
use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_js_compat::js_json as json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_coding_agent::bundled_extensions::agents_core::runtime::{
    MultiAgentExtensionOptions, create_multi_agent_runtime_handles, multi_agent_extension,
};
use pi_coding_agent::core::extensions::{Extension, create_extension_runtime, load_extension_from_factory};
async fn registered(options: MultiAgentExtensionOptions) -> Extension {
    load_extension_from_factory(
        Arc::new(move |api| {
            let result = multi_agent_extension(api, &options);
            Box::pin(async move { result })
        }),
        &JsString::from("/fixture"),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        create_extension_runtime(),
        &JsString::from("<first-party:agents-core>"),
    )
    .await
    .expect("agents-core factory")
}

fn agent(id: &str, lifecycle: &str, agent_type: &str) -> AgentSnapshot {
    pi_js_compat::js_json::from_value(&json!({
        "id": id, "parentId": "main", "displayName": "Worker", "agentType": agent_type,
        "lifecycle": lifecycle, "revision": 0, "createdAt": "2026-10-21T00:00:00.000Z",
        "updatedAt": "2026-10-21T00:00:00.000Z", "cwd": "/fixture",
        "permission": {"narrowed": true, "policy": "on-request"}
    }))
    .unwrap()
}

struct LiveFixture {
    _dir: tempfile::TempDir,
    child: AgentSession,
    faux: FauxProviderHandle,
    store: Arc<MultiAgentStore>,
    handles: pi_coding_agent::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles,
    settings: Arc<Mutex<SettingsManager>>,
}

async fn live_fixture() -> LiveFixture {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().display().to_string();
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".into()),
        models: Some(
            [("old", true), ("new", true), ("plain", false)]
                .map(|(id, reasoning)| FauxModelDefinition {
                    id: id.into(),
                    name: None,
                    reasoning: Some(reasoning),
                    input: None,
                    cost: None,
                    context_window: Some(100_000.0),
                    max_tokens: Some(4096.0),
                })
                .to_vec(),
        ),
        ..Default::default()
    });
    let runtime = ModelRegistry::in_memory(AuthStorage::in_memory(
        serde_json::from_value::<serde_json::Map<String, serde_json::Value>>(
            serde_json::json!({"faux": {"type":"api_key", "key":"fixture"}}),
        )
        .unwrap(),
    ))
    .unwrap();
    scripted_registry::register_scripted_provider(&runtime, faux.provider.clone());
    runtime.refresh().unwrap();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    for snapshot in [
        agent("child", "running", "explore"),
        agent("viewed", "running", "explore"),
    ] {
        store.publish_lifecycle_coordinator_snapshot(&snapshot).unwrap();
    }
    store.select_agent_view(&JsString::from("viewed"));
    let settings = Arc::new(Mutex::new(SettingsManager::in_memory(
        Default::default(),
        SettingsManagerCreateOptions::default(),
    )));
    let child = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone().into()),
        agent_dir: Some(cwd.clone().into()),
        model_registry: Some(runtime),
        model: faux.get_model(Some("old")),
        thinking_level: Some(ThinkingLevel::Low),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(SessionManager::in_memory(Some(&JsString::from(&cwd)), None).unwrap()),
        settings_manager: Some(settings.clone()),
        control_db_path: Some(dir.path().join("control.db").display().to_string().into()),
        multi_agent_store: Some(store.clone()),
        multi_agent_agent_id: Some("child".into()),
        disable_runtime_coordination_inbound: true,
        keep_runtime_liveness: false,
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    let handles = create_multi_agent_runtime_handles();
    handles
        .sessions
        .lock()
        .unwrap()
        .insert("child".into(), Arc::new(AgentSessionChildSession::new(child.clone())));
    LiveFixture {
        _dir: dir,
        child,
        faux,
        store,
        handles,
        settings,
    }
}

#[tokio::test]
async fn live_request_keeps_old_model_next_request_uses_effective_model_and_effort() {
    let fixture = live_fixture().await;
    let before_settings =
        pi_js_compat::js_json::to_value(&fixture.settings.lock().unwrap().get_global_settings()).unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let observed = Arc::new(Mutex::new(Vec::new()));
    let first_signal = Arc::new(Mutex::new(None));
    fixture
        .faux
        .set_responses(live_model_response_steps(&started, &release, &observed, &first_signal));
    let child = fixture.child.clone();
    let pending = tokio::spawn(async move { child.prompt("first", PromptOptions::default()).await });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    let extension = registered(MultiAgentExtensionOptions {
        store: Some(fixture.store.clone()),
        runtime_handles: Some(fixture.handles.clone()),
        ..Default::default()
    })
    .await;
    let definition = extension
        .read()
        .tools
        .get("set_agent_model")
        .unwrap()
        .definition
        .clone();
    let harness = bundled::Harness::new(
        vec![extension],
        create_extension_runtime(),
        bundled::HarnessOptions::new("/fixture"),
    )
    .await;
    let published = Arc::new(Mutex::new(Vec::new()));
    let published_for_listener = published.clone();
    let _subscription = fixture.store.subscribe_agent_updates(move |_previous, current| {
        if current.id == "child" {
            published_for_listener.lock().unwrap().push(current.model.clone());
        }
        Ok(())
    });
    let result = (definition.execute)(
        "change".into(),
        json!({"agentId":"child", "provider":" \u{feff}faux\u{a0}", "modelId":" new ", "thinkingLevel":"ultra"}),
        None,
        None,
        Some(harness.runner.create_context()),
    )
    .await
    .unwrap();
    assert_eq!(
        result.details,
        Some(json!({"agentId":"child","provider":"faux","modelId":"new","thinkingLevel":"high"}))
    );
    let publication_states = published.lock().unwrap().clone();
    assert!(!publication_states.is_empty(), "effective model must be published");
    assert!(
        publication_states
            .iter()
            .all(|model| pi_js_compat::js_json::to_value(model).unwrap()
                == json!({"providerId":"faux","modelId":"new","thinkingLevel":"high"})),
        "every published model must already contain effective clamped effort: {publication_states:?}"
    );
    assert!(!pending.is_finished(), "held request must remain in flight");
    assert!(
        !first_signal.lock().unwrap().as_ref().unwrap().aborted(),
        "setter cancelled held request"
    );
    assert_eq!(
        *observed.lock().unwrap(),
        vec![("old".into(), Some(pi_ai::types::ThinkingLevel::Low))]
    );
    assert_effective_child_model(&fixture.store);
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    fixture.child.prompt("second", PromptOptions::default()).await.unwrap();
    assert_eq!(
        *observed.lock().unwrap(),
        vec![
            ("old".into(), Some(pi_ai::types::ThinkingLevel::Low)),
            ("new".into(), Some(pi_ai::types::ThinkingLevel::High))
        ]
    );
    assert_eq!(
        before_settings,
        pi_js_compat::js_json::to_value(&fixture.settings.lock().unwrap().get_global_settings()).unwrap(),
        "child mutation must not change global defaults"
    );
}

fn assert_effective_child_model(store: &MultiAgentStore) {
    assert_eq!(store.get_selected_agent_id(), Some(JsString::from("viewed")));
    assert_eq!(
        pi_js_compat::js_json::to_value(&store.get_agent(&JsString::from("child")).unwrap().model).unwrap(),
        json!({"providerId":"faux","modelId":"new","thinkingLevel":"high"})
    );
}

#[tokio::test]
async fn a_foreman_changes_the_model_of_its_own_child_only() {
    let fixture = live_fixture().await;
    let mut own = fixture.store.get_agent(&JsString::from("child")).unwrap();
    own.parent_id = Some("lead".into());
    own.revision += 1;
    fixture.store.publish_lifecycle_coordinator_snapshot(&own).unwrap();
    let extension = registered(MultiAgentExtensionOptions {
        store: Some(fixture.store.clone()),
        runtime_handles: Some(fixture.handles.clone()),
        ..Default::default()
    })
    .await;
    let definition = extension.read().tools["set_agent_model"].definition.clone();
    let change_as = async |caller: &str| {
        let mut options = bundled::HarnessOptions::new("/fixture");
        options.multi_agent_agent_id = Some(caller.into());
        options.multi_agent_requires_agent_id = true;
        let harness = bundled::Harness::new(vec![], create_extension_runtime(), options).await;
        let params = json!({"agentId":"child", "provider":"faux", "modelId":"new"});
        let ctx = Some(harness.runner.create_context());
        (definition.execute)("change".into(), params, None, None, ctx).await
    };

    let refused = change_as("other").await.unwrap_err();
    assert_eq!(
        refused.message,
        "Could not change the model of child: not a direct child of this agent"
    );
    assert_eq!(fixture.child.model().id, "old");
    change_as("lead").await.unwrap();
    assert_eq!(fixture.child.model().id, "new");
}

type ObservedModelRequests = Arc<Mutex<Vec<(String, Option<pi_ai::types::ThinkingLevel>)>>>;

fn live_model_response_steps(
    started: &Arc<tokio::sync::Notify>,
    release: &Arc<tokio::sync::Notify>,
    observed: &ObservedModelRequests,
    first_signal: &Arc<Mutex<Option<pi_js_compat::abort::AbortSignal>>>,
) -> Vec<FauxResponseStep> {
    let response = |hold: bool| {
        let started = started.clone();
        let release = release.clone();
        let observed = observed.clone();
        let first_signal = first_signal.clone();
        FauxResponseStep::Factory(Arc::new(move |_context, options, _state, model| {
            let started = started.clone();
            let release = release.clone();
            let observed = observed.clone();
            let first_signal = first_signal.clone();
            Box::pin(async move {
                let options = options.expect("request options");
                observed.lock().unwrap().push((model.id, options.reasoning));
                if hold {
                    *first_signal.lock().unwrap() = options.stream.request.signal.clone();
                    started.notify_one();
                    release.notified().await;
                }
                Ok(faux_assistant_message("done", FauxAssistantMessageOptions::default()))
            })
        }))
    };
    vec![response(true), response(false)]
}

#[tokio::test]
async fn a_model_change_becomes_the_default_only_when_it_is_saved() {
    let fixture = live_fixture().await;
    let cwd = fixture._dir.path().display().to_string();
    let parent = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone().into()),
        agent_dir: Some(cwd.clone().into()),
        model_registry: Some(fixture.child.model_registry().clone()),
        model: fixture.faux.get_model(Some("old")),
        thinking_level: Some(ThinkingLevel::Low),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(SessionManager::in_memory(Some(&JsString::from(&cwd)), None).unwrap()),
        settings_manager: Some(fixture.settings.clone()),
        control_db_path: Some(
            fixture
                ._dir
                .path()
                .join("parent-control.db")
                .display()
                .to_string()
                .into(),
        ),
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    let default_model = || {
        let settings = fixture.settings.lock().unwrap();
        (
            settings.get_default_model().cloned(),
            settings.get_default_thinking_level(),
        )
    };
    let before = default_model();
    parent.set_thinking_level(ThinkingLevel::High).unwrap();
    assert_eq!(default_model(), before);
    parent.save_thinking_level_as_default();
    parent
        .set_model(fixture.faux.get_model(Some("plain")).unwrap())
        .await
        .unwrap();
    assert_eq!(parent.model().id, "plain");
    assert_eq!(parent.thinking_level(), ThinkingLevel::Off);
    assert_eq!(default_model(), (before.0, Some(ThinkingLevel::High)));
    parent.save_model_as_default();
    parent.save_thinking_level_as_default();
    let settings = fixture.settings.lock().unwrap();
    assert_eq!(settings.get_default_provider(), Some(&JsString::from("faux")));
    assert_eq!(settings.get_default_model(), Some(&JsString::from("plain")));
    assert_eq!(settings.get_default_thinking_level(), Some(ThinkingLevel::High));
}

use crate::shared_scripted_registry as scripted_registry;

// Shared support is compiled once per integration target.
#[path = "support/bundled.rs"]
pub mod shared_bundled;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
