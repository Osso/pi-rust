//! Behavioral tests for `extensions/agents-core/src/session-factories.ts`
//! production child and attached session factories.

#[cfg(target_os = "linux")]
#[path = "support/peak_memory.rs"]
mod peak_memory;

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
                blocks.iter().filter_map(|block| match block {
                    pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
                    pi_ai::types::TextOrImageContent::Image(_) => None,
                }),
                "\n",
            ),
        },
        AgentMessage::Assistant(assistant) => JsString::join(
            assistant.content.iter().filter_map(|part| match part {
                pi_ai::types::AssistantContent::Text(text) => Some(text.text.clone()),
                _ => None,
            }),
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
        network_access: None,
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
    fn bind_extensions(
        &self,
        _: Option<pi_coding_agent::core::extensions::types::WorkerRpc>,
    ) -> BoxFuture<'static, Result<(), JsString>> {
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
async fn child_factories_copy_held_grants_before_creating_sessions() {
    use pi_coding_agent::cli::server_remote_grants::RemoteGrantStore;
    const MARKER: &str = "PI_TEST_DESCENDANT_GRANTS_CHILD";
    if std::env::var_os(MARKER).is_none() {
        let isolation = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child_factories_copy_held_grants_before_creating_sessions"])
            .env(MARKER, "1")
            .env("PI_CODING_AGENT_DIR", isolation.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success(),
            "{stdout} {}",
            String::from_utf8_lossy(&child.stderr)
        );
        assert!(stdout.contains("1 passed"), "{stdout}");
        return;
    }
    let grant_dir = std::env::var_os("PI_CODING_AGENT_DIR").unwrap();
    let grant_store = Arc::new(RemoteGrantStore::new(std::path::PathBuf::from(grant_dir)));
    let env = test_env().await;
    append_user(&env.session_manager, "Original context");
    let parent_id = lock_session_manager(&env.session_manager)
        .get_session_id()
        .to_utf8()
        .unwrap();
    for (host, token) in [("peer-a", "fixture-token-a"), ("peer-b", "fixture-token-b")] {
        grant_store
            .store_held_remote_grant(&parent_id, &host.into(), &token.into())
            .unwrap();
    }
    grant_store
        .store_held_remote_grant("unrelated-session", &"peer-c".into(), &"unrelated-token".into())
        .unwrap();
    for context in [SpawnContext::Fresh, SpawnContext::Inherit] {
        let captured = Arc::new(Captured::default());
        let mut options = child_options(&env, Arc::clone(&captured), None, None);
        let create_session = options.create_session.clone();
        let grant_store = Arc::clone(&grant_store);
        options.create_session = Arc::new(move |options| {
            let session_id = options
                .session_manager
                .as_ref()
                .unwrap()
                .get_session_id()
                .to_utf8()
                .unwrap();
            assert_eq!(
                grant_store
                    .read_held_remote_grant(&session_id, &"peer-a".into())
                    .unwrap(),
                Some("fixture-token-a".into())
            );
            assert_eq!(
                grant_store
                    .read_held_remote_grant(&session_id, &"peer-b".into())
                    .unwrap(),
                Some("fixture-token-b".into())
            );
            assert_eq!(
                grant_store
                    .read_held_remote_grant(&session_id, &"peer-c".into())
                    .unwrap(),
                None
            );
            create_session(options)
        });
        let factory = create_production_child_agent_session_factory(options);
        let agent = child_agent(&env, "child_grants", "Grant fixture");
        factory
            .call(child_input(&env, agent, context, "Inspect fixture"))
            .await
            .unwrap();
        assert_eq!(*captured.calls.lock().unwrap(), 1);
    }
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

use crate::shared_scripted_registry as scripted_registry;

#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

#[path = "agents_core_session_factories/acp.rs"]
mod acp;
#[path = "agents_core_session_factories/assignment.rs"]
mod assignment;

#[path = "agents_core_session_factories/part_1.rs"]
mod part_1;

#[path = "agents_core_session_factories/part_2.rs"]
mod part_2;

#[path = "agents_core_session_factories/part_3.rs"]
mod part_3;

#[path = "agents_core_session_factories/network_access.rs"]
mod network_access;

#[path = "agents_core_session_factories/computer_use.rs"]
mod computer_use;
