//! Behavioral tests for the `main.ts` startup helpers.

#[path = "support/env_probe.rs"]
mod env_probe;

use pi_js_compat::js_json::JsString;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::AgentMessage;
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::providers::faux::{FauxTokenSize, RegisterFauxProviderOptions, faux_provider};
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantRole, StopReason, TextContent, Usage, UserContent, UserMessage,
    UserRole,
};
use pi_coding_agent::cli::args::{ListModels, Mode, parse_args};
use pi_coding_agent::core::ResourceLoader;
use pi_coding_agent::core::agent_session_runtime::CreateAgentSessionRuntimeOptions;
use pi_coding_agent::core::agent_session_services::AgentSessionRuntimeDiagnostic;
use pi_coding_agent::core::auth_guidance::format_no_models_available_message;
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::model_resolver::ScopedModel;
use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, MultiAgentStoreOptions};
use pi_coding_agent::core::project_trust::AppMode;
use pi_coding_agent::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions, InlineExtension};
use pi_coding_agent::core::sdk::NoTools;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::{DefaultProjectTrust, SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::core::trust_manager::ProjectTrustStore;
use pi_coding_agent::main_runner::{
    DEBUG_REPL_GAP, FIRST_PARTY_EXTENSION_NAMES, FirstPartyOrchestration, MainExit, ResolvedSession,
    RuntimeFactoryOptions, build_session_options, collect_settings_diagnostics, create_first_party_extension_factories,
    create_first_party_multi_agent_store, create_runtime_factory, create_session_manager, debug_repl_gap_provider,
    fork_flag_conflict, is_plain_runtime_metadata_command, is_truthy_env_flag, prepare_initial_message,
    resolve_app_mode, resolve_cli_paths, resolve_session_path, run_cli_action_or_report_error,
    run_interactive_action_or_report_terminal_error, session_belongs_to_project, session_id_flag_conflict,
    to_print_output_mode, validate_fork_flags, validate_session_id_flags,
};

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn user_message(text: &str, timestamp: i64) -> AgentMessage {
    AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text(JsString::from(text.to_owned())),
        input_source: None,
        provider_native: None,
        timestamp: timestamp as f64,
    })
}

fn create_session(cwd: &str, session_dir: &str, text: &str) -> SessionManager {
    let mut session =
        SessionManager::create(&JsString::from(cwd), Some(&JsString::from(session_dir)), None).expect("session");
    session.append_message(user_message(text, 1)).expect("append message");
    session
        .append_message(AgentMessage::Assistant(Box::new(AssistantMessage {
            role: AssistantRole::Tag,
            content: vec![AssistantContent::Text(TextContent::new("ok"))],
            api: "anthropic-messages".to_owned(),
            provider: "anthropic".to_owned(),
            model: "claude-test".to_owned(),
            response_model: None,
            response_id: None,
            upstream_provider: None,
            request_prefix_hash: None,
            request_hashes: None,
            image_generation_result: None,
            diagnostics: None,
            usage: Usage::default(),
            stop_reason: StopReason::Stop,
            error_message: None,
            retry_after_ms: None,
            timestamp: 2.0,
        })))
        .expect("append assistant message");
    session
}

fn settings_manager(cwd: &str, agent_dir: &Path) -> SettingsManager {
    SettingsManager::create(
        &JsString::from(cwd),
        Some(&JsString::from(agent_dir.to_str().expect("UTF-8 temp path"))),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )
    .expect("settings manager")
}

async fn model_registry() -> (ModelRegistry, pi_ai::types::Model) {
    let handle = faux_provider(RegisterFauxProviderOptions {
        api: Some("faux".to_owned()),
        token_size: Some(FauxTokenSize {
            min: Some(1.0),
            max: Some(1.0),
        }),
        ..Default::default()
    });
    let runtime = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::from_iter([(
        "faux".to_owned(),
        serde_json::json!({"type":"api_key","key":"faux-key"}),
    )])))
    .unwrap();
    scripted_registry::register_scripted_provider(&runtime, handle.provider.clone());
    let model = handle.get_model(None).expect("faux model");
    (runtime, model)
}

fn expected_first_party_extension_names() -> Vec<JsString> {
    use pi_coding_agent::bundled_extensions::pyrun;
    use pi_coding_agent::utils::executable::is_executable_available;

    let has_executable = |command: JsString| is_executable_available(&command, &Default::default()).unwrap();
    let browser_cli = has_executable("browser-cli".into());
    let pyrun = has_executable(pyrun::runner::resolve_pyrun_runner_command(None));
    let available = FIRST_PARTY_EXTENSION_NAMES.iter().copied().filter(|&name| match name {
        "browser-cli" => browser_cli,
        "pyrun" => pyrun,
        _ => true,
    });
    available.map(JsString::from).collect()
}

#[tokio::test]
#[ignore = "child process probe"]
async fn runtime_factory_api_key_scope_child() {
    if !env_probe::in_probe() {
        return;
    }
    let agent_dir = std::path::PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").expect("agent directory"));
    std::fs::create_dir_all(&agent_dir).expect("agent directory");
    std::fs::write(agent_dir.join("auth.json"), "{}").expect("empty auth storage");
    let models = serde_json::json!({"providers":{
        "hunt": {
            "api":"openai-completions",
            "baseUrl":"https://hunt.invalid/v1",
            "models":[{"id":"hunt-base"}]
        },
        "gateway": {
            "api":"openai-completions",
            "baseUrl":"https://gateway.invalid/v1",
            "apiKey":"stored-gateway-key",
            "models":[{"id":"hunt/hunt-base"}]
        }
    }});
    std::fs::write(agent_dir.join("models.json"), models.to_string()).expect("models.json");

    let root = tempfile::tempdir().expect("temporary project root");
    let cwd = root.path().join("project");
    std::fs::create_dir_all(cwd.join(".pi")).expect("project settings directory");
    std::fs::write(cwd.join(".pi/settings.json"), "{}").expect("project settings");
    let cwd_string = cwd.display().to_string();
    let agent_dir_string = agent_dir.display().to_string();
    let parsed = parse_args(&args(&[
        "--no-session",
        "--no-supervisor",
        "--models",
        "anthropic/claude-opus-4-8",
        "--api-key",
        "fixture-key",
    ]));
    let session_manager = SessionManager::in_memory(Some(&JsString::from(&cwd_string)), None).expect("session manager");
    let factory = key_scope_runtime_factory(parsed, &agent_dir_string);
    let result = factory(CreateAgentSessionRuntimeOptions {
        project_trust_context: None,
        no_supervisor: Some(true),
        cwd: JsString::from(cwd_string.clone()),
        agent_dir: JsString::from(agent_dir_string.clone()),
        session_manager,
        session_start_event: None,
    })
    .await
    .expect("runtime");

    let model = result.session.model();
    assert_eq!(model.provider, "anthropic");
    assert_eq!(model.id, "claude-opus-4-8");
    assert!(result.model_fallback_message.is_none());
    let auth = result
        .session
        .model_registry()
        .get_api_key_and_headers(&model)
        .await
        .expect("runtime API key");
    assert!(matches!(
        auth,
        pi_coding_agent::core::model_registry::ResolvedRequestAuth::Ok { api_key: Some(key), .. }
            if key == "fixture-key"
    ));
    result.session.dispose();
    drop(result);

    let parsed = parse_args(&args(&[
        "--no-session",
        "--no-supervisor",
        "--model",
        "hunt/hunt-base",
        "--api-key",
        "fixture-key",
    ]));
    let session_manager = SessionManager::in_memory(Some(&JsString::from(&cwd_string)), None).expect("session manager");
    let factory = key_scope_runtime_factory(parsed, &agent_dir_string);
    let result = factory(CreateAgentSessionRuntimeOptions {
        project_trust_context: None,
        no_supervisor: Some(true),
        cwd: JsString::from(cwd_string),
        agent_dir: JsString::from(agent_dir_string),
        session_manager,
        session_start_event: None,
    })
    .await
    .expect("inline-key runtime");

    let model = result.session.model();
    assert_eq!(model.provider, "hunt");
    assert_eq!(model.id, "hunt-base");
    assert!(result.model_fallback_message.is_none());
    let auth = result
        .session
        .model_registry()
        .get_api_key_and_headers(&model)
        .await
        .expect("inline runtime API key");
    assert!(matches!(
        auth,
        pi_coding_agent::core::model_registry::ResolvedRequestAuth::Ok { api_key: Some(key), .. }
            if key == "fixture-key"
    ));
    result.session.dispose();
}

fn key_scope_runtime_factory(
    parsed: pi_coding_agent::cli::args::Args,
    agent_dir_string: &str,
) -> pi_coding_agent::core::agent_session_runtime::CreateAgentSessionRuntimeFactory {
    let trust_store = Arc::new(ProjectTrustStore::new(&JsString::from(agent_dir_string)).expect("trust store"));
    create_runtime_factory(RuntimeFactoryOptions {
        parsed,
        agent_dir: JsString::from(agent_dir_string),
        startup_default_project_trust: DefaultProjectTrust::Never,
        startup_ui: None,
        trust_store,
        trust_prompt_mode: AppMode::Print,
        app_mode: AppMode::Print,
        project_trust_by_cwd: Arc::new(Mutex::new(HashMap::new())),
        additional_extension_paths: Vec::new(),
        additional_skill_paths: Vec::new(),
        additional_prompt_template_paths: Vec::new(),
        additional_theme_paths: Vec::new(),
        extension_factories: Vec::new(),
        orchestration: None,
    })
}

#[test]
fn startup_proxy_child() {
    if std::env::var("PI_MAIN_PROXY_CHILD").as_deref() != Ok("1") {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let code = runtime
        .block_on(pi_coding_agent::main_runner::main(
            &args(&["--version"]),
            Default::default(),
        ))
        .unwrap();
    assert_eq!(code, 0);
    assert_eq!(
        pi_js_compat::process_env::get("HTTP_PROXY").as_deref(),
        Some("http://127.0.0.1:12345")
    );
    assert_eq!(pi_js_compat::process_env::get("HTTPS_PROXY").as_deref(), Some(""));
}

use crate::shared_scripted_registry as scripted_registry;

// Shared support is compiled once per integration target.
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

#[path = "main/part_1.rs"]
mod part_1;

#[path = "main/part_2.rs"]
mod part_2;
