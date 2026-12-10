use super::env_probe;
use super::*;

#[test]
fn headless_start_reports_ready_and_waits_for_parent_release_before_session_start() {
    let temp = tempfile::tempdir().unwrap();
    let release = temp.path().join("release");
    let child_path = release.clone();
    let worker = std::thread::spawn(move || {
        env_probe::run_probe(
            "headless_lifecycle::release_handshake_child",
            &[("PI_HEADLESS_SESSION_START_RELEASE_PATH", child_path.into_os_string())],
        )
    });
    let ready = release.with_extension("ready");
    let started = release.with_extension("started");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !ready.exists() && !started.exists() && !worker.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let before_release = (ready.exists(), started.exists());
    std::fs::write(&release, b"release").unwrap();
    worker.join().unwrap();
    assert_eq!(
        before_release,
        (true, false),
        "ready acknowledgement must precede session startup and parent release"
    );
    assert_eq!(std::fs::read(ready).unwrap(), b"ready");
    assert_eq!(std::fs::read(started).unwrap(), b"started");
}

#[tokio::test]
#[ignore = "subprocess probe executed by the handshake test"]
async fn release_handshake_child() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_coding_agent::core::extensions::types::{ExtensionContext, SessionStartEvent};
    use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};
    let release = std::path::PathBuf::from(std::env::var_os("PI_HEADLESS_SESSION_START_RELEASE_PATH").unwrap());
    let started = release.with_extension("started");
    let factory: ExtensionFactory = Arc::new(move |api| {
        let started = started.clone();
        api.on_session_start(move |_event: SessionStartEvent, _ctx: ExtensionContext| {
            std::fs::write(&started, b"started").unwrap();
            Box::pin(async { Ok(None) }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    fixture
        .session
        .bind_extensions(ExtensionBindings::default())
        .await
        .unwrap();
    fixture.session.dispose();
}

#[test]
fn headless_auto_detach_uses_the_configured_delay() {
    env_probe::run_probe(
        "headless_lifecycle::auto_detach_child",
        &[("PI_HEADLESS_TOOL_AUTO_DETACH_MS", " 2e1 ".into())],
    );
}

#[tokio::test]
#[ignore = "subprocess probe executed by the auto-detach test"]
async fn auto_detach_child() {
    if !env_probe::in_probe() {
        return;
    }
    let fixture = fixture().await;
    let registry = fixture
        .session
        .extension_runner()
        .create_context()
        .tool_detach_registry()
        .unwrap()
        .unwrap();
    let detached = Arc::new(AtomicBool::new(false));
    let subscription = registry.register(Arc::new(RecordingDetachHandle {
        detached: Arc::clone(&detached),
        accepts: true,
    }));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !detached.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let observed = detached.load(Ordering::SeqCst);
    drop(subscription);
    fixture.session.dispose();
    assert!(
        observed,
        "configured 20ms auto-detach must not use the default 600000ms delay"
    );
}

#[test]
fn headless_auto_detach_rejects_fractional_delay_with_frozen_error() {
    env_probe::run_probe(
        "headless_lifecycle::invalid_auto_detach_child",
        &[("PI_HEADLESS_TOOL_AUTO_DETACH_MS", "1.5".into())],
    );
}

#[tokio::test]
#[ignore = "subprocess probe executed by the invalid-delay test"]
async fn invalid_auto_detach_child() {
    if !env_probe::in_probe() {
        return;
    }
    let temp_dir = tempfile::tempdir().expect("temporary directory");
    let cwd_path = temp_dir.path().join("repo");
    std::fs::create_dir_all(&cwd_path).expect("create working directory");
    let cwd = pi_js_compat::js_json::JsString::from(cwd_path.display().to_string());
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        models: Some(vec![faux_model()]),
        ..Default::default()
    });
    let registry = model_registry(&faux).await;
    let model = faux.get_model(None).expect("faux model");
    let agent = Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            model: Some(model),
            system_prompt: Some(pi_js_compat::js_json::JsString::default()),
            thinking_level: Some(ThinkingLevel::Off),
            tools: Some(Vec::new()),
            messages: None,
        }),
        stream_fn: Some(stream_fn(&faux)),
        ..Default::default()
    })
    .expect("agent");
    let session_manager = SessionManager::in_memory(Some(&cwd), None).expect("session manager");
    let settings_manager = SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default());
    let control_db_path =
        pi_js_compat::js_json::JsString::from(temp_dir.path().join("control.sqlite").display().to_string());
    let config = AgentSessionConfig {
        no_supervisor: None,
        agent,
        session_manager: Arc::new(std::sync::Mutex::new(session_manager)),
        settings_manager: Arc::new(std::sync::Mutex::new(settings_manager)),
        cwd: cwd.clone(),
        scoped_models: Vec::new(),
        resource_loader: Arc::new(pi_coding_agent::core::resource_loader::StaticResourceLoader::default()),
        model_registry: registry,
        initial_active_tool_names: None,
        allowed_tool_names: None,
        excluded_tool_names: None,
        permission_prompt_tool: None,
        agent_dir: Some(cwd),
        control_db_path: Some(control_db_path),
        base_tools: Vec::new(),
        custom_tools: Vec::new(),
        custom_tool_definitions: Vec::new(),
        multi_agent_runtime_role: None,
        multi_agent_execution_capability: None,
        thinking_phase_timeout_ms: None,
        supervisor_decision_requester: None,
        multi_agent_store: None,
        multi_agent_agent_id: None,
        multi_agent_parent_session_id: None,
        multi_agent_requires_agent_id: false,
        disable_runtime_coordination_inbound: false,
        keep_runtime_liveness: false,
        on_shared_channel_message_delivered: None,
        extension_runner_ref: None,
        session_start_event: None,
    };
    let error = match AgentSession::new(config) {
        Ok(session) => {
            session.dispose();
            panic!("fractional delay must reject session creation");
        }
        Err(error) => error,
    };
    assert_eq!(
        pi_js_compat::js_json::encode_node_utf8(error.message()),
        "PI_HEADLESS_TOOL_AUTO_DETACH_MS must be a positive integer: 1.5"
    );
}
