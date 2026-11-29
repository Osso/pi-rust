//! Behavioral tests for `extensions/agents-core/src/session-factories.ts`
//! production child and attached session factories.

use crate::shared_oracle as oracle;
use pi_js_compat::js_json::{JsObject, JsString};
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::types::AgentMessage;
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxProviderHandle, FauxResponseFactory, FauxResponseStep,
    RegisterFauxProviderOptions, faux_assistant_message, faux_provider, faux_tool_call,
};
use pi_ai::request::BoxFuture;
use pi_ai::types::StopReason;
use pi_coding_agent::bundled_extensions::agents_core::child_report::{
    CHILD_REPORT_GUIDELINE, MISSING_CHILD_REPORT_ERROR, MISSING_CHILD_RESPONSE_ERROR,
    create_child_end_turn_tool_definition,
};
use pi_coding_agent::bundled_extensions::agents_core::end_design_tool::create_end_design_tool_definition;
use pi_coding_agent::bundled_extensions::agents_core::session_factories::{
    AgentSessionChildSession, ChildExtensionFactories, CreateChildSessionManager,
    ProductionAttachedSessionFactoryOptions, ProductionChildAgentSessionFactoryOptions, UnboundChildAgentSession,
    create_production_attached_session_factory, create_production_child_agent_session_factory,
    spawn_prompt_validation_message, validate_goal_objective,
};
use pi_coding_agent::bundled_extensions::agents_core::shared::{
    AttachedSessionDispatchInput, ChildAgentDispatchInput, ChildAgentSession, SpawnContext,
};
use pi_coding_agent::core::agent_session::{AgentSession, MultiAgentRuntimeRole};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::types::SessionStartReason;
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::multi_agent_store::{
    AgentModel, AgentPermission, AgentSnapshot, AgentTranscriptMetadata, MultiAgentStore, MultiAgentStoreOptions,
};
use pi_coding_agent::core::resource_loader::{InlineExtension, StaticResourceLoader};
use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
use pi_coding_agent::core::session_manager::{SessionManager, SharedSessionManager, lock_session_manager};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsValue as Value;

fn faux_model(id: &str, name: &str) -> FauxModelDefinition {
    FauxModelDefinition {
        id: id.to_owned(),
        name: Some(name.into()),
        reasoning: Some(true),
        input: None,
        cost: None,
        context_window: Some(100_000.0),
        max_tokens: Some(4096.0),
    }
}

fn faux() -> FauxProviderHandle {
    faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        models: Some(vec![faux_model("faux-1", "Faux Model")]),
        ..Default::default()
    })
}

fn faux_design() -> FauxProviderHandle {
    faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux-design".to_owned()),
        models: Some(vec![
            faux_model("designer", "Designer"),
            faux_model("implementer", "Implementer"),
        ]),
        ..Default::default()
    })
}

async fn faux_runtime(faux: &FauxProviderHandle) -> ModelRegistry {
    let mut data = pi_js_compat::js_json::JsObject::new();
    data.insert(
        JsString::from(faux.provider.id()),
        json!({"type": "api_key", "key": "faux-key"}),
    );
    let runtime = ModelRegistry::in_memory(AuthStorage::in_memory(data)).unwrap();
    scripted_registry::register_scripted_provider(&runtime, Arc::clone(&faux.provider));
    runtime
}

type FauxRequestObservations = Arc<Mutex<Vec<(String, Option<String>)>>>;

fn record_faux_request(
    observed: &FauxRequestObservations,
    options: Option<pi_ai::request::SimpleStreamOptions>,
    model: pi_ai::types::Model,
) {
    let reasoning = options
        .and_then(|options| options.reasoning)
        .map(|level| format!("{level:?}").to_lowercase());
    observed
        .lock()
        .expect("observed faux requests")
        .push((model.id, reasoning));
}

fn faux_end_design_response(observed: FauxRequestObservations, handoff: &'static str) -> FauxResponseStep {
    let response: FauxResponseFactory = Arc::new(move |_context, options, _state, model| {
        let observed = Arc::clone(&observed);
        Box::pin(async move {
            record_faux_request(&observed, options, model);
            let mut arguments = JsObject::new();
            arguments.insert("handoff".into(), json!(handoff));
            Ok(faux_assistant_message(
                faux_tool_call("end_design", arguments, None),
                FauxAssistantMessageOptions {
                    stop_reason: Some(StopReason::ToolUse),
                    ..Default::default()
                },
            ))
        })
    });
    FauxResponseStep::Factory(response)
}

fn faux_text_response(observed: FauxRequestObservations, text: &'static str) -> FauxResponseStep {
    let response: FauxResponseFactory = Arc::new(move |_context, options, _state, model| {
        let observed = Arc::clone(&observed);
        Box::pin(async move {
            record_faux_request(&observed, options, model);
            Ok(faux_assistant_message(text, FauxAssistantMessageOptions::default()))
        })
    });
    FauxResponseStep::Factory(response)
}

struct TestEnv {
    _dir: tempfile::TempDir,
    cwd: String,
    agent_dir: String,
    control_db: String,
    session: AgentSession,
    session_manager: SharedSessionManager,
}

async fn test_env_with_settings(settings: Option<Value>) -> TestEnv {
    test_env_with_faux(faux(), settings).await.0
}

async fn test_env_with_faux(faux: FauxProviderHandle, settings: Option<Value>) -> (TestEnv, FauxProviderHandle) {
    let dir = tempfile::tempdir().expect("temp dir");
    let cwd = dir.path().join("repo").display().to_string();
    std::fs::create_dir_all(&cwd).expect("cwd");
    let agent_dir = dir.path().join("agent").display().to_string();
    std::fs::create_dir_all(&agent_dir).expect("agent dir");
    if let Some(settings) = settings {
        std::fs::write(
            std::path::Path::new(&agent_dir).join("settings.json"),
            serde_json::to_string(&settings).expect("settings json"),
        )
        .expect("settings file");
    }
    let session_dir = dir.path().join("sessions").display().to_string();
    let control_db = dir.path().join("control.db").display().to_string();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let mut manager = SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(session_dir)), None)
        .expect("session manager");
    manager
        .set_metadata_control_db_path(Some(&JsString::from(&control_db)), Default::default())
        .expect("metadata control db");
    let result = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone().into()),
        agent_dir: Some(agent_dir.clone().into()),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(manager),
        ..Default::default()
    })
    .await
    .expect("parent session");
    let session_manager = result.session.session_manager_handle();
    (
        TestEnv {
            _dir: dir,
            cwd,
            agent_dir,
            control_db,
            session: result.session,
            session_manager,
        },
        faux,
    )
}

async fn test_env() -> TestEnv {
    test_env_with_settings(None).await
}

fn user_message(text: JsString) -> AgentMessage {
    pi_js_compat::js_json::from_value(&json!({
        "role": "user",
        "content": text,
        "timestamp": 1
    }))
    .expect("user message")
}

fn append_user(session_manager: &SharedSessionManager, text: impl Into<JsString>) {
    lock_session_manager(session_manager)
        .append_message(user_message(text.into()))
        .expect("append user");
}

fn assistant_message(text: &str) -> pi_ai::types::AssistantMessage {
    let mut message = pi_ai::types::AssistantMessage::empty("faux", "faux-1", "faux", 2.0);
    message
        .content
        .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
            text,
        )));
    message
}

fn append_assistant(session_manager: &SharedSessionManager, text: &str) {
    lock_session_manager(session_manager)
        .append_message(AgentMessage::Assistant(Box::new(assistant_message(text))))
        .expect("append assistant");
}

fn session_texts(session_manager: &SharedSessionManager) -> Vec<JsString> {
    lock_session_manager(session_manager)
        .build_session_context()
        .messages
        .iter()
        .map(message_text)
        .collect()
}

fn message_text(message: &AgentMessage) -> JsString {
    match message {
        AgentMessage::User(user) => match &user.content {
            pi_ai::types::UserContent::Text(text) => text.clone(),
            pi_ai::types::UserContent::Blocks(blocks) => JsString::join(
                blocks
                    .iter()
                    .filter_map(|block| match block {
                        pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
                        pi_ai::types::TextOrImageContent::Image(_) => None,
                    })
                    .collect::<Vec<_>>(),
                "\n",
            ),
        },
        AgentMessage::Assistant(assistant) => JsString::join(
            assistant
                .content
                .iter()
                .filter_map(|part| match part {
                    pi_ai::types::AssistantContent::Text(text) => Some(text.text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            "\n",
        ),
        other => JsString::from(format!("{other:?}")),
    }
}

fn child_agent(env: &TestEnv, id: &str, display_name: &str) -> AgentSnapshot {
    AgentSnapshot {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id: id.to_owned().into(),
        parent_id: Some("main".to_owned().into()),
        display_name: display_name.to_owned().into(),
        agent_type: "explore".into(),
        origin: None,
        lifecycle: pi_coding_agent::core::multi_agent_store::AgentLifecycle::Running,
        revision: 0,
        created_at: "2026-06-21T00:00:00.000Z".to_owned().into(),
        updated_at: "2026-06-21T00:00:00.000Z".to_owned().into(),
        cwd: env.cwd.clone().into(),
        worktree: None,
        model: Some(AgentModel {
            provider_id: "faux".to_owned(),
            model_id: "faux-1".to_owned(),
            thinking_level: Some("high".to_owned()),
        }),
        account: None,
        permission: AgentPermission {
            policy: "on-request".into(),
            inherited_from: None,
            narrowed: true,
        },
        slot: None,
        transcript: None,
        event_stream: None,
        worker: None,
        detached: None,
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: Default::default(),
    }
}

/// Minimal `UnboundChildAgentSession` backed by the manager passed through options.
struct FakeChildSession {
    session_manager: SharedSessionManager,
    summary: String,
    events: Arc<Mutex<Vec<&'static str>>>,
    shutdown_error: Option<JsString>,
    dispose_error: Option<JsString>,
}

impl FakeChildSession {
    fn new(session_manager: SharedSessionManager, summary: &str) -> Self {
        Self {
            session_manager,
            summary: summary.to_owned(),
            events: Default::default(),
            shutdown_error: None,
            dispose_error: None,
        }
    }
}

impl ChildAgentSession for FakeChildSession {
    fn dispose(&self) -> BoxFuture<'static, Result<(), JsString>> {
        let events = Arc::clone(&self.events);
        let error = self.dispose_error.clone();
        Box::pin(async move {
            events.lock().unwrap().push("dispose");
            error.map_or(Ok(()), Err)
        })
    }
    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        lock_session_manager(&self.session_manager)
            .build_session_context()
            .messages
            .into_iter()
            .map(Arc::new)
            .collect()
    }

    fn prompt(&self, text: JsString, _expand_prompt_templates: bool) -> BoxFuture<'static, Result<(), JsString>> {
        let manager = Arc::clone(&self.session_manager);
        let summary = self.summary.clone();
        Box::pin(async move {
            append_user(&manager, &text);
            append_assistant(&manager, &summary);
            Ok(())
        })
    }

    fn transcript(&self) -> Option<AgentTranscriptMetadata> {
        None
    }
}

impl UnboundChildAgentSession for FakeChildSession {
    fn emit_session_shutdown(&self) -> BoxFuture<'static, Result<(), JsString>> {
        let events = Arc::clone(&self.events);
        let error = self.shutdown_error.clone();
        Box::pin(async move {
            events.lock().unwrap().push("shutdown");
            error.map_or(Ok(()), Err)
        })
    }
    fn bind_extensions(&self) -> BoxFuture<'static, Result<(), JsString>> {
        Box::pin(async { Ok(()) })
    }

    fn session_manager(&self) -> SharedSessionManager {
        Arc::clone(&self.session_manager)
    }
}

#[derive(Default)]
struct Captured {
    options: Mutex<Option<CreateAgentSessionOptions>>,
    manager: Mutex<Option<SharedSessionManager>>,
    calls: Mutex<usize>,
    events: Arc<Mutex<Vec<&'static str>>>,
    shutdown_error: Mutex<Option<JsString>>,
    dispose_error: Mutex<Option<JsString>>,
}

type TestCreateSession = Arc<
    dyn Fn(CreateAgentSessionOptions) -> BoxFuture<'static, Result<Arc<dyn UnboundChildAgentSession>, JsString>>
        + Send
        + Sync,
>;

fn create_child_session(captured: Arc<Captured>, summary: &'static str) -> TestCreateSession {
    Arc::new(move |options: CreateAgentSessionOptions| {
        *captured.calls.lock().expect("calls") += 1;
        let manager = Arc::new(Mutex::new(options.session_manager.clone().expect("session manager")));
        *captured.manager.lock().expect("manager") = Some(Arc::clone(&manager));
        *captured.options.lock().expect("options") = Some(options);
        let events = Arc::clone(&captured.events);
        let shutdown_error = captured.shutdown_error.lock().unwrap().clone();
        let dispose_error = captured.dispose_error.lock().unwrap().clone();
        Box::pin(async move {
            let mut session = FakeChildSession::new(manager, summary);
            session.events = events;
            session.shutdown_error = shutdown_error;
            session.dispose_error = dispose_error;
            Ok(Arc::new(session) as Arc<dyn UnboundChildAgentSession>)
        })
    })
}

fn create_session_manager() -> CreateChildSessionManager {
    Arc::new(|cwd: &JsString, session_dir: Option<&JsString>, options| {
        SessionManager::create(cwd, session_dir, Some(options)).map_err(|error| error.message().clone())
    })
}

fn child_options(
    env: &TestEnv,
    captured: Arc<Captured>,
    extension_factories: Option<ChildExtensionFactories>,
    store: Option<Arc<MultiAgentStore>>,
) -> ProductionChildAgentSessionFactoryOptions {
    ProductionChildAgentSessionFactoryOptions {
        browser_agent_config_root: None,
        agent_dir: Some(env.agent_dir.clone().into()),
        create_session: create_child_session(captured, "fresh child done"),
        create_session_manager: create_session_manager(),
        extension_factories,
        multi_agent_store: store,
        session_dir: None,
    }
}

fn child_input(env: &TestEnv, agent: AgentSnapshot, context: SpawnContext, prompt: &str) -> ChildAgentDispatchInput {
    ChildAgentDispatchInput {
        active_tool_call_id: None,
        agent,
        context,
        ctx: env.session.extension_runner().create_context(),
        prompt: prompt.to_owned().into(),
        signal: None,
    }
}

fn captured_session_manager(captured: &Captured) -> SharedSessionManager {
    captured
        .manager
        .lock()
        .expect("manager")
        .clone()
        .expect("session manager")
}

#[tokio::test]
async fn production_bound_child_exposes_the_live_model_and_effort_surface() {
    let env = test_env().await;
    let mut options = child_options(&env, Arc::new(Captured::default()), None, None);
    options.create_session = Arc::new(|mut options| {
        options.resource_loader = Some(StaticResourceLoader::new());
        Box::pin(async move {
            let faux = faux();
            let registry = faux_runtime(&faux).await;
            registry.refresh().unwrap();
            options.model_registry = Some(registry);
            let created = create_agent_session(options).await.map_err(|error| error.message)?;
            Ok(Arc::new(
                pi_coding_agent::bundled_extensions::agents_core::session_factories::AgentSessionChildSession::new(
                    created.session,
                ),
            ) as Arc<dyn UnboundChildAgentSession>)
        })
    });
    let factory = create_production_child_agent_session_factory(options);
    let child = factory
        .call(child_input(
            &env,
            child_agent(&env, "child", "worker"),
            SpawnContext::Fresh,
            "task",
        ))
        .await
        .unwrap();
    let target = child
        .session_mutation_target()
        .expect("bound child must retain the live mutation surface");
    assert_eq!(target.model().unwrap().id, "faux-1");
    target
        .set_thinking_level(pi_agent_core::harness::ThinkingLevel::High)
        .unwrap();
    assert_eq!(target.thinking_level(), pi_agent_core::harness::ThinkingLevel::High);
    assert!(target.model_registry().find("faux", "faux-1").is_some());
    assert!(
        target
            .cycle_model(pi_coding_agent::core::agent_session::CycleDirection::Forward)
            .await
            .unwrap()
            .is_none()
    );
    child.dispose().await.unwrap();
}

#[tokio::test]
async fn child_factory_repin_rejects_unavailable_recorded_attached_model() {
    let env = test_env().await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let mut agent = child_agent(&env, "attached", "saved session");
    agent.origin = Some(pi_coding_agent::core::multi_agent_store::AgentOrigin::Attached);
    agent.model = Some(AgentModel {
        provider_id: "faux".to_owned(),
        model_id: "retired-model".to_owned(),
        thinking_level: Some("high".to_owned()),
    });

    let result = factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "resume saved work"))
        .await;

    assert_eq!(
        result.err(),
        Some("Recorded session model is unavailable: faux/retired-model".into())
    );
    assert_eq!(*captured.calls.lock().expect("factory calls"), 0);
}

#[tokio::test]
async fn child_factory_repin_uses_parent_project_trust_for_same_cwd() {
    let env = test_env().await;
    let rules_dir = std::path::Path::new(&env.cwd).join(".pi/rules");
    std::fs::create_dir_all(&rules_dir).expect("project rules directory");
    std::fs::write(rules_dir.join("trust-probe.md"), "CHILD_TRUST_PROBE").expect("project rule");

    for parent_trusted in [false, true] {
        env.session
            .settings_manager_handle()
            .lock()
            .expect("parent settings")
            .set_project_trusted(parent_trusted);
        let system_prompt = Arc::new(Mutex::new(None));
        let observed_prompt = Arc::clone(&system_prompt);
        let mut options = child_options(&env, Arc::new(Captured::default()), None, None);
        options.create_session = Arc::new(move |options| {
            let observed_prompt = Arc::clone(&observed_prompt);
            Box::pin(async move {
                let result = create_agent_session(options).await.map_err(|error| error.message)?;
                *observed_prompt.lock().expect("child prompt") = Some(result.session.system_prompt());
                Ok(Arc::new(AgentSessionChildSession::new(result.session)) as Arc<dyn UnboundChildAgentSession>)
            })
        });
        let factory = create_production_child_agent_session_factory(options);
        let child = factory
            .call(child_input(
                &env,
                child_agent(&env, "trust-child", "trust probe"),
                SpawnContext::Fresh,
                "check project trust",
            ))
            .await
            .expect("build trusted child");
        let prompt = system_prompt
            .lock()
            .expect("captured prompt")
            .clone()
            .expect("system prompt");
        assert_eq!(prompt.contains("CHILD_TRUST_PROBE"), parent_trusted);
        child.dispose().await.expect("dispose child");
    }
}

#[tokio::test]
async fn child_factory_repin_uses_stored_and_default_project_trust_for_other_cwds() {
    let env = test_env().await;
    let parent_dir = std::path::Path::new(&env.cwd).parent().expect("test parent directory");
    let agent_dir = JsString::from(&env.agent_dir);
    let trust_store = pi_coding_agent::core::trust_manager::ProjectTrustStore::new(&agent_dir).expect("trust store");
    let cases = [
        (
            "stored-trusted",
            Some(pi_coding_agent::core::trust_manager::ProjectTrustDecision::Trusted),
            false,
            true,
        ),
        (
            "stored-untrusted",
            Some(pi_coding_agent::core::trust_manager::ProjectTrustDecision::Untrusted),
            false,
            false,
        ),
        ("unknown-with-rules", None, true, false),
        ("unknown-without-rules", None, false, true),
    ];

    for (name, decision, has_rules, expected_trust) in cases {
        let child_cwd = parent_dir.join(name);
        std::fs::create_dir_all(&child_cwd).expect("child cwd");
        let child_cwd = child_cwd.display().to_string();
        if let Some(decision) = decision {
            trust_store
                .set(&JsString::from(&child_cwd), decision)
                .expect("stored trust decision");
        }
        if has_rules {
            let rules_dir = std::path::Path::new(&child_cwd).join(".pi/rules");
            std::fs::create_dir_all(&rules_dir).expect("child project rules");
            std::fs::write(rules_dir.join("trust-probe.md"), "CHILD_TRUST_PROBE").expect("child rule");
        }

        let observed_trust = Arc::new(Mutex::new(None));
        let captured_trust = Arc::clone(&observed_trust);
        let mut options = child_options(&env, Arc::new(Captured::default()), None, None);
        options.create_session = Arc::new(move |options| {
            let trust = options
                .settings_manager
                .as_ref()
                .map(|settings| settings.lock().expect("child settings").is_project_trusted());
            *captured_trust.lock().expect("observed project trust") = trust;
            Box::pin(async move {
                let result = create_agent_session(options).await.map_err(|error| error.message)?;
                Ok(Arc::new(AgentSessionChildSession::new(result.session)) as Arc<dyn UnboundChildAgentSession>)
            })
        });
        let factory = create_production_child_agent_session_factory(options);
        let mut agent = child_agent(&env, "trust-child", "trust probe");
        agent.cwd = child_cwd.into();
        let child = factory
            .call(child_input(&env, agent, SpawnContext::Fresh, "check project trust"))
            .await
            .expect("build child with resolved project trust");

        assert_eq!(
            *observed_trust.lock().expect("observed project trust"),
            Some(expected_trust)
        );
        child.dispose().await.expect("dispose child");
    }
}

#[tokio::test]
async fn bound_child_dispose_emits_shutdown_before_releasing_the_session() {
    let mut ts = oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    for (shutdown_error, dispose_error) in [
        (None, None),
        (Some("shutdown failed"), None),
        (None, Some("dispose failed")),
        (Some("shutdown failed"), Some("dispose failed")),
    ] {
        let source = ts.request(
            &json!({"id":5,"op":"childSessionDisposal","shutdownError":shutdown_error,"disposeError":dispose_error}),
        );
        assert_eq!(source["ok"], json!(true), "{source:?}");
        let env = test_env().await;
        let captured = Arc::new(Captured::default());
        *captured.shutdown_error.lock().unwrap() = shutdown_error.map(JsString::from);
        *captured.dispose_error.lock().unwrap() = dispose_error.map(JsString::from);
        let factory =
            create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
        let child = factory
            .call(child_input(
                &env,
                child_agent(&env, "child", "worker"),
                SpawnContext::Fresh,
                "task",
            ))
            .await
            .unwrap();
        let error = child.dispose().await.err();
        assert_eq!(
            source["output"],
            json!({"events":*captured.events.lock().unwrap(),"error":error})
        );
    }
}

#[tokio::test]
async fn public_spawn_profile_validation_and_initial_model_match_frozen() {
    use pi_coding_agent::bundled_extensions::agents_core::runtime::{
        MultiAgentExtensionOptions, create_multi_agent_pi_request_handler,
    };
    use pi_coding_agent::bundled_extensions::agents_core::shared::ChildAgentSessionFactory;
    let mut ts = oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    let cases = [
        (true, None, json!({})),
        (
            true,
            None,
            json!({"agents":{"default":{"model":"faux/faux-1","thinkingLevel":"xhigh","context":"fresh"}}}),
        ),
        (
            true,
            Some("configured"),
            json!({"agents":{"configured":{"thinkingLevel":"high"}}}),
        ),
        (false, Some("missing"), json!({})),
        (true, Some("missing"), json!({"agents":{"z-last":{},"a-first":{}}})),
    ];
    let mut mismatches = Vec::new();
    for (persisted, agent_type, settings) in cases {
        let env = test_env_with_settings(Some(settings.clone())).await;
        env.session
            .set_thinking_level(pi_agent_core::harness::ThinkingLevel::High)
            .unwrap();
        let store = Arc::new(MultiAgentStore::new(Default::default()));
        if persisted {
            lock_session_manager(&env.session_manager)
                .persist_for_recovery()
                .unwrap();
            store.set_persistence_session_manager(Some(&*lock_session_manager(&env.session_manager)));
        }
        let source = ts.request(&json!({
            "id":43,"op":"spawnProfile","persisted":persisted,"agentType":agent_type,
            "settings":settings,"model":env.session.model(),"cwd":env.cwd,
            "sessionDir":env._dir.path().join("source-sessions").to_str().unwrap(),
            "db":env._dir.path().join("source-control.db").to_str().unwrap(),
        }));
        assert_eq!(source["ok"], json!(true), "{source:?}");
        let captured = Arc::new(Mutex::new(Value::Null));
        let observed = Arc::clone(&captured);
        let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
            store: Some(store),
            create_child_session: Some(ChildAgentSessionFactory::new(move |input| {
                *observed.lock().unwrap() = json!({"model":input.agent.model,"context":match input.context {SpawnContext::Fresh=>"fresh",SpawnContext::Inherit=>"inherit"}});
                Box::pin(async { Err("stop after profile capture".into()) })
            })),
            ..Default::default()
        });
        let mut params = json!({"prompt":"task"});
        if let Some(agent_type) = agent_type {
            params["agentType"] = json!(agent_type);
        }
        let error = handler
            .handle(
                &json!({"method":"agents.spawn","params":params}),
                &env.session.extension_runner().create_context(),
                None,
                None,
            )
            .await
            .err()
            .map(|error| error.message);
        let actual = json!({"captured":captured.lock().unwrap().clone(),"error":error});
        if actual != source["output"] {
            mismatches
                .push(json!({"settings":settings,"agentType":agent_type,"actual":actual,"expected":source["output"]}));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{}",
        pi_js_compat::js_json::stringify_lossless(&json!(mismatches))
    );
}

#[tokio::test]
async fn factory_options_match_frozen_parent_registry_tools_and_settings() {
    let mut ts = oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    for attached in [false, true] {
        for agent_type in ["explore", "browser"] {
            let env =
                test_env_with_settings(Some(json!({"agents": {agent_type: {"tools": ["grep", "end_turn"]}}}))).await;
            let captured = Arc::new(Captured::default());
            let mut agent = child_agent(&env, "child", "worker");
            agent.agent_type = agent_type.into();
            agent.model = None;
            let session_dir = lock_session_manager(&env.session_manager).get_session_dir().clone();
            append_user(&env.session_manager, "existing");
            lock_session_manager(&env.session_manager)
                .persist_for_recovery()
                .unwrap();
            let session_path = lock_session_manager(&env.session_manager)
                .get_session_file()
                .cloned()
                .unwrap();
            let source = ts.request(&json!({
                "id": 20, "op": "factoryOptions", "agentType": agent_type,
                "cwd": env.cwd, "agentDir": env.agent_dir, "sessionDir": session_dir,
                "controlDbPath": env.control_db, "sessionPath": session_path,
                "tools": ["grep", "end_turn"], "attached": attached,
            }));
            assert_eq!(source["ok"], json!(true), "{source:?}");
            if attached {
                create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
                    browser_agent_config_root: None,
                    agent_dir: Some(env.agent_dir.clone().into()),
                    create_session: create_child_session(Arc::clone(&captured), "done"),
                    extension_factories: None,
                    multi_agent_store: None,
                    session_dir: None,
                })
                .call(AttachedSessionDispatchInput {
                    active_tool_call_id: None,
                    agent,
                    ctx: env.session.extension_runner().create_context(),
                    prompt: "task".into(),
                    signal: None,
                    session_path,
                })
                .await
                .unwrap();
            } else {
                create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None))
                    .call(child_input(&env, agent, SpawnContext::Fresh, "task"))
                    .await
                    .unwrap();
            }
            let options = captured.options.lock().unwrap().take().unwrap();
            let native = json!({
                "excludeTools": options.exclude_tools,
                "tools": options.tools,
                "customTools": options.custom_tool_definitions.iter().map(|tool| tool.name.clone()).collect::<Vec<_>>(),
                "parentRegistry": options.model_registry.as_ref().is_some_and(|registry| registry.find("faux", "faux-1").is_some()),
                "settingsOverride": options.settings_manager.is_some(),
            });
            assert_eq!(native, source["output"], "attached={attached}, type={agent_type}");
        }
    }
}

#[tokio::test]
async fn child_end_turn_requires_a_current_task_report_then_uses_the_core_tool() {
    let env = test_env().await;
    let definition = create_child_end_turn_tool_definition();
    let context = env.session.extension_runner().create_context();
    assert!(definition.description.contains(CHILD_REPORT_GUIDELINE));
    assert_eq!(
        definition
            .prompt_guidelines
            .as_ref()
            .and_then(|guidelines| guidelines.last()),
        Some(&JsString::from(CHILD_REPORT_GUIDELINE))
    );

    let no_prompt = (definition.execute)(
        "end-without-prompt".to_owned(),
        json!({"reason":"Done"}),
        None,
        None,
        Some(context.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(no_prompt.message, MISSING_CHILD_REPORT_ERROR);

    append_user(&env.session_manager, "Previous task");
    lock_session_manager(&env.session_manager)
        .append_message(AgentMessage::Assistant(Box::new(assistant_message("Old report"))))
        .unwrap();
    append_user(&env.session_manager, "Current task");
    let rejected = (definition.execute)(
        "end-without-report".to_owned(),
        json!({"reason":"Done"}),
        None,
        None,
        Some(context.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(rejected.message, MISSING_CHILD_REPORT_ERROR);

    lock_session_manager(&env.session_manager)
        .append_message(AgentMessage::Assistant(Box::new(assistant_message("Current report"))))
        .unwrap();
    let completed = (definition.execute)(
        "end-with-report".to_owned(),
        json!({"reason":"Done"}),
        None,
        None,
        Some(context),
    )
    .await
    .unwrap();
    assert_eq!(completed.terminate, Some(true));
}

#[tokio::test]
async fn child_end_turn_accepts_successful_parent_delivery_without_assistant_text() {
    let env = test_env().await;
    let definition = create_child_end_turn_tool_definition();
    append_user(&env.session_manager, "Current task");

    let mut assistant = pi_ai::types::AssistantMessage::empty("faux", "faux-1", "faux", 2.0);
    let arguments = json!({"body":"Current child report"})
        .as_object()
        .expect("tool call arguments")
        .clone();
    assistant
        .content
        .push(pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
            "parent-report",
            "contact_parent",
            arguments,
        )));
    assistant.stop_reason = StopReason::ToolUse;
    lock_session_manager(&env.session_manager)
        .append_message(AgentMessage::Assistant(Box::new(assistant)))
        .expect("append parent report call");
    let result: AgentMessage = pi_js_compat::js_json::from_value(&json!({
        "role":"toolResult",
        "toolCallId":"parent-report",
        "toolName":"contact_parent",
        "content":[{"type":"text","text":"Contacted parent."}],
        "details":{"message":{"id":"message-1","status":"pending"}},
        "isError":false,
        "timestamp":3
    }))
    .expect("parent delivery result");
    lock_session_manager(&env.session_manager)
        .append_message(result)
        .expect("append parent delivery result");

    let completed = (definition.execute)(
        "end-after-parent-report".to_owned(),
        json!({"reason":"Done"}),
        None,
        None,
        Some(env.session.extension_runner().create_context()),
    )
    .await
    .expect("a successful contact_parent report is sufficient for a child");
    assert_eq!(completed.terminate, Some(true));
}

#[tokio::test]
async fn browser_factory_reads_only_the_configured_root_like_frozen() {
    let mut ts = oracle::TsOracle::spawn(
        "agents-core-repin-oracle.ts",
        "packages/coding-agent/extensions/agents-core/src",
    );
    for attached in [false, true] {
        let env = test_env().await;
        append_user(&env.session_manager, "parent");
        lock_session_manager(&env.session_manager)
            .persist_for_recovery()
            .unwrap();
        let session_path = lock_session_manager(&env.session_manager)
            .get_session_file()
            .cloned()
            .unwrap();
        let root = env._dir.path().join("restricted-config");
        std::fs::create_dir(&root).unwrap();
        let inside = root.join("allowed.md");
        let outside = env._dir.path().join("outside.md");
        std::fs::write(&inside, "restricted marker").unwrap();
        std::fs::write(&outside, "must not be readable").unwrap();
        for path in [&inside, &outside] {
            let source = ts.request(&json!({"id":44,"op":"factoryOptions","attached":attached,
                "agentType":"browser","cwd":env.cwd,"agentDir":env.agent_dir,"controlDbPath":env.control_db,
                "sessionPath":session_path,"browserRoot":root.to_str().unwrap(),"readPath":path.to_str().unwrap(),
            }));
            assert_eq!(source["ok"], json!(true), "{source:?}");
            let captured = Arc::new(Captured::default());
            let mut agent = child_agent(&env, "browser", "reader");
            agent.agent_type = "browser".into();
            if attached {
                create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
                    agent_dir: Some(env.agent_dir.clone().into()),
                    browser_agent_config_root: Some(root.to_str().unwrap().into()),
                    create_session: create_child_session(Arc::clone(&captured), "done"),
                    extension_factories: None,
                    multi_agent_store: None,
                    session_dir: None,
                })
                .call(AttachedSessionDispatchInput {
                    active_tool_call_id: None,
                    agent,
                    ctx: env.session.extension_runner().create_context(),
                    prompt: "task".into(),
                    signal: None,
                    session_path: session_path.clone(),
                })
                .await
                .unwrap();
            } else {
                let mut options = child_options(&env, Arc::clone(&captured), None, None);
                options.browser_agent_config_root = Some(root.to_str().unwrap().into());
                create_production_child_agent_session_factory(options)
                    .call(child_input(&env, agent, SpawnContext::Fresh, "task"))
                    .await
                    .unwrap();
            }
            let options = captured.options.lock().unwrap().take().unwrap();
            let read_tool = options
                .custom_tool_definitions
                .iter()
                .find(|tool| tool.name == "read")
                .expect("browser read tool");
            let result =
                (read_tool.execute)("read".into(), json!({"path":path.to_str().unwrap()}), None, None, None).await;
            let native = match result {
                Ok(result) => json!({"value":pi_js_compat::js_json::to_value(&result).unwrap()}),
                Err(error) => json!({"error":error.message}),
            };
            assert_eq!(native, source["output"]["readResult"]);
            if path == &inside {
                assert!(
                    native["value"]["content"][0]["text"]
                        .as_string()
                        .unwrap()
                        .contains("restricted marker")
                );
            } else {
                assert!(native.get("error").is_some());
            }
        }
    }
}

#[tokio::test]
async fn spawned_and_attached_children_register_parent_history_search() {
    for attached in [false, true] {
        for agent_type in ["explore", "browser"] {
            let env = test_env().await;
            append_user(&env.session_manager, "parent");
            lock_session_manager(&env.session_manager)
                .persist_for_recovery()
                .expect("persist parent session");
            let session_path = lock_session_manager(&env.session_manager)
                .get_session_file()
                .cloned()
                .expect("parent transcript path");
            let captured = Arc::new(Captured::default());
            let mut agent = child_agent(&env, agent_type, "worker");
            agent.agent_type = agent_type.into();

            if attached {
                create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
                    agent_dir: Some(env.agent_dir.clone().into()),
                    browser_agent_config_root: Some(env.agent_dir.clone().into()),
                    create_session: create_child_session(Arc::clone(&captured), "done"),
                    extension_factories: None,
                    multi_agent_store: None,
                    session_dir: None,
                })
                .call(AttachedSessionDispatchInput {
                    active_tool_call_id: None,
                    agent,
                    ctx: env.session.extension_runner().create_context(),
                    prompt: "task".into(),
                    signal: None,
                    session_path,
                })
                .await
                .expect("attach child session");
            } else {
                let mut options = child_options(&env, Arc::clone(&captured), None, None);
                options.browser_agent_config_root = Some(env.agent_dir.clone().into());
                create_production_child_agent_session_factory(options)
                    .call(child_input(&env, agent, SpawnContext::Fresh, "task"))
                    .await
                    .expect("spawn child session");
            }

            let options = captured.options.lock().unwrap().take().expect("child options");
            let names = options
                .custom_tool_definitions
                .iter()
                .map(|tool| tool.name.clone())
                .collect::<Vec<_>>();
            assert!(
                names.contains(&"search_parent_session_history".into()),
                "{attached}, {agent_type}: {names:?}"
            );
            if agent_type == "browser" {
                assert!(names.contains(&"read".into()), "{attached}, {agent_type}: {names:?}");
            }
        }
    }
}

#[tokio::test]
async fn fresh_child_gets_its_own_session_with_only_the_assignment() {
    let env = test_env().await;
    append_user(&env.session_manager, "Parent-only context marker");
    append_assistant(&env.session_manager, "Parent-only assistant marker");
    let parent_messages_before = session_texts(&env.session_manager);
    let parent_session_id = lock_session_manager(&env.session_manager).get_session_id().to_owned();
    let parent_session_file = lock_session_manager(&env.session_manager).get_session_file().cloned();
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(
        &env,
        Arc::clone(&captured),
        None,
        Some(Arc::clone(&store)),
    ));
    let agent = child_agent(&env, "agent_child", "Explorer");

    let child = factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "Handle isolated task"))
        .await
        .expect("child session");
    child
        .prompt("Handle isolated task".to_owned().into(), true)
        .await
        .expect("prompt");

    {
        let captured_options = captured.options.lock().expect("options");
        let options = captured_options.as_ref().expect("options");
        assert_eq!(options.cwd.clone(), Some(JsString::from(&env.cwd)));
        assert_eq!(options.agent_dir.clone(), Some(JsString::from(&env.agent_dir)));
        assert_eq!(
            options.multi_agent_agent_id.clone(),
            Some(JsString::from("agent_child"))
        );
        assert_eq!(
            options.multi_agent_parent_session_id.clone(),
            Some(parent_session_id.clone())
        );
        assert!(options.multi_agent_requires_agent_id);
        assert_eq!(options.multi_agent_runtime_role, Some(MultiAgentRuntimeRole::Child));
        assert!(options.multi_agent_store.is_some());
        assert_eq!(
            options.exclude_tools.clone().expect("exclude tools"),
            vec![
                "agent_viewer",
                "answer_question",
                "answer_user_question",
                "attach_session_agent",
                "close_agent",
                "set_agent_model",
                "rename_agent",
                "steer_agent",
                "wait_agent",
                "ask_supervisor",
                "manage_goal",
                "change_working_directory",
                "set_session_name",
            ]
        );
        assert_eq!(
            options.thinking_level,
            Some(pi_agent_core::harness::ThinkingLevel::High)
        );
        assert_eq!(options.model.as_ref().map(|model| model.id.as_str()), Some("faux-1"));
        let event = options.session_start_event.clone().expect("session start event");
        assert_eq!(event.reason, SessionStartReason::Fork);
        assert_eq!(event.previous_session_file, parent_session_file);
    }

    let child_manager = captured_session_manager(&captured);
    assert_eq!(
        session_texts(&child_manager),
        vec!["Handle isolated task".to_owned(), "fresh child done".to_owned()]
    );
    let child_id = lock_session_manager(&child_manager).get_session_id().to_owned();
    let child_file = lock_session_manager(&child_manager).get_session_file().cloned();
    assert_ne!(child_id, parent_session_id);
    assert_ne!(child_file, parent_session_file);
    assert_eq!(session_texts(&env.session_manager), parent_messages_before);
    assert_eq!(*captured.calls.lock().expect("calls"), 1);
}

#[tokio::test]
async fn inherited_child_forks_the_parent_prefix() {
    let env = test_env().await;
    append_user(&env.session_manager, "Inherited parent context marker");
    append_assistant(&env.session_manager, "Inherited parent assistant marker");
    let parent_messages_before = session_texts(&env.session_manager);
    let parent_session_file = lock_session_manager(&env.session_manager)
        .get_session_file()
        .cloned()
        .expect("persisted parent");
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let agent = child_agent(&env, "agent_child", "Explorer");

    let child = factory
        .call(child_input(
            &env,
            agent,
            SpawnContext::Inherit,
            "Continue integrated task",
        ))
        .await
        .expect("child session");
    let previous_messages = child.messages();
    assert_eq!(
        pi_coding_agent::bundled_extensions::agents_core::child_response::read_current_child_assistant_text(
            &child.messages(),
            &previous_messages
        )
        .unwrap_err(),
        JsString::from(MISSING_CHILD_RESPONSE_ERROR)
    );
    child
        .prompt("Continue integrated task".to_owned().into(), true)
        .await
        .expect("prompt");
    assert_eq!(
        pi_coding_agent::bundled_extensions::agents_core::child_response::read_current_child_assistant_text(
            &child.messages(),
            &previous_messages
        )
        .unwrap(),
        Some("fresh child done".into())
    );

    let child_manager = captured_session_manager(&captured);
    assert_eq!(
        session_texts(&child_manager),
        vec![
            "Inherited parent context marker".to_owned(),
            "Inherited parent assistant marker".to_owned(),
            "Continue integrated task".to_owned(),
            "fresh child done".to_owned(),
        ]
    );
    let parent_header = {
        let manager = lock_session_manager(&child_manager);
        manager.get_header().and_then(|header| header.parent_session().cloned())
    };
    assert_eq!(parent_header, Some(parent_session_file));
    assert_ne!(
        lock_session_manager(&child_manager).get_session_id(),
        lock_session_manager(&env.session_manager).get_session_id()
    );
    assert_eq!(session_texts(&env.session_manager), parent_messages_before);
}

#[tokio::test]
async fn inherited_child_copies_only_the_active_tool_call_branch() {
    let env = test_env().await;
    append_user(&env.session_manager, "Shared branch prefix");
    let active_leaf = lock_session_manager(&env.session_manager)
        .append_message(AgentMessage::Assistant(Box::new(assistant_message(
            "Active branch response",
        ))))
        .expect("active leaf");
    lock_session_manager(&env.session_manager)
        .branch(&active_leaf)
        .expect("branch active");
    append_user(&env.session_manager, "Later branch only");
    append_assistant(&env.session_manager, "Later branch response");
    lock_session_manager(&env.session_manager)
        .branch(&active_leaf)
        .expect("branch back");
    let tool_entry = lock_session_manager(&env.session_manager)
        .append_message(assistant_with_tool_call("spawn_agent", "spawn_agent-call"))
        .expect("tool call entry");
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let agent = child_agent(&env, "agent_child", "Explorer");
    let mut input = child_input(&env, agent, SpawnContext::Inherit, "Continue active branch");
    input.active_tool_call_id = Some("spawn_agent-call".to_owned());

    let child = factory.call(input).await.expect("child session");
    child
        .prompt("Continue active branch".to_owned().into(), true)
        .await
        .expect("prompt");

    let child_manager = captured_session_manager(&captured);
    let texts = session_texts(&child_manager);
    assert_eq!(
        texts,
        vec![
            "Shared branch prefix".to_owned(),
            "Active branch response".to_owned(),
            "Continue active branch".to_owned(),
            "fresh child done".to_owned(),
        ]
    );
    assert!(!texts.contains(&JsString::from("Later branch only")));
    let branch = lock_session_manager(&child_manager).get_branch(None);
    assert!(
        branch.iter().all(|entry| entry.id() != Some(&tool_entry)),
        "active spawn call must not be copied"
    );
}

#[tokio::test]
async fn inherited_child_rejects_an_unpersisted_parent() {
    let dir = tempfile::tempdir().expect("temp dir");
    let cwd = dir.path().display().to_string();
    let faux = faux();
    let runtime = faux_runtime(&faux).await;
    let model = faux.get_model(None).expect("model");
    let result = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone().into()),
        agent_dir: Some(cwd.clone().into()),
        model_registry: Some(runtime),
        model: Some(model),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(SessionManager::in_memory(Some(&JsString::from(&cwd)), None).expect("in-memory")),
        control_db_path: Some(dir.path().join("control.db").display().to_string().into()),
        ..Default::default()
    })
    .await
    .expect("parent session");
    let session_manager = result.session.session_manager_handle();
    let env = TestEnv {
        _dir: dir,
        cwd: cwd.clone(),
        agent_dir: cwd.clone(),
        control_db: String::new(),
        session: result.session,
        session_manager,
    };
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let error = factory
        .call(child_input(
            &env,
            child_agent(&env, "agent_child", "Explorer"),
            SpawnContext::Inherit,
            "Continue integrated task",
        ))
        .await
        .err()
        .expect("unpersisted parent");
    assert_eq!(error, "Cannot inherit context from an unpersisted parent session");
    assert_eq!(*captured.calls.lock().expect("calls"), 0);
}

#[tokio::test]
async fn invalid_prompts_fail_before_session_creation() {
    let env = test_env().await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));

    let empty = factory
        .call(child_input(
            &env,
            child_agent(&env, "agent_child", "Explorer"),
            SpawnContext::Fresh,
            "   ",
        ))
        .await
        .err()
        .expect("empty prompt");
    assert_eq!(empty, "spawn_agent requires a non-empty prompt");

    let long = "x".repeat(10_001);
    let too_long = factory
        .call(child_input(
            &env,
            child_agent(&env, "agent_child", "Explorer"),
            SpawnContext::Fresh,
            &long,
        ))
        .await
        .err()
        .expect("long prompt");
    assert_eq!(too_long, "spawn_agent prompt too long (10001 > 10000 chars)");
    assert_eq!(*captured.calls.lock().expect("calls"), 0);

    let validation = validate_goal_objective("   ");
    assert_eq!(JsString::from(spawn_prompt_validation_message(&validation)), empty);
}

#[tokio::test]
async fn active_tool_call_identity_must_be_non_empty() {
    for context in [SpawnContext::Inherit, SpawnContext::Fresh] {
        let env = test_env().await;
        append_user(&env.session_manager, "parent");
        let captured = Arc::new(Captured::default());
        let factory =
            create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
        let mut input = child_input(&env, child_agent(&env, "agent_child", "Explorer"), context, "Continue");
        input.active_tool_call_id = Some("  ".to_owned());
        let error = factory.call(input).await.err().expect("blank tool call id");
        assert_eq!(
            error,
            "Cannot inherit context: active tool call identity must be non-empty"
        );
    }
}

#[tokio::test]
async fn inherited_child_rejects_an_active_tool_call_outside_the_parent_branch() {
    let env = test_env().await;
    append_user(&env.session_manager, "Parent prefix");
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let mut input = child_input(
        &env,
        child_agent(&env, "agent_child", "Explorer"),
        SpawnContext::Inherit,
        "Continue",
    );
    input.active_tool_call_id = Some("missing-call".to_owned());
    let error = factory.call(input).await.err().expect("missing tool call");
    assert_eq!(
        error,
        "Cannot inherit context: active tool call missing-call is not in the parent branch"
    );
}

#[tokio::test]
async fn goal_extension_factory_is_filtered_from_child_sessions() {
    let env = test_env().await;
    let captured = Arc::new(Captured::default());
    let goal = InlineExtension::Factory {
        extension_path: Some("<first-party:goal>".to_owned().into()),
        factory: Arc::new(|_pi| Box::pin(async { Ok(()) })),
    };
    let probe = InlineExtension::Factory {
        extension_path: Some("<first-party:probe>".to_owned().into()),
        factory: Arc::new(|_pi| Box::pin(async { Ok(()) })),
    };
    let factory = create_production_child_agent_session_factory(child_options(
        &env,
        Arc::clone(&captured),
        Some(ChildExtensionFactories::Static(vec![goal, probe])),
        None,
    ));
    factory
        .call(child_input(
            &env,
            child_agent(&env, "agent_child", "Explorer"),
            SpawnContext::Fresh,
            "Run",
        ))
        .await
        .expect("child session");
    let captured_options = captured.options.lock().expect("options");
    let options = captured_options.as_ref().expect("options");
    let paths: Vec<Option<&JsString>> = options
        .extension_factories
        .iter()
        .map(InlineExtension::explicit_extension_path)
        .collect();
    assert_eq!(paths, vec![Some(&JsString::from("<first-party:probe>"))]);
}

#[tokio::test]
async fn end_design_registration_is_conditional_and_matches_the_frozen_tool_contract() {
    let env = test_env_with_settings(Some(json!({
        "agents": {
            "design-and-implement": {"implementAs": "implement"},
            "browser": {"implementAs": "implement"},
            "implement": {"model": "faux/faux-1"}
        }
    })))
    .await;
    let captured = Arc::new(Captured::default());
    let mut options = child_options(&env, Arc::clone(&captured), None, None);
    options.browser_agent_config_root = Some(env.agent_dir.clone().into());
    let factory = create_production_child_agent_session_factory(options);

    let mut designer = child_agent(&env, "agent_designer", "Designer");
    designer.agent_type = "design-and-implement".into();
    factory
        .call(child_input(&env, designer, SpawnContext::Fresh, "Design"))
        .await
        .expect("designer child");
    {
        let captured_options = captured.options.lock().expect("options");
        let definitions = &captured_options.as_ref().expect("options").custom_tool_definitions;
        let end_design = definitions.last().expect("end_design is appended last");
        assert_eq!(end_design.name, "end_design");
        assert_eq!(end_design.label, JsString::from("End Design"));
        assert_eq!(
            end_design.description,
            JsString::from(
                "End the design phase and continue implementing in this session on the \"implement\" profile's model. Call it once, after the design is decided and its acceptance tests are committed."
            )
        );
        assert_eq!(
            end_design.prompt_guidelines,
            Some(vec![JsString::from(
                "Decide the design and commit failing acceptance tests first, then call end_design with the handoff and implement it."
            )])
        );
        assert_eq!(end_design.approval_required, Some(false));
        assert_eq!(end_design.parameters["type"].as_str(), Some("object"));
        assert_eq!(end_design.parameters["additionalProperties"].as_bool(), Some(false));
        let required = end_design.parameters["required"].as_array().expect("required");
        assert_eq!(required.len(), 1);
        assert_eq!(required[0].as_str(), Some("handoff"));
        let handoff = &end_design.parameters["properties"]["handoff"];
        assert_eq!(handoff["type"].as_str(), Some("string"));
        assert_eq!(handoff["minLength"].as_u64(), Some(1));
        assert_eq!(handoff["pattern"].as_str(), Some(r"\S"));
        assert_eq!(
            handoff["description"].as_str(),
            Some("The design to implement: decided rules, edge cases, design note path, and acceptance-test commit.")
        );
    }

    let mut browser = child_agent(&env, "agent_browser", "Browser");
    browser.agent_type = "browser".into();
    factory
        .call(child_input(&env, browser, SpawnContext::Fresh, "Browse"))
        .await
        .expect("browser child");
    {
        let captured_options = captured.options.lock().expect("options");
        let definitions = &captured_options.as_ref().expect("options").custom_tool_definitions;
        let names: Vec<_> = definitions.iter().map(|definition| definition.name.as_str()).collect();
        assert_eq!(names.first().copied(), Some("end_turn"));
        let read_index = names.iter().position(|name| *name == "read").expect("browser read");
        let end_design_index = names.iter().position(|name| *name == "end_design").expect("end_design");
        assert!(read_index < end_design_index);
        assert_eq!(names.last().copied(), Some("end_design"));
    }

    let mut implementer = child_agent(&env, "agent_implementer", "Implementer");
    implementer.agent_type = "implement".into();
    factory
        .call(child_input(&env, implementer, SpawnContext::Fresh, "Implement"))
        .await
        .expect("implementer child");
    let captured_options = captured.options.lock().expect("options");
    let definitions = &captured_options.as_ref().expect("options").custom_tool_definitions;
    assert!(!definitions.iter().any(|definition| definition.name == "end_design"));
}

#[tokio::test]
async fn end_design_switches_to_the_implementation_model_for_next_requests_and_rejects_repeat() {
    let settings = json!({
        "agents": {
            "design-and-implement": {"implementAs": "implement"},
            "implement": {"model": "faux-design/implementer", "thinkingLevel": "low"}
        }
    });
    let (env, faux) = test_env_with_faux(faux_design(), Some(settings)).await;
    let observed = Arc::new(Mutex::new(Vec::new()));
    faux.set_responses(vec![
        faux_end_design_response(Arc::clone(&observed), "Credit only on the final boss kill."),
        faux_end_design_response(Arc::clone(&observed), "again"),
        faux_text_response(Arc::clone(&observed), "implemented"),
    ]);

    let mut options = child_options(&env, Arc::new(Captured::default()), None, None);
    options.create_session = Arc::new(|options| {
        Box::pin(async move {
            let result = create_agent_session(options)
                .await
                .map_err(|error| error.message.clone())?;
            Ok(Arc::new(AgentSessionChildSession::new(result.session)) as Arc<dyn UnboundChildAgentSession>)
        })
    });
    let factory = create_production_child_agent_session_factory(options);
    let mut agent = child_agent(&env, "agent_designer", "Designer");
    agent.agent_type = "design-and-implement".into();
    agent.model = Some(AgentModel {
        provider_id: "faux-design".to_owned(),
        model_id: "designer".to_owned(),
        thinking_level: Some("high".to_owned()),
    });
    let child = factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "Design then implement"))
        .await
        .expect("child session");
    child
        .prompt("Design then implement".into(), true)
        .await
        .expect("child prompt");

    assert_eq!(faux.get_pending_response_count(), 0);
    assert_eq!(
        *observed.lock().expect("observed faux requests"),
        vec![
            ("designer".to_owned(), Some("high".to_owned())),
            ("implementer".to_owned(), Some("low".to_owned())),
            ("implementer".to_owned(), Some("low".to_owned())),
        ]
    );
    let tool_results: Vec<_> = child
        .messages()
        .into_iter()
        .filter_map(|message| match message.as_ref() {
            AgentMessage::ToolResult(result) if result.tool_name == "end_design" => {
                let serialized = json::to_value(result).expect("tool result JSON");
                Some((result.is_error, json::stringify_lossless(&serialized)))
            }
            _ => None,
        })
        .collect();
    assert_eq!(tool_results.len(), 2);
    assert!(!tool_results[0].0);
    assert!(
        tool_results[0]
            .1
            .contains("Design ended. From your next request you run faux-design/implementer at effort low.")
    );
    assert!(tool_results[0].1.contains("Credit only on the final boss kill."));
    assert!(tool_results[0].1.contains("\"thinkingLevel\":\"low\""));
    assert!(tool_results[1].0);
    assert!(
        tool_results[1]
            .1
            .contains("Design already ended: this agent already runs faux-design/implementer")
    );
}

#[tokio::test]
async fn end_design_reports_missing_and_unknown_profile_models_exactly() {
    let cases = [
        (
            json!({"agents": {"implement": {"thinkingLevel": "low"}}}),
            "Agent profile \"implement\" has no model",
        ),
        (
            json!({"agents": {"implement": {"model": "faux/missing"}}}),
            "Model not found: faux/missing",
        ),
    ];
    for (settings, expected_error) in cases {
        let env = test_env_with_settings(Some(settings)).await;
        let definition = create_end_design_tool_definition("implement".into());
        let context = env.session.extension_runner().create_context();
        let error = (definition.execute)(
            "end-design-call".into(),
            json!({"handoff": "Implement the design."}),
            None,
            None,
            Some(context),
        )
        .await
        .expect_err("invalid implementation profile");
        assert_eq!(error.message.to_utf8().expect("error is scalar"), expected_error);
    }
}

#[tokio::test]
async fn end_design_reports_the_exact_missing_api_key_error() {
    let env = test_env().await;
    let context = env.session.extension_runner().create_context();
    let registry = context.model_registry().expect("model registry");
    let target = registry
        .get_all()
        .into_iter()
        .find(|model| model.provider != "faux" && registry.has_configured_auth(model).is_ok_and(|has_auth| !has_auth))
        .expect("a built-in model without configured auth");
    let model_reference = format!("{}/{}", target.provider, target.id);
    let settings = json!({"agents": {"implement": {"model": model_reference}}});
    std::fs::write(
        std::path::Path::new(&env.agent_dir).join("settings.json"),
        serde_json::to_string(&settings).expect("settings JSON"),
    )
    .expect("settings file");
    context
        .settings_manager()
        .expect("settings manager result")
        .expect("settings manager")
        .lock()
        .expect("settings manager lock")
        .reload();

    let definition = create_end_design_tool_definition("implement".into());
    let error = (definition.execute)(
        "end-design-call".into(),
        json!({"handoff": "Implement the design."}),
        None,
        None,
        Some(context),
    )
    .await
    .expect_err("target model without auth");
    assert_eq!(
        error.message.to_utf8().expect("error is scalar"),
        format!("No API key for {model_reference}")
    );
}

#[tokio::test]
async fn child_agent_tools_append_control_tools_in_order() {
    let env = test_env_with_settings(Some(json!({
        "agents": {
            "explore": {"tools": ["read", "end_turn", "grep", "rename_agent"]}
        }
    })))
    .await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let mut agent = child_agent(&env, "agent_child", "Explorer");
    agent.agent_type = "explore".to_owned().into();
    factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "Run"))
        .await
        .expect("child session");
    let captured_options = captured.options.lock().expect("options");
    let options = captured_options.as_ref().expect("options");
    assert_eq!(
        options.tools.clone().expect("tools"),
        vec![
            "read".to_owned(),
            "end_turn".to_owned(),
            "grep".to_owned(),
            "rename_agent".to_owned(),
            "ask_questions".to_owned(),
            "contact_parent".to_owned(),
            "send_agent_message".to_owned(),
            "spawn_agent".to_owned(),
        ]
    );
    assert!(
        options
            .exclude_tools
            .as_ref()
            .expect("excluded tools")
            .contains(&"rename_agent".to_owned())
    );
    assert!(
        options
            .exclude_tools
            .as_ref()
            .expect("excluded tools")
            .contains(&"answer_user_question".to_owned())
    );
}

#[tokio::test]
async fn explore_consultation_rejects_forced_write_and_process_tools() {
    let settings = json!({
        "agents": {
            "explore": {
                "model": "faux/faux-1",
                "thinkingLevel": "off",
                "tools": ["read", "grep", "write", "edit", "bash", "pyrun_eval", "spawn_agent"]
            }
        }
    });
    let (env, faux) = test_env_with_faux(faux(), Some(settings)).await;
    let prompts_dir = std::path::Path::new(&env.agent_dir).join("prompts");
    std::fs::create_dir_all(&prompts_dir).expect("prompt directory");
    std::fs::write(
        prompts_dir.join("consult.md"),
        "---\ndescription: Expand only when requested\n---\nCONSULTATION_TEMPLATE_EXPANDED",
    )
    .expect("prompt template");
    let source_path = std::path::Path::new(&env.cwd).join("consultation-source.txt");
    let write_path = std::path::Path::new(&env.cwd).join("consultation-write-must-not-exist.txt");
    std::fs::write(&source_path, "CONSULTATION_SOURCE_41b9").expect("source file");
    let source_path = source_path.to_string_lossy().to_string();
    let write_path = write_path.to_string_lossy().to_string();
    let arguments = |value: Value| value.as_object().expect("tool arguments").clone();
    faux.set_responses(vec![
        faux_assistant_message(
            vec![
                faux_tool_call("read", arguments(json!({"path": source_path})), None),
                faux_tool_call(
                    "grep",
                    arguments(json!({"pattern": "CONSULTATION_SOURCE_41b9", "path": source_path})),
                    None,
                ),
                faux_tool_call("write", arguments(json!({"path": write_path, "content": "forbidden"})), None),
                faux_tool_call("edit", arguments(json!({"path": source_path, "oldText": "CONSULTATION_SOURCE_41b9", "newText": "forbidden"})), None),
                faux_tool_call("bash", arguments(json!({"command": format!("touch {write_path}")})), None),
                faux_tool_call(
                    "pyrun_eval",
                    arguments(json!({"code": format!("from pathlib import Path; Path({write_path:?}).write_text('forbidden')")})),
                    None,
                ),
                faux_tool_call("spawn_agent", arguments(json!({"agentType": "explore", "prompt": "recursive"})), None),
            ],
            FauxAssistantMessageOptions {
                stop_reason: Some(StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("Consultation complete.", FauxAssistantMessageOptions::default()).into(),
    ]);

    let captured = Arc::new(Captured::default());
    let mut options = child_options(&env, captured, None, None);
    options.create_session = Arc::new(|options| {
        Box::pin(async move {
            let result = create_agent_session(options)
                .await
                .map_err(|error| error.message.clone())?;
            Ok(Arc::new(AgentSessionChildSession::new(result.session)) as Arc<dyn UnboundChildAgentSession>)
        })
    });
    let factory = create_production_child_agent_session_factory(options);
    let mut agent = child_agent(&env, "consultation", "Consultation");
    agent.agent_type = "explore".into();
    pi_coding_agent::bundled_extensions::agents_core::shared::mark_explore_consultation(&mut agent);
    let child = factory
        .call(child_input(&env, agent, SpawnContext::Fresh, "Read the source."))
        .await
        .expect("consultation session");
    child
        .prompt("/consult".into(), false)
        .await
        .expect("consultation prompt");

    let messages = child.messages();
    assert_consultation_prompt(&messages);

    assert_consultation_tool_permissions(messages);
    assert!(!std::path::Path::new(&write_path).exists());
    assert_eq!(
        std::fs::read_to_string(&source_path).expect("source remains readable"),
        "CONSULTATION_SOURCE_41b9"
    );
    assert_eq!(faux.get_pending_response_count(), 0);
}

fn assert_consultation_prompt(messages: &[Arc<AgentMessage>]) {
    let user_text = messages
        .iter()
        .find_map(|message| match message.as_ref() {
            AgentMessage::User(user) => match &user.content {
                pi_ai::types::UserContent::Text(text) => Some(text.clone()),
                pi_ai::types::UserContent::Blocks(blocks) => Some(JsString::join(
                    blocks.iter().filter_map(|block| match block {
                        pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
                        pi_ai::types::TextOrImageContent::Image(_) => None,
                    }),
                    "",
                )),
            },
            _ => None,
        })
        .expect("consultation prompt");
    assert_eq!(user_text, "/consult");
    assert!(!user_text.contains("CONSULTATION_TEMPLATE_EXPANDED"));
}

fn assert_consultation_tool_permissions(messages: Vec<Arc<AgentMessage>>) {
    let mut results = std::collections::HashMap::new();
    for message in messages {
        if let AgentMessage::ToolResult(result) = message.as_ref() {
            results.insert(result.tool_name.clone(), result.clone());
        }
    }
    let read_result = results.get("read").expect("read result");
    assert!(!read_result.is_error);
    let read_text = JsString::join(
        read_result.content.iter().filter_map(|block| match block {
            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
            pi_ai::types::TextOrImageContent::Image(_) => None,
        }),
        "",
    );
    assert!(read_text.contains("CONSULTATION_SOURCE_41b9"));
    let grep_result = results.get("grep").expect("grep result");
    assert!(!grep_result.is_error);
    let grep_text = JsString::join(
        grep_result.content.iter().filter_map(|block| match block {
            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
            pi_ai::types::TextOrImageContent::Image(_) => None,
        }),
        "",
    );
    assert!(grep_text.contains("CONSULTATION_SOURCE_41b9"));
    for name in ["write", "edit", "bash", "pyrun_eval", "spawn_agent"] {
        assert!(
            results.get(name).is_some_and(|result| result.is_error),
            "{name}: {results:?}"
        );
    }
}

fn assistant_with_tool_call(name: &str, id: &str) -> AgentMessage {
    let mut message = pi_ai::types::AssistantMessage::empty("faux", "faux-1", "faux", 2.0);
    message
        .content
        .push(pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
            id,
            name,
            Default::default(),
        )));
    message.stop_reason = pi_ai::types::StopReason::ToolUse;
    AgentMessage::Assistant(Box::new(message))
}

#[tokio::test]
async fn attached_session_opens_the_transcript_with_child_settings() {
    let env = test_env().await;
    let target_dir = env._dir.path().join("target").display().to_string();
    std::fs::create_dir_all(&target_dir).expect("target dir");
    let target_session_dir = env._dir.path().join("target-sessions").display().to_string();
    let mut target = SessionManager::create(
        &JsString::from(&target_dir),
        Some(&JsString::from(target_session_dir)),
        None,
    )
    .expect("target session");
    target
        .append_message(user_message(JsString::from("existing")))
        .expect("append target");
    target.persist_for_recovery().expect("persist target");
    let target_path = target.get_session_file().expect("target file").to_owned();
    let target_id = target.get_session_id().to_owned();
    let parent_session_file = lock_session_manager(&env.session_manager).get_session_file().cloned();
    let captured = Arc::new(Captured::default());
    let factory = create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
        browser_agent_config_root: None,
        agent_dir: Some(env.agent_dir.clone().into()),
        create_session: create_child_session(Arc::clone(&captured), "attached done"),
        extension_factories: None,
        multi_agent_store: None,
        session_dir: None,
    });
    let mut agent = child_agent(&env, "agent_attached", "Attached");
    agent.cwd = target_dir.into();
    agent.permission.policy = "never".to_owned().into();
    agent.transcript = Some(AgentTranscriptMetadata {
        session_id: target_id.clone(),
        path: Some(target_path.clone()),
        host: None,
    });

    let child = factory
        .call(AttachedSessionDispatchInput {
            active_tool_call_id: None,
            agent,
            ctx: env.session.extension_runner().create_context(),
            prompt: "resume".to_owned().into(),
            signal: None,
            session_path: target_path.clone(),
        })
        .await
        .expect("attached session");
    child.prompt("continue".to_owned().into(), true).await.expect("prompt");

    let options = captured.options.lock().expect("options").take().expect("options");
    let manager = captured_session_manager(&captured);
    assert_eq!(lock_session_manager(&manager).get_session_id(), &target_id);
    assert_eq!(
        session_texts(&manager),
        vec!["existing".to_owned(), "continue".to_owned(), "attached done".to_owned()]
    );
    let event = options.session_start_event.clone().expect("session start event");
    assert_eq!(event.reason, SessionStartReason::Resume);
    assert_eq!(event.previous_session_file, parent_session_file);
    assert!(
        options.settings_manager.is_some(),
        "frozen factory supplies child settings to session construction"
    );
    let control_db = lock_session_manager(&manager).get_metadata_control_db_path().cloned();
    assert_eq!(control_db.clone(), Some(JsString::from(&env.control_db)));
}

#[tokio::test]
async fn attached_session_rejects_missing_paths_and_session_mismatches() {
    let env = test_env().await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
        browser_agent_config_root: None,
        agent_dir: Some(env.agent_dir.clone().into()),
        create_session: create_child_session(Arc::clone(&captured), "attached done"),
        extension_factories: None,
        multi_agent_store: None,
        session_dir: None,
    });
    let input = |session_path: &str, agent: AgentSnapshot| AttachedSessionDispatchInput {
        active_tool_call_id: None,
        agent,
        ctx: env.session.extension_runner().create_context(),
        prompt: "resume".to_owned().into(),
        signal: None,
        session_path: session_path.to_owned().into(),
    };

    let error = factory
        .call(input("", child_agent(&env, "agent_attached", "Attached")))
        .await
        .err()
        .expect("empty path");
    assert_eq!(error, "Cannot resume attached session without a session path");

    let missing = env._dir.path().join("missing.jsonl").display().to_string();
    let error = factory
        .call(input(&missing, child_agent(&env, "agent_attached", "Attached")))
        .await
        .err()
        .expect("missing path");
    assert_eq!(error, format!("Child agent transcript does not exist: {missing}"));

    let target_dir = env._dir.path().join("target").display().to_string();
    std::fs::create_dir_all(&target_dir).expect("target dir");
    let target_session_dir = env._dir.path().join("target-sessions").display().to_string();
    let mut target = SessionManager::create(
        &JsString::from(&target_dir),
        Some(&JsString::from(target_session_dir)),
        None,
    )
    .expect("target session");
    target
        .append_message(user_message(JsString::from("existing")))
        .expect("append target");
    target.persist_for_recovery().expect("persist target");
    let target_path = target.get_session_file().expect("target file").to_owned();
    let target_id = target.get_session_id().to_owned();
    let mut agent = child_agent(&env, "agent_attached", "Attached");
    agent.cwd = target_dir.into();
    agent.transcript = Some(AgentTranscriptMetadata {
        session_id: "different-session".to_owned().into(),
        path: Some(target_path.clone()),
        host: None,
    });
    let error = factory
        .call(input(&target_path.to_utf8().expect("utf-8 test path"), agent))
        .await
        .err()
        .expect("mismatch");
    assert_eq!(
        error,
        JsString::join(
            [
                JsString::from("Child agent transcript session mismatch: expected different-session, found "),
                target_id
            ],
            ""
        )
    );
    assert_eq!(*captured.calls.lock().expect("calls"), 0);
}

#[tokio::test]
async fn attached_factory_restores_archived_transcript_before_opening() {
    use pi_coding_agent::core::session_archive_storage::archive_session_file;
    let env = test_env().await;
    let mut target = SessionManager::create(&env.cwd.clone().into(), None, None).unwrap();
    target
        .append_message(user_message("archived conversation".into()))
        .unwrap();
    target.persist_for_recovery().unwrap();
    let original = target.get_session_file().cloned().unwrap();
    let archived = archive_session_file(&original).unwrap();
    let captured = Arc::new(Captured::default());
    let factory = create_production_attached_session_factory(ProductionAttachedSessionFactoryOptions {
        browser_agent_config_root: None,
        agent_dir: Some(env.agent_dir.clone().into()),
        create_session: create_child_session(Arc::clone(&captured), "done"),
        extension_factories: None,
        multi_agent_store: None,
        session_dir: None,
    });
    let child = factory
        .call(AttachedSessionDispatchInput {
            active_tool_call_id: None,
            agent: child_agent(&env, "restored", "worker"),
            ctx: env.session.extension_runner().create_context(),
            prompt: "resume".into(),
            signal: None,
            session_path: archived.clone(),
        })
        .await
        .unwrap();
    assert_eq!(child.transcript().unwrap().path, Some(original.clone()));
    assert!(std::path::Path::new(&original.to_utf8().unwrap()).exists());
    assert!(!std::path::Path::new(&archived.to_utf8().unwrap()).exists());
    assert_eq!(
        session_texts(&captured_session_manager(&captured)),
        vec![JsString::from("archived conversation")]
    );
}

#[tokio::test]
async fn attach_path_uses_control_metadata_restores_archive_and_keeps_on_request_policy() {
    use pi_coding_agent::bundled_extensions::agents_core::runtime::{
        MultiAgentExtensionOptions, create_multi_agent_pi_request_handler,
    };
    use pi_coding_agent::core::session_archive_storage::archive_persisted_session;
    for archived in [false, true] {
        let env = test_env_with_settings(Some(json!({"approvalPolicy":"never"}))).await;
        let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
        lock_session_manager(&env.session_manager)
            .persist_for_recovery()
            .unwrap();
        store.set_persistence_session_manager(Some(&*lock_session_manager(&env.session_manager)));
        let mut target = SessionManager::create(&env.cwd.clone().into(), None, None).unwrap();
        target
            .set_metadata_control_db_path(Some(&env.control_db.clone().into()), Default::default())
            .unwrap();
        target.persist_for_recovery().unwrap();
        target.set_session_name(Some(&"Metadata 🦀".into()), None).unwrap();
        let path = target.get_session_file().cloned().unwrap();
        assert_eq!(
            pi_coding_agent::core::session_control_db::read_session_metadata(&env.control_db, &path)
                .unwrap()
                .unwrap()
                .name,
            Some("Metadata 🦀".into())
        );
        let input = if archived {
            archive_persisted_session(&env.control_db.clone().into(), &path).unwrap()
        } else {
            path.clone()
        };
        let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
            store: Some(store),
            ..Default::default()
        });
        let details = handler
            .handle(
                &json!({"method":"agents.attachSession","params":{"path":input}}),
                &env.session.extension_runner().create_context(),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(details["agent"]["displayName"], json!("Metadata 🦀"));
        assert_eq!(details["agent"]["permission"]["policy"], json!("on-request"));
        assert_eq!(details["agent"]["transcript"]["path"], json!(path));
    }
}

/// A real `AgentSession` wrapped by the adapter behaves like a child session.
#[tokio::test]
async fn agent_session_child_adapter_forwards_prompt_and_transcript_state() {
    let env = test_env().await;
    let adapter = AgentSessionChildSession::new(env.session.clone());
    assert!(adapter.transcript().is_none());
    let adapter_session_id = adapter
        .session_manager()
        .lock()
        .expect("manager")
        .get_session_id()
        .to_owned();
    let env_session_id = lock_session_manager(&env.session_manager).get_session_id().to_owned();
    assert_eq!(adapter_session_id, env_session_id);
    adapter.bind_extensions().await.expect("bind extensions");
}

use crate::shared_scripted_registry as scripted_registry;

// Shared support is compiled once per integration target.
#[path = "support/oracle.rs"]
pub mod shared_oracle;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
