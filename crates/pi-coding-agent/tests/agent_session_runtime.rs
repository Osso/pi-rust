//! Behavioral tests for `core/agent-session-runtime.ts`.

use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::js_json::encode_node_utf8;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::types::{AgentMessage, AgentTool};
use pi_agent_core::agent::{Agent, AgentInitialState, AgentOptions};
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxResponseStep, RegisterFauxProviderOptions,
    faux_assistant_message, faux_provider, faux_text, faux_tool_call,
};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{Context, Message, Model, StopReason, TextOrImageContent, UserContent};
use pi_coding_agent::core::agent_session::{
    AgentSession, AgentSessionConfig, PromptOptions, ToolDefinition, WorkingDirectoryRecoveryHandlers,
};
use pi_coding_agent::core::agent_session_runtime::{
    AgentSessionRuntime, AgentSessionRuntimeDiagnostic, AgentSessionServices, CreateAgentSessionRuntimeFactory,
    CreateAgentSessionRuntimeOptions, CreateAgentSessionRuntimeResult, ForkPosition, NewSessionOptions,
    create_agent_session_runtime,
};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::types::{
    ExtensionEvent, LoadExtensionsResult, SessionBeforeForkResult, SessionBeforeSwitchResult, SessionShutdownEvent,
    SessionShutdownReason,
};
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::resource_loader::StaticResourceLoader;
use pi_coding_agent::core::session_control_db::{
    WritableSessionMetadata, read_session_metadata, read_session_name_state, write_session_metadata,
};
use pi_coding_agent::core::session_manager::{SessionManager, SetMetadataControlDbPathOptions, lock_session_manager};
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use serde_json::json;

const RELOAD_OPERATION_START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const RELOAD_GUARD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

macro_rules! handler {
    ($ty:ty, [$($cap:ident),+], |$event:ident, $ctx:ident| $body:expr) => {{
        $(let $cap = Arc::clone(&$cap);)+
        move |$event: $ty, $ctx: pi_coding_agent::core::extensions::ExtensionContext| {
            $(let $cap = Arc::clone(&$cap);)+
            Box::pin(async move { $body })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<_>, pi_coding_agent::core::extensions::HandlerError>,
                >
        }
    }};
}

fn create_extension_runtime() -> pi_coding_agent::core::extensions::ExtensionRuntime {
    pi_coding_agent::core::extensions::create_extension_runtime()
}

async fn load_extension(
    runtime: &pi_coding_agent::core::extensions::ExtensionRuntime,
    cwd: &str,
    path: &str,
    setup: impl FnOnce(&pi_coding_agent::core::extensions::ExtensionApi) + Send + 'static,
) -> pi_coding_agent::core::extensions::Extension {
    use pi_coding_agent::core::event_bus::{EventBus, EventBusController};
    let setup = Mutex::new(Some(setup));
    let factory: pi_coding_agent::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let setup = setup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .expect("extension setup runs once");
        setup(api);
        Box::pin(async { Ok(()) })
    });
    let event_bus: Arc<dyn EventBus> = Arc::new(EventBusController::new());
    pi_coding_agent::core::extensions::load_extension_from_factory(
        factory,
        &JsString::from(cwd),
        event_bus,
        runtime.clone(),
        &JsString::from(path),
    )
    .await
    .expect("extension factory succeeds")
}

#[path = "../examples/extensions/dynamic_tools.rs"]
mod dynamic_tools_example;
#[path = "../examples/extensions/hello.rs"]
mod hello_example;

#[path = "support/env_probe.rs"]
mod env_probe;
use crate::shared_executable_script as executable_script;
#[path = "support/runtime_callback_failures.rs"]
mod runtime_callback_failures;
#[path = "support/runtime_initial_event.rs"]
mod runtime_initial_event;
#[path = "support/runtime_restart.rs"]
mod runtime_restart;

struct Harness {
    runtime: AgentSessionRuntime,
    logs: Arc<Mutex<Vec<String>>>,
    extension_context: Arc<Mutex<Option<pi_coding_agent::core::extensions::ExtensionContext>>>,
    shutdown_close_transcript_received: Arc<AtomicBool>,
    faux: Arc<pi_ai::providers::faux::FauxProviderHandle>,
    _temp: tempfile::TempDir,
}

async fn build_harness(cancel_switch: bool, cancel_fork: bool) -> Harness {
    build_harness_with_dynamic_tools(cancel_switch, cancel_fork, false).await
}

async fn build_harness_with_dynamic_tools(cancel_switch: bool, cancel_fork: bool, dynamic_tools: bool) -> Harness {
    build_harness_with_runtime_observer(cancel_switch, cancel_fork, dynamic_tools, None, false, Vec::new()).await
}

async fn build_in_memory_harness() -> Harness {
    build_harness_with_runtime_observer(false, false, false, None, true, Vec::new()).await
}

type RuntimeFactoryObserver = Arc<dyn Fn(&CreateAgentSessionRuntimeOptions) + Send + Sync>;

async fn build_harness_with_runtime_observer(
    cancel_switch: bool,
    cancel_fork: bool,
    dynamic_tools: bool,
    observer: Option<RuntimeFactoryObserver>,
    in_memory_session: bool,
    initial_active_tool_names: Vec<String>,
) -> Harness {
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = temp.path().display().to_string();
    let (faux, model_registry) = create_runtime_harness_provider();

    let extension_runtime = create_extension_runtime();
    let logs = Arc::new(Mutex::new(Vec::new()));
    let command_logs = Arc::clone(&logs);
    let switch_logs = Arc::clone(&logs);
    let fork_logs = Arc::clone(&logs);
    let shutdown_logs = Arc::clone(&logs);
    let shutdown_close_transcript_received = Arc::new(AtomicBool::new(false));
    let shutdown_close_transcript_observer = Arc::clone(&shutdown_close_transcript_received);
    let extension_context: Arc<Mutex<Option<pi_coding_agent::core::extensions::ExtensionContext>>> =
        Arc::new(Mutex::new(None));
    let switch_context = Arc::clone(&extension_context);
    let extension = load_extension(
        &extension_runtime,
        &cwd,
        &temp.path().join("runtime-extension.ts").display().to_string(),
        move |api| {
            register_runtime_commands(api, command_logs, dynamic_tools);
            register_runtime_switch_and_fork_traces(
                api,
                switch_logs,
                switch_context,
                fork_logs,
                cancel_switch,
                cancel_fork,
            );
            register_runtime_shutdown_trace(api, shutdown_logs, shutdown_close_transcript_observer);
        },
    )
    .await;
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime: extension_runtime,
        }),
        ..StaticResourceLoader::default()
    });

    let session_dir = temp.path().join("sessions").display().to_string();
    let session_manager = if in_memory_session {
        SessionManager::in_memory(Some(&JsString::from(&cwd)), None).expect("in-memory session manager")
    } else {
        SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&session_dir)), None)
            .expect("session manager")
    };
    let control_db = Arc::new(temp.path().join("control.db").display().to_string());

    let factory = create_runtime_harness_factory(
        &loader,
        &faux,
        &model_registry,
        &control_db,
        observer,
        &initial_active_tool_names,
    );

    let runtime = create_agent_session_runtime(
        factory,
        &JsString::from(&cwd),
        &JsString::from(&cwd),
        session_manager,
        None,
        None,
    )
    .await
    .expect("runtime");
    Harness {
        runtime,
        logs,
        extension_context,
        shutdown_close_transcript_received,
        faux,
        _temp: temp,
    }
}

fn create_runtime_harness_provider() -> (Arc<pi_ai::providers::faux::FauxProviderHandle>, ModelRegistry) {
    let faux = Arc::new(faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        api: Some("faux".to_owned()),
        models: Some(vec![FauxModelDefinition {
            id: "faux-1".to_owned(),
            name: Some("Faux Model".into()),
            reasoning: Some(true),
            input: None,
            cost: None,
            context_window: Some(100_000.0),
            max_tokens: Some(4096.0),
        }]),
        ..Default::default()
    }));
    let mut credentials = serde_json::Map::new();
    credentials.insert("faux".to_owned(), json!({"type": "api_key", "key": "faux-key"}));
    let model_registry = ModelRegistry::in_memory(AuthStorage::in_memory(credentials)).unwrap();
    scripted_registry::register_scripted_provider(&model_registry, Arc::clone(&faux.provider));
    (faux, model_registry)
}

fn register_runtime_commands(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    command_logs: Arc<Mutex<Vec<String>>>,
    dynamic_tools: bool,
) {
    let cwd_logs = Arc::clone(&command_logs);
    api.register_command(
        "record-cwd",
        None,
        None,
        Arc::new(move |_, context| {
            let cwd_logs = Arc::clone(&cwd_logs);
            Box::pin(async move {
                cwd_logs
                    .lock()
                    .unwrap()
                    .push(format!("command-cwd:{}", encode_node_utf8(&context.cwd()?)));
                Ok(())
            })
        }),
    )
    .unwrap();
    if dynamic_tools {
        dynamic_tools_example::dynamic_tools_extension(api).unwrap();
        let live = api.clone();
        api.register_command(
            "register-hello",
            None,
            None,
            Arc::new(move |_, _| {
                let live = live.clone();
                let command_logs = command_logs.clone();
                Box::pin(async move {
                    hello_example::hello_extension(&live)?;
                    live.register_command(
                        "late-session-command",
                        None,
                        None,
                        Arc::new(move |_, _| {
                            let command_logs = command_logs.clone();
                            Box::pin(async move {
                                command_logs.lock().unwrap().push("late command executed".into());
                                Ok(())
                            })
                        }),
                    )?;
                    Ok(())
                })
            }),
        )
        .unwrap();
    }
}

fn register_runtime_switch_and_fork_traces(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    switch_logs: Arc<Mutex<Vec<String>>>,
    switch_context: Arc<Mutex<Option<pi_coding_agent::core::extensions::ExtensionContext>>>,
    fork_logs: Arc<Mutex<Vec<String>>>,
    cancel_switch: bool,
    cancel_fork: bool,
) {
    api.on_session_before_switch(handler!(
        pi_coding_agent::core::extensions::SessionBeforeSwitchEvent,
        [switch_logs, switch_context],
        |event, ctx| {
            *switch_context.lock().unwrap() = Some(ctx);
            switch_logs
                .lock()
                .unwrap()
                .push(format!("before_switch:{:?}", event.reason).to_lowercase());
            Ok(cancel_switch.then_some(SessionBeforeSwitchResult { cancel: Some(true) }))
        }
    ))
    .unwrap();
    api.on_session_before_fork(handler!(
        pi_coding_agent::core::extensions::SessionBeforeForkEvent,
        [fork_logs],
        |event, _ctx| {
            fork_logs
                .lock()
                .unwrap()
                .push(encode_node_utf8(&js_format!("before_fork:{}", event.entry_id)));
            Ok(cancel_fork.then_some(SessionBeforeForkResult {
                cancel: Some(true),
                skip_conversation_restore: None,
            }))
        }
    ))
    .unwrap();
}

fn register_runtime_shutdown_trace(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    shutdown_logs: Arc<Mutex<Vec<String>>>,
    shutdown_close_transcript_observer: Arc<AtomicBool>,
) {
    api.on_session_shutdown({
        let shutdown_logs = Arc::clone(&shutdown_logs);
        let shutdown_close_transcript_received = Arc::clone(&shutdown_close_transcript_observer);
        move |event: SessionShutdownEvent, ctx: pi_coding_agent::core::extensions::ExtensionContext| {
            let shutdown_logs = Arc::clone(&shutdown_logs);
            let shutdown_close_transcript_received = Arc::clone(&shutdown_close_transcript_received);
            Box::pin(async move {
                if event.close_transcript.is_some() {
                    shutdown_close_transcript_received.store(true, Ordering::SeqCst);
                }
                shutdown_logs
                    .lock()
                    .unwrap()
                    .push(format!("shutdown:{:?}", event.reason).to_lowercase());
                if event.reason == SessionShutdownReason::Fork {
                    let leaf_id = ctx
                        .session_manager()?
                        .get_leaf_id()
                        .map(|id| encode_node_utf8(&id))
                        .unwrap_or_else(|| "none".to_owned());
                    shutdown_logs
                        .lock()
                        .unwrap()
                        .push(format!("shutdown-fork-leaf:{leaf_id}"));
                }
                Ok(None)
            })
                as pi_coding_agent::core::extensions::BoxFuture<
                    'static,
                    Result<Option<()>, pi_coding_agent::core::extensions::HandlerError>,
                >
        }
    })
    .unwrap();
}

fn create_runtime_harness_factory(
    loader: &Arc<StaticResourceLoader>,
    faux: &Arc<pi_ai::providers::faux::FauxProviderHandle>,
    model_registry: &ModelRegistry,
    control_db: &Arc<String>,
    observer: Option<RuntimeFactoryObserver>,
    initial_active_tool_names: &[String],
) -> CreateAgentSessionRuntimeFactory {
    let loader = Arc::clone(loader);
    let faux = Arc::clone(faux);
    let model_registry = model_registry.clone();
    let control_db = Arc::clone(control_db);
    let initial_active_tool_names = initial_active_tool_names.to_vec();
    Arc::new(move |request: CreateAgentSessionRuntimeOptions| {
        if let Some(observer) = &observer {
            observer(&request);
        }
        let loader = Arc::clone(&loader);
        let faux = Arc::clone(&faux);
        let model_registry = model_registry.clone();
        let control_db = Arc::clone(&control_db);
        let initial_active_tool_names = initial_active_tool_names.clone();
        Box::pin(create_runtime_harness_session(
            request,
            loader,
            faux,
            model_registry,
            control_db,
            initial_active_tool_names,
        ))
            as pi_ai::request::BoxFuture<
                'static,
                Result<CreateAgentSessionRuntimeResult, pi_ai::request::CallbackError>,
            >
    }) as pi_coding_agent::core::agent_session_runtime::CreateAgentSessionRuntimeFactory
}

async fn create_runtime_harness_session(
    request: CreateAgentSessionRuntimeOptions,
    loader: Arc<StaticResourceLoader>,
    faux: Arc<pi_ai::providers::faux::FauxProviderHandle>,
    model_registry: ModelRegistry,
    control_db: Arc<String>,
    initial_active_tool_names: Vec<String>,
) -> Result<CreateAgentSessionRuntimeResult, pi_ai::request::CallbackError> {
    let (existing_session, restored_identities) = request.session_manager.build_session_context_with_identities();
    let model = faux.get_model(None).expect("faux model");
    let stream_provider = Arc::clone(&faux.provider);
    let agent = Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            model: Some(model),
            system_prompt: Some(JsString::default()),
            thinking_level: Some(ThinkingLevel::Off),
            tools: Some(Vec::new()),
            messages: None,
        }),
        stream_fn: Some(Arc::new(
            move |model: Model, context: Context, options: SimpleStreamOptions| {
                let provider = Arc::clone(&stream_provider);
                Box::pin(async move {
                    provider
                        .stream_simple(model, context, options)
                        .map_err(pi_agent_core::agent::AgentError::from)
                })
            },
        )),
        ..Default::default()
    })
    .expect("agent");
    if !existing_session.messages.is_empty() && agent.messages().is_empty() {
        agent
            .set_messages_with_identities(existing_session.messages, restored_identities)
            .map_err(|error| error.message().clone())?;
    }
    let settings_manager = Arc::new(Mutex::new(SettingsManager::in_memory(
        Default::default(),
        SettingsManagerCreateOptions::default(),
    )));
    let session = AgentSession::new(AgentSessionConfig {
        agent,
        session_manager: Arc::new(Mutex::new(request.session_manager)),
        settings_manager: Arc::clone(&settings_manager),
        cwd: request.cwd.clone(),
        scoped_models: Vec::new(),
        resource_loader: Arc::clone(&loader) as Arc<dyn pi_coding_agent::core::resource_loader::ResourceLoader>,
        model_registry: model_registry.clone(),
        initial_active_tool_names: Some(initial_active_tool_names),
        allowed_tool_names: None,
        excluded_tool_names: None,
        permission_prompt_tool: None,
        agent_dir: Some(request.agent_dir.clone()),
        control_db_path: Some(JsString::from((*control_db).clone())),
        base_tools: Vec::<Arc<dyn AgentTool>>::new(),
        custom_tool_definitions: Vec::new(),
        custom_tools: Vec::<ToolDefinition>::new(),
        multi_agent_runtime_role: None,
        multi_agent_execution_capability: None,
        thinking_phase_timeout_ms: None,
        no_supervisor: None,
        supervisor_decision_requester: None,
        multi_agent_store: None,
        multi_agent_agent_id: None,
        multi_agent_parent_session_id: None,
        multi_agent_requires_agent_id: false,
        disable_runtime_coordination_inbound: false,
        on_shared_channel_message_delivered: None,
        extension_runner_ref: None,
        session_start_event: request.session_start_event,
    })
    .map_err(|error| error.message().clone())?;
    Ok(CreateAgentSessionRuntimeResult {
        session,
        services: AgentSessionServices {
            cwd: request.cwd,
            agent_dir: request.agent_dir,
            auth_storage: model_registry.auth_storage().clone(),
            model_registry,
            settings_manager,
            resource_loader: loader as Arc<dyn pi_coding_agent::core::resource_loader::ResourceLoader>,
            diagnostics: Vec::<AgentSessionRuntimeDiagnostic>::new(),
        },
        diagnostics: Vec::new(),
        model_fallback_message: None,
    })
}

#[test]
fn desktop_notification_provider_reads_the_live_runtime_session() {
    let directory = tempfile::tempdir().expect("probe directory");
    let bin = directory.path().join("bin");
    std::fs::create_dir(&bin).expect("probe bin directory");
    executable_script::write_executable_script(
        &bin.join("notify-send"),
        "#!/bin/sh\nprintf '%s\\n' \"$5\" >> \"$PI_NOTIFY_LOG\"\nprintf '42\\n'\n",
    );
    let log = directory.path().join("notify.log");
    let env = [
        ("PATH", std::ffi::OsString::from(bin.to_string_lossy().into_owned())),
        (
            "PI_NOTIFY_LOG",
            std::ffi::OsString::from(log.to_string_lossy().into_owned()),
        ),
    ];
    env_probe::run_probe("runtime_notification_provider_probe_child", &env);
}

#[test]
#[ignore = "child process probe"]
fn runtime_notification_provider_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let harness = runtime.block_on(build_harness(false, false));
    let session = harness.runtime.session();
    let named = JsString::from("Bug Hunt");
    session.set_session_name(Some(&named), None).expect("set name");
    let notification = pi_coding_agent::core::desktop_notification::DesktopNotification {
        title: "Title".into(),
        body: "Body".into(),
        urgency: None,
        expire_time_ms: None,
    };
    let _first = pi_coding_agent::core::desktop_notification::send_desktop_notification(&notification, None)
        .expect("send named notification");
    let renamed = JsString::from("Renamed Hunt");
    session.set_session_name(Some(&renamed), None).expect("rename session");
    let _second = pi_coding_agent::core::desktop_notification::send_desktop_notification(&notification, None)
        .expect("send renamed notification");
    session.clear_session_name().expect("clear session name");
    let _third = pi_coding_agent::core::desktop_notification::send_desktop_notification(&notification, None)
        .expect("send unnamed notification");

    let log_path = std::path::PathBuf::from(std::env::var_os("PI_NOTIFY_LOG").expect("log path"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let log = loop {
        let log = std::fs::read_to_string(&log_path).unwrap_or_default();
        if log.lines().count() == 3 {
            break log;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "three notification calls were not captured: {log}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let mut calls: Vec<String> = log.lines().map(str::to_owned).collect();
    assert_eq!(calls.len(), 3);
    calls.sort();
    let cwd = session.session_manager().get_cwd().clone();
    let cwd_name = std::path::Path::new(&encode_node_utf8(&cwd))
        .file_name()
        .expect("session cwd basename")
        .to_string_lossy()
        .into_owned();
    let short_id = encode_node_utf8(&session.session_id().slice(0, 8));
    let mut expected = vec![
        "Bug Hunt: Title".to_owned(),
        "Renamed Hunt: Title".to_owned(),
        format!("{cwd_name} ({short_id}): Title"),
    ];
    expected.sort();
    assert_eq!(calls, expected);
}

#[tokio::test]
async fn missing_import_preserves_the_frozen_error_name_and_file_path() {
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let harness = build_harness(false, false).await;
    let path = JsString::from(harness._temp.path().join("missing.jsonl").to_str().unwrap());
    let mut source = oracle::TsOracle::spawn("runtime-import-error-oracle.mts", "packages/coding-agent/src");
    let expected = source.request(&json!({"path":path}));
    assert_eq!(expected["ok"], true, "{expected}");
    let error = harness.runtime.import_from_jsonl(&path, None).await.unwrap_err();
    let actual = error.thrown_value().as_error().unwrap().value();
    assert_eq!(actual, JsValue::from(&expected["output"]));
}

#[tokio::test]
async fn continue_recovers_deleted_session_cwd_before_empty_transcript_returns() {
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let harness = build_harness(false, false).await;
    let project = harness._temp.path().join("deleted-project");
    std::fs::create_dir(&project).unwrap();
    harness
        .runtime
        .relocate(&project.to_str().unwrap().into(), None)
        .await
        .unwrap();
    harness.runtime.session().agent().set_messages(Vec::new());
    let mut source = oracle::TsOracle::spawn(
        "agent-session-runtime-cwd-recovery-oracle.mts",
        "packages/coding-agent/src",
    );
    let expected = source.request(&json!({"cwd":project,"operation":"continue"}));
    assert_eq!(expected, json!({"ok":true,"cwd":harness._temp.path()}));
    harness.runtime.session().continue_run().await.unwrap();
    assert_eq!(json!({"ok":true,"cwd":harness.runtime.cwd()}), expected);
}

#[tokio::test]
async fn recovery_precedes_unknown_prompt_validation_and_forwards_real_prompts_and_commands() {
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let mut source = oracle::TsOracle::spawn(
        "agent-session-runtime-cwd-recovery-oracle.mts",
        "packages/coding-agent/src",
    );
    for (operation, text) in [
        ("unknown", "/not-a-command"),
        ("prompt", "recovered prompt"),
        ("command", "/record-cwd"),
    ] {
        let harness = build_harness_with_dynamic_tools(false, false, true).await;
        harness.runtime.set_rebind_session(Some(Arc::new(|session| {
            Box::pin(async move {
                session
                    .bind_extensions(pi_coding_agent::core::agent_session::ExtensionBindings::default())
                    .await
                    .map_err(pi_ai::request::CallbackError::from)
            })
        })));
        let project = harness._temp.path().join("deleted-project");
        std::fs::create_dir(&project).unwrap();
        harness
            .runtime
            .relocate(&project.to_str().unwrap().into(), None)
            .await
            .unwrap();
        let expected = source.request(&json!({"cwd":project,"operation":operation}));
        harness.faux.set_responses(vec![
            pi_ai::providers::faux::faux_assistant_message("completed", Default::default()).into(),
        ]);
        let result = harness.runtime.session().prompt(text, PromptOptions::default()).await;
        let mut actual = match result {
            Ok(()) => json!({"ok":true,"cwd":harness.runtime.cwd()}),
            Err(error) => json!({"ok":false,"cwd":harness.runtime.cwd(),"message":error.message()}),
        };
        if operation == "command" {
            let logs = harness.logs.lock().unwrap();
            let cwd = logs
                .iter()
                .find_map(|line| line.strip_prefix("command-cwd:"))
                .expect("registered callback ran");
            actual["commandCwd"] = json!(cwd);
        }
        assert_eq!(actual, expected, "operation {operation}");
        assert_eq!(harness.runtime.cwd(), harness._temp.path().to_str().unwrap());
        harness.runtime.dispose().await.unwrap();
    }
}

fn inactive_recovery_handlers() -> WorkingDirectoryRecoveryHandlers {
    WorkingDirectoryRecoveryHandlers {
        before_run: Arc::new(|| Box::pin(async { Ok(None) })),
        after_turn: Arc::new(|| Box::pin(async { Ok(()) })),
    }
}

#[tokio::test]
async fn before_run_rejection_keeps_raw_utf16_value_outside_command_error_catch() {
    use pi_js_compat::abort::AbortReason;
    for command in [false, true] {
        let harness = build_harness_with_dynamic_tools(false, false, true).await;
        let raw = pi_js_compat::js_json!({"reason":JsString::from_utf16(vec![0xd800,65,0xdc00]),"attempt":7});
        let reason = AbortReason::Value(raw);
        let thrown = reason.clone();
        let mut handlers = inactive_recovery_handlers();
        handlers.before_run = Arc::new(move || {
            let thrown = thrown.clone();
            Box::pin(async move { Err(pi_ai::request::CallbackError::from_rejection(thrown)) })
        });
        let session = harness.runtime.session();
        session.set_working_directory_recovery_handlers(handlers);
        let error = if command {
            session
                .prompt("/register-hello", PromptOptions::default())
                .await
                .unwrap_err()
        } else {
            session.continue_run().await.unwrap_err()
        };
        let error = pi_ai::request::CallbackError::from(error);
        assert_eq!(error.thrown_value(), reason);
        assert!(!session.get_all_tools().iter().any(|tool| tool.name == "hello"));
    }
}

#[test]
fn session_error_callback_source_retains_native_brand_and_properties() {
    use pi_js_compat::abort::AbortReason;
    let native = pi_js_compat::node_error::NativeNodeError::new("RangeError", JsString::from_utf16(vec![0xd800]))
        .with_property("code", JsValue::String("ERECOVER".into()))
        .with_property("details", pi_js_compat::js_json!({"attempt":7}));
    for reason in [AbortReason::Error(native.clone()), AbortReason::DomException(native)] {
        let wrapped = pi_coding_agent::core::agent_session::AgentSessionError::from(
            pi_ai::request::CallbackError::from_rejection(reason.clone()),
        );
        assert_eq!(pi_ai::request::CallbackError::from(wrapped).thrown_value(), reason);
    }
}

#[tokio::test]
async fn continue_recovery_can_replace_its_callbacks_and_reenter_the_start_lock() {
    let harness = build_harness(false, false).await;
    let session = harness.runtime.session();
    session.agent().set_messages(Vec::new());
    let inside = session.clone();
    let mut handlers = inactive_recovery_handlers();
    handlers.before_run = Arc::new(move || {
        let inside = inside.clone();
        Box::pin(async move {
            inside.set_working_directory_recovery_handlers(inactive_recovery_handlers());
            inside
                .continue_run()
                .await
                .map_err(pi_ai::request::CallbackError::from)?;
            Ok(Some(inside))
        })
    });
    session.set_working_directory_recovery_handlers(handlers);
    tokio::time::timeout(std::time::Duration::from_secs(5), session.continue_run())
        .await
        .unwrap()
        .unwrap();
    assert!(session.messages().is_empty());
}

#[tokio::test]
async fn after_turn_rejection_projects_only_at_the_frozen_agent_run_catch() {
    use pi_js_compat::abort::AbortReason;
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let mut source = oracle::TsOracle::spawn(
        "agent-session-runtime-cwd-recovery-oracle.mts",
        "packages/coding-agent/src",
    );
    let expected = source.request(&json!({"operation":"after-error","cwd":""}));
    let harness = build_harness(false, false).await;
    let native = pi_js_compat::node_error::NativeNodeError::new("RangeError", JsString::from_utf16(vec![0xd800]))
        .with_property("code", JsValue::String("ERECOVER".into()));
    let reason = AbortReason::Error(native);
    let thrown = reason.clone();
    let mut handlers = inactive_recovery_handlers();
    handlers.after_turn = Arc::new(move || {
        let thrown = thrown.clone();
        Box::pin(async move { Err(pi_ai::request::CallbackError::from_rejection(thrown)) })
    });
    let session = harness.runtime.session();
    session.set_working_directory_recovery_handlers(handlers);
    harness.faux.set_responses(vec![
        pi_ai::providers::faux::faux_assistant_message("completed", Default::default()).into(),
    ]);
    session.prompt("after turn", PromptOptions::default()).await.unwrap();
    let messages = session.messages();
    let failure = messages.last().unwrap().as_assistant().unwrap();
    assert_eq!(
        json!({"ok":true,"stopReason":failure.stop_reason,"message":failure.error_message.as_ref().unwrap().units()}),
        expected
    );
    assert_eq!(session.agent().error_message().unwrap().units(), &[0xd800]);
}

#[tokio::test]
async fn streaming_skips_before_run_and_keeps_registered_commands_available() {
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let harness = build_harness(false, false).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let notify = entered.clone();
    let wait = release.clone();
    harness
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_, _, _, _| {
                let notify = notify.clone();
                let wait = wait.clone();
                Box::pin(async move {
                    notify.notify_one();
                    wait.notified().await;
                    Ok(pi_ai::providers::faux::faux_assistant_message(
                        "completed",
                        Default::default(),
                    ))
                })
            },
        ))]);
    let session = harness.runtime.session();
    let mut handlers = inactive_recovery_handlers();
    handlers.before_run = Arc::new(|| Box::pin(async { Err("must not run".into()) }));
    session.set_working_directory_recovery_handlers(handlers);
    let agent = session.agent().clone();
    let running = tokio::spawn(async move { agent.prompt("in flight").await });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let error = session.continue_run().await.unwrap_err();
    session.prompt("/record-cwd", PromptOptions::default()).await.unwrap();
    let command_cwd = harness
        .logs
        .lock()
        .unwrap()
        .iter()
        .find_map(|line| line.strip_prefix("command-cwd:").map(str::to_owned))
        .unwrap();
    release.notify_one();
    running.await.unwrap().unwrap();
    let mut source = oracle::TsOracle::spawn(
        "agent-session-runtime-cwd-recovery-oracle.mts",
        "packages/coding-agent/src",
    );
    let expected = source.request(&json!({"operation":"streaming","cwd":harness.runtime.cwd()}));
    assert_eq!(json!({"message":error.message(),"commandCwd":command_cwd}), expected);
}

#[tokio::test]
async fn reload_rejects_while_a_response_is_streaming() {
    let harness = build_harness(false, false).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let signal_started = entered.clone();
    let wait_for_release = release.clone();
    harness
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_, _, _, _| {
                let signal_started = signal_started.clone();
                let wait_for_release = wait_for_release.clone();
                Box::pin(async move {
                    signal_started.notify_one();
                    wait_for_release.notified().await;
                    Ok(pi_ai::providers::faux::faux_assistant_message(
                        "completed",
                        Default::default(),
                    ))
                })
            },
        ))]);

    let session = harness.runtime.session();
    let agent = session.agent().clone();
    let running = tokio::spawn(async move { agent.prompt("in flight").await });
    tokio::time::timeout(RELOAD_OPERATION_START_TIMEOUT, entered.notified())
        .await
        .expect("provider response must start");

    let reload = tokio::time::timeout(RELOAD_GUARD_TIMEOUT, harness.runtime.reload(None)).await;
    let still_streaming = session.is_streaming();
    release.notify_one();
    let turn = running.await.expect("prompt task");

    let reload = reload.expect("reload should reject without waiting for the response");
    let error = reload.expect_err("runtime reload must reject while a response is streaming");
    assert_eq!(
        error.message,
        JsString::from("Wait for the current response to finish before reloading.")
    );
    assert!(still_streaming);
    assert!(turn.is_ok());
}

#[tokio::test]
async fn reload_rejects_while_compaction_is_running() {
    let harness = build_harness(false, false).await;
    let session = harness.runtime.session();
    let settings = pi_js_compat::js_json::parse_lossless(r#"{"compaction":{"keepRecentMessages":1}}"#).unwrap();
    session
        .settings_manager()
        .apply_overrides(settings.as_object().expect("settings object"));
    harness.faux.set_responses(vec![
        pi_ai::providers::faux::faux_assistant_message("first", Default::default()).into(),
        pi_ai::providers::faux::faux_assistant_message("second", Default::default()).into(),
    ]);
    session.prompt("first", PromptOptions::default()).await.unwrap();
    session.prompt("second", PromptOptions::default()).await.unwrap();

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let signal_started = entered.clone();
    let wait_for_release = release.clone();
    harness.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let signal_started = signal_started.clone();
            let wait_for_release = wait_for_release.clone();
            Box::pin(async move {
                signal_started.notify_one();
                wait_for_release.notified().await;
                Ok(pi_ai::providers::faux::faux_assistant_message(
                    "summary",
                    Default::default(),
                ))
            })
        })),
        pi_ai::providers::faux::faux_assistant_message("prefix summary", Default::default()).into(),
    ]);

    let compacting_session = session.clone();
    let compacting = tokio::spawn(async move { compacting_session.compact(None).await });
    tokio::time::timeout(RELOAD_OPERATION_START_TIMEOUT, entered.notified())
        .await
        .expect("compaction summary request must start");
    assert!(session.is_compacting());

    let reload = tokio::time::timeout(RELOAD_GUARD_TIMEOUT, harness.runtime.reload(None)).await;
    let still_compacting = session.is_compacting();
    release.notify_one();
    let result = compacting.await.expect("compaction task");

    let reload = reload.expect("reload should reject without waiting for compaction");
    let error = reload.expect_err("runtime reload must reject during compaction");
    assert_eq!(
        error.message,
        JsString::from("Wait for compaction to finish before reloading.")
    );
    assert!(still_compacting);
    assert!(
        result.is_ok(),
        "manual compaction failed: {:?}",
        result.as_ref().err().map(|error| error.message())
    );
}

#[tokio::test]
async fn after_turn_prepares_recovery_before_stop_and_preserves_existing_preparation() {
    use pi_agent_core::agent::types::{AgentContext, ShouldStopAfterTurnContext};
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let mut source = oracle::TsOracle::spawn(
        "agent-session-after-turn-recovery-oracle.mts",
        "packages/coding-agent/src",
    );
    for prepared in [false, true] {
        let harness = build_harness(false, false).await;
        let project = harness._temp.path().join("deleted-project");
        let selected = harness._temp.path().join("selected");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&selected).unwrap();
        harness
            .runtime
            .relocate(&project.to_str().unwrap().into(), None)
            .await
            .unwrap();
        let session = harness.runtime.session();
        let runner = session.extension_runner();
        if prepared {
            runner
                .prepare_working_directory_relocation(&selected.to_str().unwrap().into())
                .await
                .unwrap();
        }
        let expected = source.request(&json!({"cwd":project,"selected":selected,"prepared":prepared}));
        assert_eq!(expected["ok"], true, "source {expected}");
        let hook = session.agent().should_stop_after_turn_hook().unwrap();
        let turn = ShouldStopAfterTurnContext {
            message: pi_ai::providers::faux::faux_assistant_message("turn ended", Default::default()),
            tool_results: Vec::new(),
            context: AgentContext {
                system_prompt: JsString::default(),
                messages: Vec::new(),
                tools: None,
            },
            new_messages: Vec::new(),
        };
        let stop = tokio::time::timeout(std::time::Duration::from_secs(5), hook(turn))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stop, expected["stop"]);
        assert_eq!(runner.has_prepared_tool_result_relocation(), expected["prepared"]);
        harness.runtime.activate_tool_result_relocation().await.unwrap();
        assert_eq!(json!(harness.runtime.cwd()), expected["target"]);
        harness.runtime.dispose().await.unwrap();
    }
}

#[tokio::test]
async fn real_turn_recovers_a_project_deleted_during_the_provider_response() {
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let harness = build_harness(false, false).await;
    let project = harness._temp.path().join("deleted-during-turn");
    std::fs::create_dir(&project).unwrap();
    harness
        .runtime
        .relocate(&project.to_str().unwrap().into(), None)
        .await
        .unwrap();
    let remove = project.clone();
    harness
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_, _, _, _| {
                let remove = remove.clone();
                Box::pin(async move {
                    std::fs::remove_dir(remove).unwrap();
                    Ok(pi_ai::providers::faux::faux_assistant_message(
                        "completed real turn",
                        Default::default(),
                    ))
                })
            },
        ))]);
    let original = harness.runtime.session();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        original.prompt("delete project during reply", PromptOptions::default()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!project.exists());
    assert!(
        original
            .messages()
            .iter()
            .filter_map(AgentMessage::as_assistant)
            .any(|message| {
                message.stop_reason == pi_ai::types::StopReason::Stop && message.content.iter().any(|content| {
            matches!(content, pi_ai::types::AssistantContent::Text(text) if text.text == "completed real turn")
        })
            })
    );
    std::fs::create_dir(&project).unwrap();
    let mut source = oracle::TsOracle::spawn(
        "agent-session-after-turn-recovery-oracle.mts",
        "packages/coding-agent/src",
    );
    let expected = source.request(&json!({"cwd":project,"selected":harness._temp.path(),"prepared":false}));
    assert_eq!(expected["ok"], true);
    assert_eq!(json!(harness.runtime.cwd()), expected["target"]);
    assert!(
        !harness
            .runtime
            .session()
            .extension_runner()
            .has_prepared_tool_result_relocation()
    );
    harness.runtime.dispose().await.unwrap();
}

#[test]
fn deleted_process_cwd_is_repaired_with_the_exact_frozen_visible_notice() {
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let temp = tempfile::tempdir().unwrap();
    let source_deleted = temp.path().join("source-deleted");
    let native_deleted = temp.path().join("native-deleted");
    std::fs::create_dir(&source_deleted).unwrap();
    std::fs::create_dir(&native_deleted).unwrap();
    let mut source = oracle::TsOracle::spawn(
        "agent-session-runtime-cwd-recovery-oracle.mts",
        "packages/coding-agent/src",
    );
    let expected = source.request(&json!({"operation":"repair","cwd":temp.path(),"deleted":source_deleted}));
    assert_eq!(expected["ok"], true, "source {expected}");
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "runtime_process_cwd_repair_child",
            "--nocapture",
        ])
        .env("PI_RUNTIME_REPAIR_ROOT", temp.path())
        .env("PI_RUNTIME_REPAIR_DELETED", native_deleted)
        .output()
        .unwrap();
    assert!(child.status.success(), "{}", String::from_utf8(child.stderr).unwrap());
    let stdout = String::from_utf8(child.stdout).unwrap();
    let actual: serde_json::Value = serde_json::from_str(
        stdout
            .lines()
            .find_map(|line| line.strip_prefix("RUNTIME_CWD_RECOVERY:"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(actual, expected);
}

#[test]
#[ignore = "isolated process cwd mutation child invoked by parent test"]
fn runtime_process_cwd_repair_child() {
    use std::io::Write;
    let root = std::env::var("PI_RUNTIME_REPAIR_ROOT").unwrap();
    let deleted = std::env::var("PI_RUNTIME_REPAIR_DELETED").unwrap();
    let original = pi_js_compat::process_cwd::cwd().unwrap();
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let output = executor.block_on(async {
        let harness = build_harness(false, false).await;
        harness.runtime.relocate(&root.clone().into(), None).await.unwrap();
        harness.faux.set_responses(vec![
            pi_ai::providers::faux::faux_assistant_message("completed", Default::default()).into(),
        ]);
        pi_js_compat::process_cwd::chdir(&deleted.clone().into()).unwrap();
        std::fs::remove_dir(&deleted).unwrap();
        harness.runtime.session().continue_run().await.unwrap();
        let entries = harness.runtime.session().session_manager().get_entries();
        let notice = entries
            .iter()
            .map(|entry| serde_json::to_value(entry).unwrap())
            .find(|entry| entry["customType"] == "process_cwd_recovered")
            .expect("visible recovery notice");
        let output = json!({"ok":true,"cwd":pi_js_compat::process_cwd::cwd().unwrap(),"notice":{
            "customType":notice["customType"],"content":notice["content"],"display":notice["display"]
        }});
        harness.runtime.dispose().await.unwrap();
        output
    });
    pi_js_compat::process_cwd::chdir(&original).unwrap();
    writeln!(std::io::stdout(), "RUNTIME_CWD_RECOVERY:{output}").unwrap();
}

#[tokio::test]
async fn teardown_removes_a_persisted_empty_session_before_disposal() {
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let harness = build_harness(false, false).await;
    let source_root = harness._temp.path().join("source-fixture");
    std::fs::create_dir(&source_root).unwrap();
    let mut source = oracle::TsOracle::spawn("empty-session-cleanup-oracle.mts", "packages/coding-agent/src");
    let expected = source.request(
        &json!({"file":source_root.join("session.jsonl"),"db":source_root.join("control.db"),"cwd":source_root}),
    );
    assert_eq!(
        expected,
        json!({"ok":true,"fileExists":false,"metadataExists":false,"disposed":true})
    );
    let session = harness.runtime.session();
    let (file, db) = {
        let mut manager = session.session_manager();
        manager.persist_for_recovery().unwrap();
        (
            manager.get_session_file().unwrap().clone(),
            manager.get_metadata_control_db_path().unwrap().clone(),
        )
    };
    assert!(std::path::Path::new(&encode_node_utf8(&file)).exists());
    assert!(read_session_metadata(&db, &file).unwrap().is_some());
    let context = session.extension_runner().create_context();
    harness.runtime.dispose().await.unwrap();
    let actual = json!({"ok":true,"fileExists":std::path::Path::new(&encode_node_utf8(&file)).exists(),"metadataExists":read_session_metadata(&db,&file).unwrap().is_some(),"disposed":context.cwd().is_err()});
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn cleanup_unlink_failure_keeps_session_live_after_metadata_has_been_removed() {
    use pi_js_compat::abort::AbortReason;
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let harness = build_harness(false, false).await;
    let session = harness.runtime.session();
    let (file, db) = {
        let mut manager = session.session_manager();
        manager.persist_for_recovery().unwrap();
        (
            manager.get_session_file().unwrap().clone(),
            manager.get_metadata_control_db_path().unwrap().clone(),
        )
    };
    let mut source = oracle::TsOracle::spawn("empty-session-cleanup-oracle.mts", "packages/coding-agent/src");
    let expected = source.request(&json!({"file":file,"db":harness._temp.path().join("source-error.db"),"cwd":harness._temp.path(),"directory":true}));
    assert_eq!(expected["ok"], false, "source {expected}");
    assert!(read_session_metadata(&db, &file).unwrap().is_some());
    let context = session.extension_runner().create_context();
    let error = harness.runtime.dispose().await.unwrap_err();
    let native = match error.thrown_value() {
        AbortReason::Error(error) => error,
        reason => panic!("native unlink Error: {reason:?}"),
    };
    let value = native.value();
    let actual = json!({"ok":false,"fileExists":std::path::Path::new(&encode_node_utf8(&file)).exists(),"metadataExists":read_session_metadata(&db,&file).unwrap().is_some(),"disposed":context.cwd().is_err(),"error":{
        "name":native.name,"message":native.message.units(),"code":value.get("code"),"errno":value.get("errno"),"syscall":value.get("syscall"),"path":value.get("path").unwrap().as_string().unwrap().units()
    }});
    assert_eq!(actual, expected);
    assert!(context.cwd().is_ok());
    std::fs::remove_dir(encode_node_utf8(&file)).unwrap();
    harness.runtime.dispose().await.unwrap();
}

#[tokio::test]
async fn transition_teardown_does_not_abort_or_emit_extra_queue_updates_before_invalidation() {
    use pi_coding_agent::core::agent_session::AgentSessionEvent;
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let harness = build_harness(false, false).await;
    let source_root = harness._temp.path().join("source-queue-probe");
    std::fs::create_dir(&source_root).unwrap();
    let mut source = oracle::TsOracle::spawn("runtime-teardown-queue-events-oracle.mts", "packages/coding-agent/src");
    let expected = source.request(&json!({"root":source_root}));
    assert_eq!(
        expected,
        json!({"ok":true,"error":"fixture stop","events":[],"sameSession":true})
    );
    let session = harness.runtime.session();
    let id = session.session_id();
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let captured = events.clone();
    session.subscribe(Arc::new(move |event| {
        if matches!(event, AgentSessionEvent::QueueUpdate(_)) {
            captured.lock().unwrap().push("queue_update".into());
        }
    }));
    harness
        .runtime
        .set_before_session_invalidate(Some(Arc::new(|| Err("fixture stop".into()))));
    let error = harness
        .runtime
        .new_session(NewSessionOptions::default())
        .await
        .unwrap_err();
    let actual = json!({"ok":true,"error":error.message,"events":events.lock().unwrap().clone(),"sameSession":harness.runtime.session().session_id()==id});
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn prepared_relocation_keeps_the_transcript_in_place_until_activation() {
    let harness = build_harness(false, false).await;
    let session = harness.runtime.session();
    session
        .session_manager()
        .persist_for_recovery()
        .expect("persist session before relocation");
    let original_session_file = harness.runtime.session().session_file().expect("session file");
    let original_path = encode_node_utf8(&original_session_file);
    assert!(std::path::Path::new(&original_path).exists());
    let original_cwd = harness.runtime.cwd().to_owned();
    let target = harness._temp.path().join("relocated-after-batch");
    std::fs::create_dir(&target).expect("target directory");
    let target_cwd = JsString::from(target.to_str().expect("target path"));

    harness
        .runtime
        .prepare_tool_result_relocation(&target_cwd)
        .await
        .expect("prepare relocation");

    assert_eq!(harness.runtime.cwd(), original_cwd);
    assert!(
        std::path::Path::new(&original_path).exists(),
        "the current transcript must stay at its original path until the tool batch completes"
    );

    harness
        .runtime
        .activate_tool_result_relocation()
        .await
        .expect("activate relocation");

    assert_eq!(harness.runtime.cwd(), target_cwd);
    let session = harness.runtime.session();
    assert_eq!(*session.cwd(), target_cwd);
    let (session_manager_cwd, has_cwd_note) = {
        let session_manager = session.session_manager();
        let has_cwd_note = session_manager.get_entries().iter().any(|entry| {
            matches!(
                entry,
                pi_coding_agent::core::session_manager::SessionEntry::Known(
                    pi_coding_agent::core::session_manager::KnownSessionEntry::CustomMessage(custom)
                ) if custom.custom_type == "cwd_changed"
            )
        });
        (session_manager.get_cwd().to_owned(), has_cwd_note)
    };
    assert_eq!(session_manager_cwd, target_cwd);
    assert!(has_cwd_note, "activation appends a cwd_changed entry");
    let active_session_file = session.session_file().expect("active session file");
    assert!(std::path::Path::new(&encode_node_utf8(&active_session_file)).exists());
}

#[tokio::test]
async fn relocation_preserves_queued_steering_and_follow_up_messages() {
    let harness = build_harness(false, false).await;
    let steering = AgentMessage::User(pi_ai::types::UserMessage {
        role: pi_ai::types::UserRole::Tag,
        content: pi_ai::types::UserContent::Text(JsString::from("steer after relocation")),
        input_source: None,
        provider_native: None,
        timestamp: 1.0,
    });
    let follow_up = AgentMessage::User(pi_ai::types::UserMessage {
        role: pi_ai::types::UserRole::Tag,
        content: pi_ai::types::UserContent::Text(JsString::from("follow up after relocation")),
        input_source: None,
        provider_native: None,
        timestamp: 2.0,
    });
    let outgoing_agent = harness.runtime.session().agent().clone();
    outgoing_agent.steer(steering.clone());
    outgoing_agent.follow_up(follow_up.clone());

    let target = harness._temp.path().join("relocated-with-queued-input");
    std::fs::create_dir(&target).expect("target directory");
    harness
        .runtime
        .relocate(&JsString::from(target.to_str().expect("target path")), None)
        .await
        .expect("relocate");

    let replacement_agent = harness.runtime.session().agent().clone();
    assert_eq!(replacement_agent.clear_steering_queue(), vec![steering]);
    assert_eq!(replacement_agent.clear_follow_up_queue(), vec![follow_up]);
}

#[tokio::test]
async fn relocated_follow_up_is_sent_once_after_the_relocated_turn() {
    let harness = build_harness_with_runtime_observer(
        false,
        false,
        false,
        None,
        false,
        vec!["change_working_directory".to_owned()],
    )
    .await;
    let target_cwd = harness._temp.path().join("next-project");
    std::fs::create_dir(&target_cwd).expect("target directory");
    let initial_prompt = "Move to the next project";
    let follow_up = "Review the follow-up marker 7421";
    let tool_arguments_value = JsValue::from(json!({
        "path": target_cwd.display().to_string(),
    }));
    let tool_arguments = pi_js_compat::js_json::from_value::<pi_js_compat::js_json::JsObject>(&tool_arguments_value)
        .expect("relocation arguments");
    let relocated_end_turn_arguments = pi_js_compat::js_json::JsObject::from([(
        "reason".into(),
        JsValue::String(JsString::from("Relocated turn complete")),
    )]);
    let follow_up_end_turn_arguments = pi_js_compat::js_json::JsObject::from([(
        "reason".into(),
        JsValue::String(JsString::from("Follow-up complete")),
    )]);
    let request_started = Arc::new(tokio::sync::Notify::new());
    let release_request = Arc::new(tokio::sync::Notify::new());
    let observed_contexts = Arc::new(Mutex::new(Vec::<Vec<Message>>::new()));

    install_relocated_follow_up_responses(
        &harness,
        &request_started,
        &release_request,
        &observed_contexts,
        &tool_arguments,
        relocated_end_turn_arguments,
        follow_up_end_turn_arguments,
    );

    let session = harness.runtime.session();
    let prompt_session = session.clone();
    let prompt_task =
        tokio::spawn(async move { prompt_session.prompt(initial_prompt, PromptOptions::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), request_started.notified())
        .await
        .expect("initial request starts");
    session
        .follow_up(follow_up, &[])
        .await
        .expect("follow-up queues during the initial request");
    release_request.notify_one();
    let expected_cwd = JsString::from(target_cwd.display().to_string());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while harness.runtime.cwd() != expected_cwd {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("runtime relocates to the target cwd");
    assert_eq!(harness.runtime.cwd(), expected_cwd);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while observed_contexts.lock().unwrap().len() < 3 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("relocated turn and follow-up provider requests start");
    tokio::time::timeout(std::time::Duration::from_secs(5), prompt_task)
        .await
        .expect("relocated turn and follow-up finish")
        .expect("prompt task joins")
        .expect("prompt succeeds");

    let observed_contexts = observed_contexts.lock().unwrap();
    assert_eq!(observed_contexts.len(), 3, "initial, relocated, and follow-up requests");
    let user_text_count = |messages: &[Message], text: &str| {
        messages
            .iter()
            .filter(|message| match message {
                Message::User(user) => match &user.content {
                    UserContent::Text(content) => content == text,
                    UserContent::Blocks(blocks) => blocks
                        .iter()
                        .any(|block| matches!(block, TextOrImageContent::Text(content) if content.text == text)),
                },
                Message::Assistant(_) | Message::ToolResult(_) => false,
            })
            .count()
    };
    assert_eq!(user_text_count(&observed_contexts[0], initial_prompt), 1);
    assert_eq!(user_text_count(&observed_contexts[0], follow_up), 0);
    assert_eq!(user_text_count(&observed_contexts[1], follow_up), 0);
    assert_eq!(
        user_text_count(&observed_contexts[2], follow_up),
        1,
        "follow-up must appear once in the last provider request: {observed_contexts:#?}"
    );
    assert_eq!(harness.faux.state().lock().unwrap().call_count, 3);
    assert_eq!(harness.faux.get_pending_response_count(), 0);
}

fn install_relocated_follow_up_responses(
    harness: &Harness,
    request_started: &Arc<tokio::sync::Notify>,
    release_request: &Arc<tokio::sync::Notify>,
    observed_contexts: &Arc<Mutex<Vec<Vec<Message>>>>,
    tool_arguments: &pi_js_compat::js_json::JsObject,
    relocated_end_turn_arguments: pi_js_compat::js_json::JsObject,
    follow_up_end_turn_arguments: pi_js_compat::js_json::JsObject,
) {
    let start_signal = Arc::clone(request_started);
    let release_signal = Arc::clone(release_request);
    let first_contexts = Arc::clone(observed_contexts);
    let relocation_arguments = tool_arguments.clone();
    let second_contexts = Arc::clone(observed_contexts);
    let third_contexts = Arc::clone(observed_contexts);
    harness.faux.set_responses(vec![
        FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            first_contexts.lock().unwrap().push(context.messages);
            let start_signal = Arc::clone(&start_signal);
            let release_signal = Arc::clone(&release_signal);
            let arguments = relocation_arguments.clone();
            Box::pin(async move {
                start_signal.notify_one();
                release_signal.notified().await;
                Ok(faux_assistant_message(
                    faux_tool_call("change_working_directory", arguments, Some("relocate".into())),
                    FauxAssistantMessageOptions {
                        stop_reason: Some(StopReason::ToolUse),
                        ..Default::default()
                    },
                ))
            })
        })),
        FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            second_contexts.lock().unwrap().push(context.messages);
            let arguments = relocated_end_turn_arguments.clone();
            Box::pin(async move {
                Ok(faux_assistant_message(
                    vec![
                        faux_text("Done."),
                        faux_tool_call("end_turn", arguments, Some("relocated-turn-end".into())),
                    ],
                    FauxAssistantMessageOptions {
                        stop_reason: Some(StopReason::ToolUse),
                        ..Default::default()
                    },
                ))
            })
        })),
        FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            third_contexts.lock().unwrap().push(context.messages);
            let arguments = follow_up_end_turn_arguments.clone();
            Box::pin(async move {
                Ok(faux_assistant_message(
                    vec![
                        faux_text("Done."),
                        faux_tool_call("end_turn", arguments, Some("follow-up-end".into())),
                    ],
                    FauxAssistantMessageOptions {
                        stop_reason: Some(StopReason::ToolUse),
                        ..Default::default()
                    },
                ))
            })
        })),
    ]);
}

#[tokio::test]
async fn prepared_relocation_holds_lifecycle_gate_until_activation() {
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let mut source = oracle::TsOracle::spawn("agent-session-runtime-gate-oracle.mts", "packages/coding-agent/src");
    let expected = source.request(&json!({}));
    assert_eq!(expected["ok"], true, "{expected}");
    let harness = build_harness(false, false).await;
    let target = harness._temp.path().join("relocated");
    std::fs::create_dir(&target).unwrap();
    let shared = harness.runtime;
    shared
        .prepare_tool_result_relocation(&JsString::from(target.to_str().unwrap()))
        .await
        .unwrap();
    let queued_runtime = shared.clone();
    let queued = tokio::spawn(async move { queued_runtime.clone().new_session(NewSessionOptions::default()).await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        queued.is_finished(),
        expected["output"]["beforeActivation"].as_bool().unwrap()
    );
    let _ = shared.activate_tool_result_relocation().await;
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), queued)
        .await
        .unwrap()
        .unwrap();
    assert!(!result.unwrap().cancelled);
    assert_eq!(expected["output"]["afterActivation"], true);
}

#[tokio::test]
async fn new_session_emits_before_switch_and_shutdown_and_runs_with_session() {
    let harness = build_harness(false, false).await;
    let called = Arc::new(AtomicBool::new(false));
    let callback_called = Arc::clone(&called);
    let result = harness
        .runtime
        .new_session(NewSessionOptions {
            parent_session: None,
            setup: None,
            with_session: Some(Arc::new(move |context| {
                let callback_called = Arc::clone(&callback_called);
                Box::pin(async move {
                    callback_called.store(true, Ordering::SeqCst);
                    assert!(
                        (context.send_message)(
                            pi_coding_agent::core::extensions::types::CustomMessagePayload {
                                custom_type: JsString::from("note"),
                                content: pi_coding_agent::core::extensions::types::CustomMessageContent::Text(
                                    JsString::from("hello"),
                                ),
                                display: true,
                                details: None,
                            },
                            Some(pi_coding_agent::core::extensions::types::SendMessageOptions {
                                trigger_turn: None,
                                deliver_as: Some(pi_coding_agent::core::extensions::types::MessageDelivery::NextTurn,),
                            }),
                        )
                        .await
                        .is_ok()
                    );
                    Ok(())
                })
            })),
        })
        .await
        .expect("new session");
    assert!(!result.cancelled);
    assert!(called.load(Ordering::SeqCst));
    let logs = harness.logs.lock().unwrap().clone();
    assert!(logs.contains(&"before_switch:new".to_owned()), "logs: {logs:?}");
    assert!(logs.contains(&"shutdown:new".to_owned()), "logs: {logs:?}");
}

#[tokio::test]
async fn new_session_invalidates_the_outgoing_extension_context() {
    let harness = build_harness(false, false).await;
    harness
        .runtime
        .new_session(NewSessionOptions::default())
        .await
        .expect("new session");
    let context = harness
        .extension_context
        .lock()
        .unwrap()
        .clone()
        .expect("session_before_switch captured the outgoing context");
    let error = context.cwd().expect_err("outgoing context is stale");
    assert_eq!(
        error.message,
        "This extension ctx is stale after session replacement or reload. Do not use a captured pi or command ctx after ctx.newSession(), ctx.fork(), ctx.switchSession(), or ctx.reload(). For newSession, fork, and switchSession, move post-replacement work into withSession and use the ctx passed to withSession. For reload, do not use the old ctx after await ctx.reload()."
    );
}

#[tokio::test]
async fn new_session_cleans_up_the_outgoing_session_resources() {
    let harness = build_harness(false, false).await;
    let outgoing_session_id = harness.runtime.session().session_id();
    let cleaned: Arc<Mutex<Vec<Option<JsString>>>> = Arc::new(Mutex::new(Vec::new()));
    let cleanup_log = Arc::clone(&cleaned);
    let registration = pi_ai::session_resources::register_session_resource_cleanup(Box::new(move |session_id| {
        cleanup_log.lock().unwrap().push(session_id.cloned());
        Ok(())
    }));

    harness
        .runtime
        .new_session(NewSessionOptions::default())
        .await
        .expect("new session");
    registration.unregister();

    let cleaned = cleaned.lock().unwrap().clone();
    assert!(
        cleaned.contains(&Some(outgoing_session_id.clone())),
        "outgoing {} not cleaned: {cleaned:?}",
        encode_node_utf8(&outgoing_session_id)
    );
}

#[tokio::test]
async fn cancelled_before_fork_returns_selected_user_text() {
    let harness = build_harness(false, true).await;
    harness.faux.set_responses(vec![
        pi_ai::providers::faux::faux_assistant_message("done", Default::default()).into(),
    ]);
    let session = harness.runtime.session();
    session
        .prompt("fork this user prompt", PromptOptions::default())
        .await
        .expect("prompt");
    let user_message = session
        .get_user_messages_for_forking()
        .into_iter()
        .next()
        .expect("user message");
    let session_file = session.session_file();

    let result = harness
        .runtime
        .fork(&user_message.entry_id, ForkPosition::Before, None)
        .await
        .expect("cancelled fork");

    assert!(result.cancelled);
    assert_eq!(result.selected_text, Some(user_message.text));
    assert_eq!(harness.runtime.session().session_file(), session_file);
}

#[tokio::test]
async fn fork_keeps_the_live_cwd_after_relocation() {
    let harness = build_harness(false, false).await;
    let original_cwd = harness.runtime.cwd().to_owned();
    let session = harness.runtime.session();
    session
        .session_manager()
        .persist_for_recovery()
        .expect("persist before relocation");
    let target = harness._temp.path().join("fork-target");
    std::fs::create_dir(&target).expect("target directory");
    let target_cwd = JsString::from(target.to_str().expect("target path"));
    harness.runtime.relocate(&target_cwd, None).await.expect("relocate");

    let relocated_session = harness.runtime.session();
    let session_file = relocated_session.session_file().expect("relocated session file");
    let transcript = std::fs::read_to_string(encode_node_utf8(&session_file)).expect("transcript");
    let header_line = transcript.lines().next().expect("session header");
    let header: serde_json::Value = serde_json::from_str(header_line).expect("parse session header");
    let original_cwd_string = encode_node_utf8(&original_cwd);
    assert_eq!(header["cwd"].as_str(), Some(original_cwd_string.as_str()));

    harness.faux.set_responses(vec![
        pi_ai::providers::faux::faux_assistant_message("done", Default::default()).into(),
    ]);
    relocated_session
        .prompt("Work in the changed directory", PromptOptions::default())
        .await
        .expect("prompt");
    let leaf_id = lock_session_manager(&relocated_session.session_manager_handle())
        .get_leaf_id()
        .expect("leaf")
        .to_owned();

    harness
        .runtime
        .fork(&leaf_id, ForkPosition::At, None)
        .await
        .expect("fork");

    assert_eq!(harness.runtime.cwd(), target_cwd);
    assert_eq!(*harness.runtime.session().cwd(), target_cwd);
}

#[tokio::test]
async fn in_memory_fork_tears_down_before_mutating_the_shared_session_manager() {
    for position in [ForkPosition::Before, ForkPosition::At] {
        let harness = build_in_memory_harness().await;
        let manager_handle = harness.runtime.session().session_manager_handle();
        let user_message = |text: &str, timestamp: f64| {
            AgentMessage::User(pi_ai::types::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text(JsString::from(text)),
                input_source: None,
                provider_native: None,
                timestamp,
            })
        };
        let (first_entry_id, previous_leaf_id) = {
            let mut manager = lock_session_manager(&manager_handle);
            let first_entry_id = manager
                .append_message(user_message("fork point", 1.0))
                .expect("first entry");
            manager
                .append_message(user_message("current tail", 2.0))
                .expect("tail entry");
            let previous_leaf_id = manager.get_leaf_id().cloned().expect("current leaf");
            (first_entry_id, previous_leaf_id)
        };
        assert_ne!(first_entry_id, previous_leaf_id);

        let result = harness
            .runtime
            .fork(&first_entry_id, position, None)
            .await
            .expect("fork");
        assert!(!result.cancelled);

        let logs = harness.logs.lock().unwrap().clone();
        let expected_shutdown_leaf = format!("shutdown-fork-leaf:{}", encode_node_utf8(&previous_leaf_id));
        assert!(logs.contains(&expected_shutdown_leaf), "logs: {logs:?}");
        if position == ForkPosition::At {
            assert_eq!(
                lock_session_manager(&harness.runtime.session().session_manager_handle())
                    .get_leaf_id()
                    .cloned(),
                Some(first_entry_id)
            );
        }
    }
}

#[tokio::test]
async fn before_switch_and_before_fork_cancellation_keep_the_current_session() {
    let harness = build_harness(true, true).await;
    let session_id = harness.runtime.session().session_id();

    let switched = harness
        .runtime
        .switch_session(&JsString::from("/does/not/exist.jsonl"), Default::default())
        .await
        .expect("switch");
    assert!(switched.cancelled);
    let created = harness
        .runtime
        .new_session(NewSessionOptions {
            parent_session: None,
            setup: None,
            with_session: None,
        })
        .await
        .expect("new");
    assert!(created.cancelled);
    let forked = harness
        .runtime
        .fork(&JsString::from("missing"), ForkPosition::Before, None)
        .await
        .expect("fork");
    assert!(forked.cancelled);
    assert_eq!(harness.runtime.session().session_id(), session_id);
    let logs = harness.logs.lock().unwrap().clone();
    assert!(logs.contains(&"before_switch:resume".to_owned()), "logs: {logs:?}");
    assert!(logs.contains(&"before_fork:missing".to_owned()), "logs: {logs:?}");
}

#[tokio::test]
async fn fork_rejects_an_unknown_entry() {
    let harness = build_harness(false, false).await;
    let error = harness
        .runtime
        .fork(&JsString::from("missing"), ForkPosition::Before, None)
        .await
        .expect_err("invalid entry");
    assert_eq!(error.message, "Invalid entry ID for forking");
}

#[tokio::test]
async fn relocate_updates_cwd_and_appends_a_context_note() {
    let harness = build_harness(false, false).await;
    let target = tempfile::tempdir().expect("target dir");
    let target_cwd = target.path().display().to_string();
    harness
        .runtime
        .relocate(&JsString::from(&target_cwd), None)
        .await
        .expect("relocate");
    assert_eq!(*harness.runtime.session().cwd(), target_cwd);
    let entries = harness.runtime.session().session_manager().get_entries();
    let has_note = entries.iter().any(|entry| {
        matches!(
            entry,
            pi_coding_agent::core::session_manager::SessionEntry::Known(
                pi_coding_agent::core::session_manager::KnownSessionEntry::CustomMessage(custom)
            ) if custom.custom_type == "cwd_changed"
        )
    });
    assert!(has_note, "expected a cwd_changed entry");
}

fn session_metadata_row(session_path: &str, id: &str, cwd: &str, name: Option<&str>) -> WritableSessionMetadata {
    WritableSessionMetadata {
        session_path: JsString::from(session_path.to_owned()),
        id: JsString::from(id.to_owned()),
        cwd: JsString::from(cwd.to_owned()),
        name: name.map(str::to_owned).map(JsString::from),
        parent_session_path: None,
        archived_at: None,
        is_archived: None,
        is_subagent: None,
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: JsString::from("2026-08-23T00:00:00.000Z"),
        modified_at: JsString::from("2026-08-23T00:00:00.000Z"),
        message_count: 0,
        first_message: JsString::from("(no messages)"),
    }
}

fn attach_control_db(harness: &Harness) -> String {
    let control_db_path = harness._temp.path().join("control.db").display().to_string();
    lock_session_manager(&harness.runtime.session().session_manager_handle())
        .set_metadata_control_db_path(
            Some(&JsString::from(&control_db_path)),
            SetMetadataControlDbPathOptions::default(),
        )
        .expect("attach control db");
    control_db_path
}

#[tokio::test]
async fn import_does_not_inherit_stale_metadata_or_historical_jsonl_names() {
    let harness = build_harness(false, false).await;
    let control_db_path = attach_control_db(&harness);
    let temp_dir = harness._temp.path().to_path_buf();
    let source_dir = temp_dir.join("import-source");
    std::fs::create_dir_all(&source_dir).expect("source dir");
    let source_path = source_dir.join("imported.jsonl");
    let session_dir = lock_session_manager(&harness.runtime.session().session_manager_handle())
        .get_session_dir()
        .to_owned();
    let destination_path = std::path::Path::new(&encode_node_utf8(&session_dir))
        .join("imported.jsonl")
        .display()
        .to_string();
    std::fs::write(
        &source_path,
        [
            json!({
                "type": "session",
                "version": 3,
                "id": "imported-session",
                "timestamp": "2026-08-23T00:00:00.000Z",
                "cwd": temp_dir.display().to_string(),
            })
            .to_string(),
            json!({
                "type": "session_info",
                "id": "historical-name",
                "parentId": null,
                "timestamp": "2026-08-23T00:00:01.000Z",
                "name": "Historical Import Name",
            })
            .to_string(),
            String::new(),
        ]
        .join("\n"),
    )
    .expect("source file");
    write_session_metadata(
        &control_db_path,
        &session_metadata_row(
            &destination_path,
            "stale-session",
            &temp_dir.display().to_string(),
            Some("Stale Destination Name"),
        ),
    )
    .expect("stale metadata");

    harness
        .runtime
        .import_from_jsonl(&JsString::from(&source_path.display().to_string()), None)
        .await
        .expect("import");

    let session = harness.runtime.session();
    assert_eq!(
        session.session_file().as_ref(),
        Some(JsString::from(destination_path.as_str())).as_ref()
    );
    assert_eq!(session.session_name(), None);
    assert!(
        !lock_session_manager(&session.session_manager_handle()).has_session_name_state(),
        "a copied import starts with no stored name state"
    );
    assert_eq!(
        read_session_metadata(&control_db_path, &destination_path)
            .expect("metadata")
            .and_then(|metadata| metadata.name),
        None
    );
    assert!(
        !read_session_name_state(&control_db_path, &destination_path)
            .expect("state")
            .has_stored_value
    );
}

#[tokio::test]
async fn importing_a_session_with_a_colliding_name_preserves_the_existing_session() {
    let harness = build_harness(false, false).await;
    let session_dir = lock_session_manager(&harness.runtime.session().session_manager_handle())
        .get_session_dir()
        .to_owned();
    let session_dir = encode_node_utf8(&session_dir);
    let session_dir = std::path::Path::new(&session_dir);
    let import_dir = harness._temp.path().join("import");
    let stored_path = session_dir.join("collision.jsonl");
    let import_path = import_dir.join("collision.jsonl");
    std::fs::create_dir_all(&import_dir).expect("import dir");
    let header = |id: &str| {
        json!({
            "type": "session",
            "version": 3,
            "id": id,
            "timestamp": "2026-08-23T00:00:00.000Z",
            "cwd": harness._temp.path().display().to_string(),
        })
        .to_string()
            + "\n"
    };
    let stored_session = header("stored");
    std::fs::write(&stored_path, &stored_session).expect("stored session");
    std::fs::write(&import_path, header("imported")).expect("import source");

    harness
        .runtime
        .import_from_jsonl(&JsString::from(&import_path.display().to_string()), None)
        .await
        .expect("import");

    assert_eq!(
        std::fs::read_to_string(&stored_path).expect("stored transcript"),
        stored_session
    );
    let imported_path = session_dir.join("collision-1.jsonl");
    assert_eq!(
        harness.runtime.session().session_file(),
        Some(JsString::from(&imported_path.display().to_string()))
    );
    assert!(
        std::fs::read_to_string(imported_path)
            .expect("imported transcript")
            .contains("\"id\":\"imported\"")
    );
}

#[tokio::test]
async fn failed_import_with_missing_cwd_removes_copy_and_allows_retry() {
    let harness = build_harness(false, false).await;
    let manager_handle = harness.runtime.session().session_manager_handle();
    let session_dir = lock_session_manager(&manager_handle).get_session_dir().to_owned();
    let session_dir = std::path::PathBuf::from(encode_node_utf8(&session_dir));
    let import_path = harness._temp.path().join("import").join("moved.jsonl");
    std::fs::create_dir_all(import_path.parent().unwrap()).expect("import directory");
    let missing_cwd = harness._temp.path().join("gone").display().to_string();
    let header = json!({
        "type": "session",
        "version": 3,
        "id": "moved",
        "timestamp": "2026-11-26T00:00:00.000Z",
        "cwd": missing_cwd,
    });
    std::fs::write(&import_path, format!("{header}\n")).expect("import session");
    let source_path = JsString::from(import_path.display().to_string());
    let destination_path = session_dir.join("moved.jsonl");
    let original_session_file = harness.runtime.session().session_file();

    let error = match harness.runtime.import_from_jsonl(&source_path, None).await {
        Ok(_) => panic!("missing imported cwd must reject"),
        Err(error) => error,
    };
    let error_message = encode_node_utf8(&error.message);
    assert!(error_message.contains("does not exist"), "{error_message}");
    assert!(import_path.exists(), "the source transcript must remain");
    assert!(!destination_path.exists(), "the failed copy must be removed");
    assert_eq!(harness.runtime.session().session_file(), original_session_file);

    let cwd_override = JsString::from(harness._temp.path().display().to_string());
    let result = harness
        .runtime
        .import_from_jsonl(&source_path, Some(&cwd_override))
        .await
        .expect("retry with an existing cwd");
    assert!(!result.cancelled);
    assert_eq!(
        harness.runtime.session().session_file(),
        Some(JsString::from(destination_path.display().to_string()))
    );
    let copied_sessions = std::fs::read_dir(&session_dir)
        .expect("session directory")
        .map(|entry| {
            entry
                .expect("session entry")
                .file_name()
                .into_string()
                .expect("UTF-8 name")
        })
        .filter(|name| name.starts_with("moved") && name.ends_with(".jsonl"))
        .collect::<Vec<_>>();
    assert_eq!(copied_sessions, vec!["moved.jsonl".to_owned()]);
}

#[tokio::test]
async fn fork_does_not_inherit_the_parent_session_name() {
    let harness = build_harness(false, false).await;
    let control_db_path = attach_control_db(&harness);
    let session = harness.runtime.session().clone();
    session.prompt("hello", PromptOptions::default()).await.expect("prompt");
    session.prompt("again", PromptOptions::default()).await.expect("prompt");
    session
        .set_session_name(Some(&JsString::from("Parent Session Name")), None)
        .expect("set name");
    let previous_session_file = session.session_file();
    let leaf_id = lock_session_manager(&session.session_manager_handle())
        .get_leaf_id()
        .expect("leaf")
        .to_owned();

    let result = harness
        .runtime
        .fork(&leaf_id, ForkPosition::At, None)
        .await
        .expect("fork");
    assert!(!result.cancelled);
    let forked_session_file = harness.runtime.session().session_file().expect("forked file");
    assert_ne!(Some(&forked_session_file), previous_session_file.as_ref());
    let forked = harness.runtime.session();
    assert_eq!(forked.session_name(), None);
    assert!(!lock_session_manager(&forked.session_manager_handle()).has_session_name_state());
    assert_eq!(
        read_session_metadata(&control_db_path, &forked_session_file)
            .expect("metadata")
            .and_then(|metadata| metadata.name),
        None
    );
}

#[tokio::test]
async fn import_from_jsonl_switches_to_the_imported_session() {
    let harness = build_harness(false, false).await;
    let source = tempfile::tempdir().expect("source dir");
    let source_cwd = source.path().display().to_string();
    let source_sessions = source.path().join("sessions").display().to_string();
    let mut source_manager = SessionManager::create(
        &JsString::from(&source_cwd),
        Some(&JsString::from(&source_sessions)),
        None,
    )
    .expect("source manager");
    source_manager
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from("imported")),
            input_source: None,
            provider_native: None,
            timestamp: 1_700_000_000_000.0,
        }))
        .expect("append");
    source_manager.persist_for_recovery().expect("persist");
    let source_file = source_manager.get_session_file().expect("source file").to_owned();

    let result = harness
        .runtime
        .import_from_jsonl(&source_file, Some(&JsString::from(&source_cwd)))
        .await
        .expect("import");
    assert!(!result.cancelled);
    assert_eq!(*harness.runtime.session().cwd(), source_cwd);
    let logs = harness.logs.lock().unwrap().clone();
    assert!(logs.contains(&"before_switch:resume".to_owned()), "logs: {logs:?}");
}

#[allow(dead_code)]
fn assert_extension_event_compiles(event: &ExtensionEvent) -> bool {
    matches!(event, ExtensionEvent::SessionShutdown(_))
}

#[tokio::test]
async fn session_replacement_rebinds_the_shared_extension_handle() {
    let harness = build_harness(false, false).await;
    let original_handle = harness.runtime.session().session_manager_handle();

    let source = tempfile::tempdir().expect("source dir");
    let source_cwd = source.path().display().to_string();
    let source_sessions = source.path().join("sessions").display().to_string();
    let mut source_manager = SessionManager::create(
        &JsString::from(&source_cwd),
        Some(&JsString::from(&source_sessions)),
        None,
    )
    .expect("source manager");
    source_manager.persist_for_recovery().expect("persist source");
    let source_file = source_manager.get_session_file().expect("source file").to_owned();

    harness
        .runtime
        .switch_session(
            &source_file,
            pi_coding_agent::core::agent_session_runtime::SwitchSessionOptions {
                cwd_override: Some(JsString::from(&source_cwd)),
                ..Default::default()
            },
        )
        .await
        .expect("switch");

    let session = harness.runtime.session();
    let live_handle = session.session_manager_handle();
    assert!(!Arc::ptr_eq(&original_handle, &live_handle));
    let context = session.extension_runner().create_context();
    let extension_handle = context.session_manager().expect("session manager");
    assert_eq!(
        extension_handle.get_session_file(),
        lock_session_manager(&live_handle).get_session_file().cloned()
    );
    let extension_session_id = extension_handle.get_session_id();
    assert_eq!(extension_session_id, session.session_id());

    session
        .set_session_name(Some(&JsString::from("renamed-by-extension")), None)
        .expect("set session name through the API action");
    assert_eq!(extension_handle.get_session_name(), Some("renamed-by-extension".into()));
    assert_eq!(
        session.session_manager().get_session_name().as_ref(),
        Some(&JsString::from("renamed-by-extension"))
    );
}

#[tokio::test]
async fn bound_runtime_actions_relocate_through_the_extension_context() {
    let Harness {
        runtime,
        logs: _,
        extension_context: _,
        faux: _,
        _temp,
        ..
    } = build_harness(false, false).await;

    let session = runtime.clone().session().clone();
    session
        .session_manager()
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from("relocate me")),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }))
        .expect("append user message");

    let first = _temp.path().join("first");
    std::fs::create_dir(&first).expect("first dir");
    let first = first.display().to_string();
    let session = runtime.clone().session().clone();
    let context = session.extension_runner().create_context();
    context
        .relocate(&JsString::from(&first))
        .expect("relocate handler is bound")
        .unwrap()
        .await
        .expect("relocate");
    assert_eq!(runtime.cwd(), first);

    let second = _temp.path().join("second");
    std::fs::create_dir(&second).expect("second dir");
    let second = second.display().to_string();
    let session = runtime.clone().session().clone();
    let context = session.extension_runner().create_context();
    context
        .relocate(&JsString::from(&second))
        .expect("relocate handler is rebound after replacement")
        .unwrap()
        .await
        .expect("relocate after replacement");
    assert_eq!(runtime.cwd(), second);

    let third = _temp.path().join("third");
    std::fs::create_dir(&third).expect("third dir");
    let third = third.display().to_string();
    let session = runtime.clone().session().clone();
    let runner = session.extension_runner();
    runner
        .create_context()
        .relocate_after_tool_result("call-1", &JsString::from(&third))
        .expect("schedule tool-result relocation")
        .unwrap();
    runner
        .deliver_tool_result_relocation("call-1")
        .await
        .expect("prepare tool-result relocation");
    assert!(runner.has_prepared_tool_result_relocation());
    runner
        .activate_tool_result_relocation()
        .await
        .expect("activate tool-result relocation");
    assert_eq!(runtime.cwd(), third);
}

#[tokio::test]
async fn before_invalidate_error_skips_dispose_and_releases_gate_for_next_transition() {
    mod oracle {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/oracle.rs"));
    }
    let mut source = oracle::TsOracle::spawn(
        "agent-session-runtime-invalidate-error-oracle.mts",
        "packages/coding-agent/src",
    );
    let raw = JsString::from_utf16(vec![104, 111, 111, 107, 32, 0xd800]);
    let expected = source.request(&json!({"error":raw.units()}));
    assert_eq!(expected["ok"], true, "source: {expected}");
    let harness = build_harness(false, false).await;
    let outgoing = harness.runtime.session();
    let id = outgoing.session_manager().get_session_id().clone();
    let context = outgoing.extension_runner().create_context();
    let fail = AtomicBool::new(true);
    harness.runtime.set_before_session_invalidate(Some(Arc::new(move || {
        if fail.swap(false, Ordering::SeqCst) {
            Err(pi_ai::request::CallbackError::new(raw.clone()))
        } else {
            Ok(())
        }
    })));
    let error = harness
        .runtime
        .new_session(NewSessionOptions::default())
        .await
        .expect_err("hook rejection");
    let after_error = json!({"sameSession":harness.runtime.session().session_manager().get_session_id()==&id,"disposed":context.cwd().is_err()});
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        harness.runtime.new_session(NewSessionOptions::default()),
    )
    .await
    .expect("permit released")
    .unwrap();
    assert_eq!(
        json!({"error":error.message.units(),"afterError":after_error,"afterNext":{"changed":harness.runtime.session().session_manager().get_session_id()!=&id,"disposed":context.cwd().is_err()}}),
        expected["output"]
    );
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
async fn dispose_waits_for_startup_archive_after_teardown_fails() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let session_dir = JsString::from(temp.path().join("sessions").to_str().unwrap());
    let control_db = JsString::from(temp.path().join("control.db").to_str().unwrap());
    let mut session_manager = SessionManager::create(&cwd, Some(&session_dir), None).unwrap();
    session_manager
        .set_metadata_control_db_path(Some(&control_db), SetMetadataControlDbPathOptions::default())
        .unwrap();
    let auth_storage = AuthStorage::in_memory(std::iter::empty::<(String, JsValue)>());
    let model_registry = ModelRegistry::in_memory(auth_storage.clone()).unwrap();
    let settings_manager = Arc::new(Mutex::new(SettingsManager::in_memory(
        Default::default(),
        SettingsManagerCreateOptions::default(),
    )));
    let resource_loader: Arc<dyn pi_coding_agent::core::resource_loader::ResourceLoader> =
        Arc::new(StaticResourceLoader::default());
    let session = AgentSession::new(AgentSessionConfig {
        agent: Agent::new(AgentOptions::default()).unwrap(),
        session_manager: Arc::new(Mutex::new(session_manager.clone())),
        settings_manager: Arc::clone(&settings_manager),
        cwd: cwd.clone(),
        scoped_models: Vec::new(),
        resource_loader: Arc::clone(&resource_loader),
        model_registry: model_registry.clone(),
        initial_active_tool_names: Some(Vec::new()),
        allowed_tool_names: None,
        excluded_tool_names: None,
        permission_prompt_tool: None,
        agent_dir: Some(cwd.clone()),
        control_db_path: Some(control_db.clone()),
        base_tools: Vec::<Arc<dyn AgentTool>>::new(),
        custom_tools: Vec::<ToolDefinition>::new(),
        custom_tool_definitions: Vec::new(),
        multi_agent_runtime_role: None,
        multi_agent_execution_capability: None,
        thinking_phase_timeout_ms: None,
        no_supervisor: Some(false),
        supervisor_decision_requester: None,
        multi_agent_store: None,
        multi_agent_agent_id: None,
        multi_agent_parent_session_id: None,
        multi_agent_requires_agent_id: false,
        disable_runtime_coordination_inbound: true,
        on_shared_channel_message_delivered: None,
        extension_runner_ref: None,
        session_start_event: None,
    })
    .unwrap();
    let services = AgentSessionServices {
        cwd: cwd.clone(),
        agent_dir: cwd.clone(),
        auth_storage,
        model_registry,
        settings_manager,
        resource_loader,
        diagnostics: Vec::new(),
    };
    let held_connection = Arc::new(Mutex::new(None));
    let factory_lock = Arc::clone(&held_connection);
    let factory_session = session.clone();
    let factory_services = services.clone();
    let factory = archive_holding_runtime_factory(factory_lock, factory_session, factory_services);
    let runtime = create_agent_session_runtime(factory, &cwd, &cwd, session_manager, None, None)
        .await
        .unwrap();
    runtime.set_before_session_invalidate(Some(Arc::new(|| {
        Err(pi_ai::request::CallbackError::new("fixture teardown failure"))
    })));

    let disposal = runtime.dispose();
    tokio::pin!(disposal);
    let early_result = tokio::time::timeout(std::time::Duration::from_millis(100), &mut disposal).await;
    drop(held_connection.lock().unwrap().take().expect("archive lock is held"));
    let completed_before_release = early_result.is_ok();
    let result = match early_result {
        Ok(result) => result,
        Err(_) => tokio::time::timeout(std::time::Duration::from_secs(5), &mut disposal)
            .await
            .expect("disposal must finish after the archive can read the database"),
    };
    assert!(
        !completed_before_release,
        "dispose must wait for the startup archive even after teardown fails"
    );
    assert_eq!(
        encode_node_utf8(&result.unwrap_err().message),
        "fixture teardown failure"
    );
}

fn archive_holding_runtime_factory(
    factory_lock: Arc<Mutex<Option<rusqlite::Connection>>>,
    factory_session: AgentSession,
    factory_services: AgentSessionServices,
) -> CreateAgentSessionRuntimeFactory {
    Arc::new(move |request| {
        let db_path = request
            .session_manager
            .get_metadata_control_db_path()
            .expect("runtime has a control database")
            .clone();
        let connection = rusqlite::Connection::open(encode_node_utf8(&db_path)).unwrap();
        connection.execute_batch("PRAGMA journal_mode = DELETE;").unwrap();
        let journal_mode: String = connection
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal_mode, "delete");
        connection.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        *factory_lock.lock().unwrap() = Some(connection);
        let session = factory_session.clone();
        let services = factory_services.clone();
        Box::pin(async move {
            Ok(CreateAgentSessionRuntimeResult {
                session,
                services,
                diagnostics: Vec::new(),
                model_fallback_message: None,
            })
        })
    })
}

#[tokio::test]
async fn dispose_emits_session_shutdown_quit_before_invalidating_the_session() {
    let harness = build_harness(false, false).await;
    let invalidated = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&invalidated);
    harness.runtime.set_before_session_invalidate(Some(Arc::new(move || {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    })));

    harness.runtime.dispose().await.expect("runtime disposal succeeds");

    let logs = harness.logs.lock().unwrap().clone();
    assert!(logs.contains(&"shutdown:quit".to_owned()), "logs: {logs:?}");
    assert!(harness.shutdown_close_transcript_received.load(Ordering::SeqCst));
    assert!(invalidated.load(Ordering::SeqCst));
}

#[tokio::test]
async fn close_transcript_stops_inbound_work_and_session_persistence() {
    let harness = build_harness(false, false).await;
    let session = harness.runtime.session();
    session
        .session_manager()
        .persist_for_recovery()
        .expect("persist session");
    let session_file = session
        .session_manager()
        .get_session_file()
        .expect("session file")
        .to_utf8()
        .expect("UTF-8 session path");

    assert!(!session.runtime_coordination_inbound_disabled());
    assert!(session.session_manager().is_persisted());
    session.close_transcript().await;

    assert!(session.runtime_coordination_inbound_disabled());
    assert!(!session.session_manager().is_persisted());
    assert!(std::path::Path::new(&session_file).exists());
}

#[cfg(unix)]
#[tokio::test]
async fn import_through_a_symlinked_session_dir_preserves_the_source_file() {
    let harness = build_harness(false, false).await;
    let source = tempfile::tempdir().expect("source dir");
    let source_cwd = source.path().display().to_string();
    let source_sessions = source.path().join("sessions");
    std::fs::create_dir_all(&source_sessions).expect("source sessions");
    let mut source_manager = SessionManager::create(
        &JsString::from(&source_cwd),
        Some(&JsString::from(&source_sessions.display().to_string())),
        None,
    )
    .expect("source manager");
    source_manager
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text(JsString::from("symlinked import")),
            input_source: None,
            provider_native: None,
            timestamp: 1_700_000_000_001.0,
        }))
        .expect("append");
    source_manager.persist_for_recovery().expect("persist");
    let source_file = source_manager.get_session_file().expect("source file").to_owned();

    let session_dir = harness.runtime.session().session_manager().get_session_dir().to_owned();
    std::fs::remove_dir_all(encode_node_utf8(&session_dir)).expect("remove harness session dir");
    std::os::unix::fs::symlink(&source_sessions, encode_node_utf8(&session_dir)).expect("symlink session dir");

    let result = harness
        .runtime
        .import_from_jsonl(&source_file, Some(&JsString::from(&source_cwd)))
        .await
        .expect("import");
    assert!(!result.cancelled);
    let content = std::fs::read_to_string(encode_node_utf8(&source_file)).expect("source file readable");
    assert!(content.contains("symlinked import"), "content: {content}");
}

#[tokio::test]
async fn late_tools_refresh_the_real_session_without_reactivating_disabled_tools() {
    use pi_coding_agent::core::agent_session::ExtensionBindings;
    use pi_coding_agent::core::extensions::{SessionStartEvent, SessionStartReason};
    let harness = build_harness_with_dynamic_tools(false, false, true).await;
    let session = harness.runtime.session();
    session
        .bind_extensions(ExtensionBindings::default())
        .await
        .expect("bind extensions");
    let runner = session.extension_runner();
    runner
        .emit(&mut ExtensionEvent::SessionStart(SessionStartEvent {
            reason: SessionStartReason::Startup,
            previous_session_file: None,
        }))
        .await;
    assert!(session.get_all_tools().iter().any(|tool| tool.name == "echo_session"));
    assert!(session.get_active_tool_names().contains(&"echo_session".into()));
    let add = runner.get_prompt_command("add-echo-tool").unwrap();
    (add.handler)("NEW_TOOL".into(), runner.create_command_context())
        .await
        .unwrap();
    assert!(session.get_all_tools().iter().any(|tool| tool.name == "new_tool"));
    let tool = session
        .agent()
        .tools()
        .into_iter()
        .find(|tool| tool.name() == "new_tool")
        .unwrap();
    let result = tool
        .execute(
            "call-late".into(),
            JsValue::from(json!({"message":"from session"})),
            None,
            Arc::new(|_| Ok(())),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        json!({"content":[{"type":"text","text":"[new_tool] from session"}],"details":{"tool":"new_tool","prefix":"[new_tool] "}})
    );
    let register = runner.get_prompt_command("register-hello").unwrap();
    (register.handler)(JsString::default(), runner.create_command_context())
        .await
        .unwrap();
    assert!(session.get_active_tool_names().contains(&"hello".into()));
    session
        .prompt("/late-session-command", PromptOptions::default())
        .await
        .unwrap();
    assert!(harness.logs.lock().unwrap().contains(&"late command executed".into()));
    session.set_active_tools_by_name(&[]).unwrap();
    (register.handler)(JsString::default(), runner.create_command_context())
        .await
        .unwrap();
    assert!(session.get_all_tools().iter().any(|tool| tool.name == "hello"));
    assert!(!session.get_active_tool_names().contains(&"hello".into()));
    (add.handler)("another_new".into(), runner.create_command_context())
        .await
        .unwrap();
    assert!(session.get_active_tool_names().contains(&"another_new".into()));
    assert!(!session.get_active_tool_names().contains(&"new_tool".into()));
}

use crate::shared_scripted_registry as scripted_registry;

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

/// TS `_buildRuntime({ includeAllExtensionTools: true })` at construction
/// (agent-session.ts:1028-1031, 5535-5538) activates every tool registered by a
/// loaded extension alongside the default built-ins.
#[tokio::test]
async fn construction_activates_tools_registered_at_extension_load() {
    use pi_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = temp.path().display().to_string();
    let extension_runtime = create_extension_runtime();
    let extension = load_extension(
        &extension_runtime,
        &cwd,
        &temp.path().join("hello.ts").display().to_string(),
        |api| hello_example::hello_extension(api).expect("register hello"),
    )
    .await;
    let result = create_agent_session(CreateAgentSessionOptions {
        no_supervisor: Some(true),
        cwd: Some(cwd.as_str().into()),
        agent_dir: Some(cwd.as_str().into()),
        model_registry: Some(ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap()),
        resource_loader: Some(Arc::new(StaticResourceLoader {
            extensions: Some(LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime: extension_runtime,
            }),
            ..StaticResourceLoader::default()
        })),
        ..Default::default()
    })
    .await
    .expect("session");
    let active = result.session.get_active_tool_names();
    assert!(active.contains(&"hello".into()), "{active:?}");
    assert!(active.contains(&"read".into()), "{active:?}");
}

/// Records the global settings text the manager persists.
struct RecordingSettingsStorage(Arc<Mutex<Option<String>>>);

impl pi_coding_agent::core::settings_manager::SettingsStorage for RecordingSettingsStorage {
    fn with_lock(
        &mut self,
        scope: pi_coding_agent::core::settings_manager::SettingsScope,
        apply: &mut dyn FnMut(Option<&str>) -> Option<String>,
    ) -> Result<(), pi_coding_agent::core::settings_manager::SettingsFailure> {
        if scope == pi_coding_agent::core::settings_manager::SettingsScope::Global {
            let mut stored = self.0.lock().unwrap();
            if let Some(next) = apply(stored.as_deref()) {
                *stored = Some(next);
            }
        }
        Ok(())
    }
}

/// Node keeps running until a queued settings write finishes, so a write queued before shutdown
/// reaches storage once runtime disposal returns (one-shot modes exit right after it).
#[tokio::test]
async fn dispose_settles_queued_settings_writes_before_returning() {
    let harness = build_harness(false, false).await;
    let stored = Arc::new(Mutex::new(None));
    let settings = harness.runtime.services().settings_manager;
    *settings.lock().unwrap() = SettingsManager::from_storage(
        Box::new(RecordingSettingsStorage(Arc::clone(&stored))),
        SettingsManagerCreateOptions::default(),
    );
    // A raw lock queues the write without scheduling the background drain.
    settings.lock().unwrap().set_theme(&"light".into());

    harness.runtime.dispose().await.unwrap();

    let stored = stored.lock().unwrap().clone().expect("global settings written");
    let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored["theme"], "light");
}
