use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxProviderHandle, FauxResponseStep,
    RegisterFauxProviderOptions, faux_assistant_message, faux_provider, faux_tool_call,
};
use pi_coding_agent::core::agent_session::{AgentSession, AgentSessionEvent, PromptOptions};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use serde_json::json;
use tokio::sync::Notify;

#[path = "support/scripted_registry.rs"]
mod scripted_registry;

const CODEX_IDLE_DUE_MS: u64 = 38_880_000;
const IDLE_COMPACTION_TIMEOUT: Duration = Duration::from_secs(30);
const LARGE_PROMPT_CHARACTERS: usize = 410_000;
const BEFORE_DEADLINE_MARGIN: Duration = Duration::from_secs(1);
const AFTER_DEADLINE_ADVANCE: Duration = Duration::from_secs(2);

struct Fixture {
    session: AgentSession,
    faux: FauxProviderHandle,
    _temp_dir: tempfile::TempDir,
}

fn create_codex_faux_provider() -> FauxProviderHandle {
    let model = FauxModelDefinition {
        id: "cache-writer".to_owned(),
        context_window: Some(2_000_000.0),
        ..Default::default()
    };
    faux_provider(RegisterFauxProviderOptions {
        provider: Some("openai-codex".to_owned()),
        api: Some("openai-codex-responses".to_owned()),
        models: Some(vec![model]),
        ..Default::default()
    })
}

fn write_codex_pool_config(temp_dir: &tempfile::TempDir) -> JsString {
    let models_path = temp_dir.path().join("models.json");
    let config = json!({"providers": {}, "pools": {"codex-pool": ["openai-codex/cache-writer"]}});
    std::fs::write(&models_path, serde_json::to_vec(&config).unwrap()).expect("write pool config");
    JsString::from(models_path.to_string_lossy().as_ref())
}

fn register_codex_pool_provider(temp_dir: &tempfile::TempDir, faux: &FauxProviderHandle) -> ModelRegistry {
    let models_path = write_codex_pool_config(temp_dir);
    let registry = ModelRegistry::create(AuthStorage::in_memory(serde_json::Map::new()), Some(models_path))
        .expect("model registry");
    scripted_registry::register_scripted_provider(&registry, Arc::clone(&faux.provider));
    registry
}

async fn create_idle_pool_session(
    temp_dir: &tempfile::TempDir,
    registry: ModelRegistry,
    model: pi_ai::types::Model,
) -> AgentSession {
    let cwd = JsString::from(temp_dir.path().display().to_string());
    let control_db_path = JsString::from(temp_dir.path().join("control.db").display().to_string());
    let session_manager = SessionManager::in_memory(Some(&cwd), None).expect("in-memory session");
    let settings: pi_coding_agent::core::settings_manager::Settings = serde_json::from_value(json!({
        "compaction": {"keepRecentMessages": 3}
    }))
    .expect("idle compaction settings");
    let settings_manager = Arc::new(Mutex::new(SettingsManager::in_memory(
        settings,
        SettingsManagerCreateOptions::default(),
    )));
    let options = pi_coding_agent::core::sdk::CreateAgentSessionOptions {
        no_supervisor: Some(true),
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd),
        model_registry: Some(registry),
        model: Some(model),
        thinking_level: Some(pi_agent_core::harness::types::ThinkingLevel::Off),
        resource_loader: Some(pi_coding_agent::core::resource_loader::StaticResourceLoader::new()),
        session_manager: Some(session_manager),
        settings_manager: Some(settings_manager),
        control_db_path: Some(control_db_path),
        ..Default::default()
    };
    pi_coding_agent::core::sdk::create_agent_session(options)
        .await
        .expect("SDK idle pool session")
        .session
}

async fn fixture() -> Fixture {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let faux = create_codex_faux_provider();
    let registry = register_codex_pool_provider(&temp_dir, &faux);
    let model = faux.get_model(None).expect("configured member model");
    let session = create_idle_pool_session(&temp_dir, registry, model).await;
    Fixture {
        session,
        faux,
        _temp_dir: temp_dir,
    }
}

fn completed_timeout_response(text: &str) -> FauxResponseStep {
    // e731 end_turn rejects a main turn without visible assistant text.
    faux_assistant_message(
        vec![
            pi_ai::providers::faux::faux_text(text),
            faux_tool_call(
                "end_turn",
                JsObject::from_iter([("reason".into(), JsValue::String(text.into()))]),
                Some(format!("end-{text}")),
            ),
        ],
        FauxAssistantMessageOptions::default(),
    )
    .into()
}

fn idle_compaction_count(fixture: &Fixture) -> usize {
    fixture
        .session
        .session_manager()
        .get_entries()
        .iter()
        .filter(|entry| entry.entry_type() == "compaction")
        .count()
}

async fn idle_conversation(fixture: &Fixture) {
    fixture.faux.set_responses(vec![
        completed_timeout_response("first"),
        completed_timeout_response("second"),
        faux_assistant_message("idle summary", Default::default()).into(),
    ]);
    fixture
        .session
        .prompt("x".repeat(LARGE_PROMPT_CHARACTERS), PromptOptions::default())
        .await
        .expect("large prompt");
    fixture
        .session
        .prompt("follow-up", PromptOptions::default())
        .await
        .expect("follow-up prompt");
}

async fn wait_for_idle_compaction(fixture: &Fixture, completed: &Notify) {
    if idle_compaction_count(fixture) > 0 {
        return;
    }
    tokio::time::timeout(IDLE_COMPACTION_TIMEOUT, completed.notified())
        .await
        .expect("idle compaction settles");
}

#[tokio::test(start_paused = true)]
async fn idle_compaction_uses_a_codex_pool_members_cache_deadline() {
    let fixture = fixture().await;
    let pool_model = fixture
        .session
        .model_registry()
        .find("pool", "codex-pool")
        .expect("configured pool model");
    fixture.session.set_model(pool_model).await.expect("set pool model");

    let reasons = Arc::new(Mutex::new(Vec::new()));
    let reasons_sink = Arc::clone(&reasons);
    let completed = Arc::new(Notify::new());
    let completed_signal = Arc::clone(&completed);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(event) = event {
            reasons_sink.lock().unwrap().push((event.reason.clone(), event.aborted));
            completed_signal.notify_one();
        }
    }));
    idle_conversation(&fixture).await;

    let response = fixture
        .session
        .messages()
        .into_iter()
        .rev()
        .find_map(|message| match message {
            pi_agent_core::agent::types::AgentMessage::Assistant(message) => Some(message),
            _ => None,
        })
        .expect("pool member response");
    assert_eq!(response.provider, "openai-codex");
    assert_eq!(response.model, "cache-writer");
    let due_at = pi_coding_agent::core::idle_compaction::compute_idle_compaction_due_at(
        &response,
        pi_coding_agent::core::idle_compaction::cache_lifetime_ms(&response),
    )
    .expect("member response must have enough context for an idle deadline");
    assert_eq!(due_at, response.timestamp + CODEX_IDLE_DUE_MS as f64);

    tokio::time::advance(Duration::from_millis(CODEX_IDLE_DUE_MS) - BEFORE_DEADLINE_MARGIN).await;
    tokio::task::yield_now().await;
    assert_eq!(idle_compaction_count(&fixture), 0);
    tokio::time::advance(AFTER_DEADLINE_ADVANCE).await;
    wait_for_idle_compaction(&fixture, &completed).await;
    assert_eq!(idle_compaction_count(&fixture), 1);
    assert_eq!(*reasons.lock().unwrap(), vec![("idle".to_owned(), false)]);
    fixture.session.dispose();
}
