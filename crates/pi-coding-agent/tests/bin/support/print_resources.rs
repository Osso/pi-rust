use pi_coding_agent::core::agent_session_runtime::AgentSessionRuntime;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use pi_ai::request::BoxFuture;
use pi_coding_agent::core::extensions::{
    ExtensionFactory, LoadExtensionsResult, create_extension_runtime, load_extension_from_factory,
};
use pi_coding_agent::core::resource_loader as resources;
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless, stringify_lossless};

static RELOAD_ARMED: OnceLock<Arc<AtomicBool>> = OnceLock::new();

static RELOAD_RUNTIME: OnceLock<AgentSessionRuntime> = OnceLock::new();

pub fn arm_reload(runtime: &AgentSessionRuntime) {
    if let Some(armed) = RELOAD_ARMED.get() {
        armed.store(true, Ordering::SeqCst);
        RELOAD_RUNTIME
            .set(runtime.clone())
            .unwrap_or_else(|_| panic!("one print runtime per fixture process"));
    }
}

/// Probe switches read from the `PI_HARNESS_PRINT_FIXTURE` configuration.
struct PrintFixtureFlags {
    rebind: bool,
    early_signal: Option<rustix::process::Signal>,
    pending_shutdown: bool,
    session_start_entries: bool,
    shutdown_entry: bool,
    local_command: bool,
    local_input: bool,
    trace_agent_starts: bool,
}

impl PrintFixtureFlags {
    fn parse(config: &JsValue) -> Self {
        let flag = |name: &str| config.get(name).and_then(JsValue::as_bool) == Some(true);
        Self {
            rebind: flag("rebindProbe"),
            early_signal: config
                .get("earlySignal")
                .and_then(JsValue::as_string)
                .map(parse_fixture_signal),
            pending_shutdown: flag("pendingShutdown"),
            session_start_entries: flag("sessionStartEntries"),
            shutdown_entry: flag("shutdownEntry"),
            local_command: flag("localCommand"),
            local_input: flag("localInput"),
            trace_agent_starts: flag("traceAgentStarts"),
        }
    }

    fn any_enabled(&self) -> bool {
        self.rebind
            || self.early_signal.is_some()
            || self.pending_shutdown
            || self.session_start_entries
            || self.shutdown_entry
            || self.local_command
            || self.local_input
            || self.trace_agent_starts
    }
}

fn parse_fixture_signal(signal: &JsString) -> rustix::process::Signal {
    match signal {
        signal if signal == "SIGINT" => rustix::process::Signal::INT,
        signal if signal == "SIGTERM" => rustix::process::Signal::TERM,
        signal if signal == "SIGHUP" => rustix::process::Signal::HUP,
        _ => panic!("unsupported fixture signal"),
    }
}

pub async fn resource_loader(cwd: &JsString) -> Arc<dyn resources::ResourceLoader> {
    let Some(encoded) = std::env::var("PI_HARNESS_PRINT_FIXTURE").ok() else {
        return resources::StaticResourceLoader::new();
    };
    let config = parse_lossless(&encoded).unwrap();
    let probe = config.get("reloadProbe");
    let flags = PrintFixtureFlags::parse(&config);
    if probe.is_none() && !flags.any_enabled() {
        return resources::StaticResourceLoader::new();
    }
    let reload_enabled = probe.is_some();
    let root = PathBuf::from(std::env::var("PI_HARNESS_PRINT_ROOT").unwrap());
    let lifecycle_root = root.clone();
    let message = probe
        .map(|probe| probe.get("message").unwrap().as_string().unwrap().clone())
        .unwrap_or_default();
    let command_root = root.clone();
    let fifo = probe
        .and_then(|probe| probe.get("fifo"))
        .and_then(pi_js_compat::js_json::JsValue::as_bool)
        .unwrap_or(false);
    let success = probe
        .and_then(|probe| probe.get("success"))
        .and_then(pi_js_compat::js_json::JsValue::as_bool)
        .unwrap_or(false);
    let factory: ExtensionFactory = Arc::new(move |api| {
        register_print_session_entries(api, &lifecycle_root, flags.session_start_entries, flags.shutdown_entry);
        register_print_local_probes(api, flags.local_command, flags.local_input);
        register_print_agent_and_shutdown_traces(api, &command_root, flags.trace_agent_starts, flags.pending_shutdown);
        register_print_rebind_and_signal_probe(api, flags.early_signal);
        register_print_reload_probe(api, &command_root, fifo, success);
        Box::pin(async { Ok(()) })
    });
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        factory,
        cwd,
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"<print-fixture>".into(),
    )
    .await
    .unwrap();
    let inner = resources::StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    };
    let armed = Arc::clone(RELOAD_ARMED.get_or_init(|| Arc::new(AtomicBool::new(false))));
    Arc::new(PrintResources {
        inner,
        root,
        message,
        armed,
        success,
        reload_enabled,
    })
}

fn register_print_session_entries(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    lifecycle_root: &std::path::Path,
    session_start_entries: bool,
    shutdown_entry: bool,
) {
    let lifecycle_root = lifecycle_root.to_path_buf();
    if session_start_entries {
        let append = api.clone();
        let trace_root = lifecycle_root.clone();
        api.on_session_start(
            move |event: pi_coding_agent::core::extensions::types::SessionStartEvent,
                  _context: pi_coding_agent::core::extensions::ExtensionContext| {
                let append = append.clone();
                let trace_root = trace_root.clone();
                Box::pin(async move {
                    let reason = match event.reason {
                        pi_coding_agent::core::extensions::types::SessionStartReason::Startup => "startup",
                        pi_coding_agent::core::extensions::types::SessionStartReason::Reload => "reload",
                        pi_coding_agent::core::extensions::types::SessionStartReason::New => "new",
                        pi_coding_agent::core::extensions::types::SessionStartReason::Resume => "resume",
                        pi_coding_agent::core::extensions::types::SessionStartReason::Fork => "fork",
                        pi_coding_agent::core::extensions::types::SessionStartReason::Restart => "restart",
                    };
                    let mut trace = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(trace_root.join("print-session-starts.jsonl"))
                        .unwrap();
                    writeln!(trace, "{reason}").unwrap();
                    append.append_entry(&"start-marker".into(), Some(JsValue::String(reason.into())))?;
                    Ok(None)
                })
                    as BoxFuture<'static, Result<Option<()>, pi_coding_agent::core::extensions::types::HandlerError>>
            },
        )
        .unwrap();
    }
    if shutdown_entry {
        let append = api.clone();
        let trace_root = lifecycle_root;
        api.on_session_shutdown(
            move |_event: pi_coding_agent::core::extensions::types::SessionShutdownEvent,
                  _context: pi_coding_agent::core::extensions::ExtensionContext| {
                let append = append.clone();
                let trace_root = trace_root.clone();
                Box::pin(async move {
                    let mut trace = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(trace_root.join("print-session-shutdown.jsonl"))
                        .unwrap();
                    writeln!(trace, "shutdown").unwrap();
                    append.append_entry(&"shutdown-marker".into(), Some(JsValue::String("shutdown".into())))?;
                    Ok(None)
                })
                    as BoxFuture<'static, Result<Option<()>, pi_coding_agent::core::extensions::types::HandlerError>>
            },
        )
        .unwrap();
    }
}

fn register_print_local_probes(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    local_command: bool,
    local_input: bool,
) {
    if local_command {
        api.register_command("local-only", None, None, Arc::new(|_, _| Box::pin(async { Ok(()) })))
            .unwrap();
    }
    if local_input {
        api.on_input(
            |event: pi_coding_agent::core::extensions::types::InputEvent,
             _context: pi_coding_agent::core::extensions::types::ExtensionContext| {
                Box::pin(async move {
                    if event.text == "ping" {
                        Ok(Some(
                            pi_coding_agent::core::extensions::types::InputEventResult::Handled,
                        ))
                    } else {
                        Ok(None)
                    }
                })
                    as BoxFuture<
                        'static,
                        Result<
                            Option<pi_coding_agent::core::extensions::types::InputEventResult>,
                            pi_coding_agent::core::extensions::types::HandlerError,
                        >,
                    >
            },
        )
        .unwrap();
    }
}

fn register_print_agent_and_shutdown_traces(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    command_root: &std::path::Path,
    trace_agent_starts: bool,
    pending_shutdown: bool,
) {
    if trace_agent_starts {
        let starts = command_root.join("print-agent-starts.jsonl");
        api.on_agent_start(
            move |_event: pi_coding_agent::core::extensions::types::AgentStartEvent,
                  _context: pi_coding_agent::core::extensions::ExtensionContext| {
                let starts = starts.clone();
                Box::pin(async move {
                    let mut file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(starts)
                        .unwrap();
                    writeln!(file, "started").unwrap();
                    Ok(None)
                })
                    as BoxFuture<'static, Result<Option<()>, pi_coding_agent::core::extensions::types::HandlerError>>
            },
        )
        .unwrap();
    }
    if pending_shutdown {
        let root = command_root.to_path_buf();
        api
            .on_session_shutdown(
                move |_,
                      _|
                      -> BoxFuture<
                    'static,
                    Result<Option<()>, pi_coding_agent::core::extensions::types::HandlerError>,
                > {
                    std::fs::write(root.join("print-shutdown-ready"), "ready").unwrap();
                    Box::pin(std::future::pending())
                },
            )
            .unwrap();
    }
}

fn register_print_rebind_and_signal_probe(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    early_signal: Option<rustix::process::Signal>,
) {
    api.register_command(
        "print-rebind-probe",
        None,
        None,
        Arc::new(|_, context| {
            Box::pin(async move {
                context.new_session(None).await?;
                Ok(())
            })
        }),
    )
    .unwrap();
    if let Some(signal) = early_signal {
        api
            .on_session_start(
                move |_,
                      _|
                      -> BoxFuture<
                    'static,
                    Result<Option<()>, pi_coding_agent::core::extensions::types::HandlerError>,
                > {
                    if !RELOAD_ARMED.get().unwrap().load(Ordering::SeqCst) {
                        return Box::pin(async { Ok(None) });
                    }
                    rustix::process::kill_process(
                        rustix::process::Pid::from_raw(std::process::id() as i32).unwrap(),
                        signal,
                    )
                    .unwrap();
                    Box::pin(std::future::pending())
                },
            )
            .unwrap();
    }
}

fn register_print_reload_probe(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    command_root: &std::path::Path,
    fifo: bool,
    success: bool,
) {
    let root = command_root.to_path_buf();
    api.register_command(
        "print-reload-probe",
        None,
        None,
        Arc::new(move |_args, context| {
            let root = root.clone();
            Box::pin(async move {
                let first = fifo.then(|| {
                    let runtime = RELOAD_RUNTIME.get().unwrap().clone();
                    tokio::spawn(async move { runtime.reload(None).await })
                });
                if fifo {
                    while !root.join("print-reload-ready.json").exists() {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                }
                let reload = context.reload().await;
                if let Some(first) = first {
                    assert!(first.await.unwrap().is_err());
                }
                let result = reload.and_then(|()| if success { context.is_idle().map(Some) } else { Ok(None) });
                let outcome = match result {
                    Ok(Some(idle)) => pi_js_compat::js_json!({"returned":true,"oldContextIdle":idle}),
                    Ok(None) => pi_js_compat::js_json!({"returned":true}),
                    Err(error) => pi_js_compat::js_json!({"rejected":super::serialize_rejection(pi_js_compat::callback_error::CallbackError::from(error).thrown_value())}),
                };
                std::fs::write(root.join("print-reload-outcome.json"), stringify_lossless(&outcome)).unwrap();
                Ok(())
            })
        }),
    )
    .unwrap();
}

struct PrintResources {
    inner: resources::StaticResourceLoader,
    root: PathBuf,
    message: JsString,
    armed: Arc<AtomicBool>,
    success: bool,
    reload_enabled: bool,
}

impl resources::ResourceLoader for PrintResources {
    fn get_extensions(&self) -> LoadExtensionsResult {
        self.inner.get_extensions()
    }
    fn get_skills(&self) -> resources::LoadedSkills {
        self.inner.get_skills()
    }
    fn get_prompts(&self) -> resources::LoadedPrompts {
        self.inner.get_prompts()
    }
    fn get_themes(&self) -> resources::LoadedThemes {
        self.inner.get_themes()
    }
    fn get_agents_files(&self) -> resources::LoadedAgentsFiles {
        self.inner.get_agents_files()
    }
    fn get_rules_files(&self) -> resources::LoadedRulesFiles {
        self.inner.get_rules_files()
    }
    fn get_rules_content(&self) -> Option<JsString> {
        self.inner.get_rules_content()
    }
    fn get_system_prompt(&self) -> Option<JsString> {
        self.inner.get_system_prompt()
    }
    fn get_append_system_prompt(&self) -> Vec<JsString> {
        self.inner.get_append_system_prompt()
    }
    fn extend_resources(&self, paths: resources::ResourceExtensionPaths) -> Result<(), JsString> {
        self.inner.extend_resources(paths)
    }
    fn reload(&self) -> BoxFuture<'_, Result<(), JsString>> {
        Box::pin(async move {
            if !self.reload_enabled || !self.armed.load(Ordering::SeqCst) {
                return Ok(());
            }
            let mut entries = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.root.join("print-reload-entries.jsonl"))
                .unwrap();
            writeln!(entries, "{{\"entered\":true}}").unwrap();
            let ready = pi_js_compat::js_json!({"pid":std::process::id()});
            std::fs::write(self.root.join("print-reload-ready.pending"), stringify_lossless(&ready)).unwrap();
            std::fs::rename(
                self.root.join("print-reload-ready.pending"),
                self.root.join("print-reload-ready.json"),
            )
            .unwrap();
            while !self.root.join("print-reload-release").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            if self.success {
                Ok(())
            } else {
                Err(self.message.clone())
            }
        })
    }
    fn reload_with_options(
        &self,
        _resolve: Option<resources::ResolveProjectTrust>,
    ) -> BoxFuture<'_, Result<(), JsString>> {
        self.reload()
    }
}
