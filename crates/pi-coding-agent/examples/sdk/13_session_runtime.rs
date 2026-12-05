//! Replace the active session and rebind session-local subscriptions.
mod error;
mod resources;
use pi_coding_agent::core::{
    agent_session::{AgentSession, AgentSessionEvent, ExtensionBindings},
    agent_session_runtime::{
        AgentSessionRuntime, CreateAgentSessionFromServicesOptions, CreateAgentSessionRuntimeFactory,
        CreateAgentSessionRuntimeOptions, CreateAgentSessionRuntimeResult, CreateAgentSessionServicesOptions,
        create_agent_session_from_services, create_agent_session_runtime, create_agent_session_services,
    },
    sdk::CreateAgentSessionOptions,
    session_manager::{SessionManager, get_default_session_dir},
    settings_manager::SettingsManager,
};
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_fs::{InspectStyle, stylize};
use std::io::Write;
use std::sync::{Arc, Mutex};

type Subscription = (AgentSession, u64);

fn create_factory(options: CreateAgentSessionOptions) -> CreateAgentSessionRuntimeFactory {
    let runtime = options.model_registry;
    let model = options.model;
    let loader = options.resource_loader;
    let agent_dir = options.agent_dir;
    let settings = options
        .settings_manager
        .map(|s| s.lock().expect("settings mutex poisoned").get_global_settings());
    Arc::new(move |request: CreateAgentSessionRuntimeOptions| {
        let runtime = runtime.clone();
        let model = model.clone();
        let loader = loader.clone();
        let agent_dir = agent_dir.clone();
        let settings = settings.clone();
        Box::pin(async move {
            let services = create_agent_session_services(CreateAgentSessionServicesOptions {
                cwd: request.cwd,
                agent_dir,
                model_registry: runtime,
                settings_manager: settings.map(|s| SettingsManager::in_memory(s, Default::default())),
                auth_storage: None,
                extension_flag_values: None,
                resource_loader_options: None,
                resource_loader: loader,
                resource_loader_reload_options: None,
            })
            .await?;
            let diagnostics = services.diagnostics.clone();
            let result = create_agent_session_from_services(CreateAgentSessionFromServicesOptions {
                no_supervisor: options.no_supervisor,
                services: services.clone(),
                session_manager: request.session_manager,
                model,
                thinking_level: None,
                scoped_models: Vec::new(),
                tools: None,
                exclude_tools: None,
                no_tools: None,
                permission_prompt_tool: None,
                multi_agent_runtime_role: None,
                multi_agent_execution_capability: None,
                custom_tools: Vec::new(),
                base_tools: Vec::new(),
                multi_agent_store: None,
                on_shared_channel_message_delivered: None,
                session_start_event: request.session_start_event,
            })
            .await?;
            Ok(CreateAgentSessionRuntimeResult {
                session: result.session,
                services,
                diagnostics,
                model_fallback_message: result.model_fallback_message,
            })
        })
    })
}

pub async fn create_runtime(
    mut options: CreateAgentSessionOptions,
) -> Result<AgentSessionRuntime, pi_ai::request::CallbackError> {
    let paths = resources::options(&options)?;
    let manager = match options.session_manager.take() {
        Some(manager) => manager,
        None => {
            let dir = get_default_session_dir(&paths.cwd, Some(&paths.agent_dir))
                .map_err(pi_ai::request::CallbackError::from)?;
            SessionManager::create(&paths.cwd, Some(&dir), None).map_err(pi_ai::request::CallbackError::from)?
        }
    };
    create_agent_session_runtime(
        create_factory(options),
        &paths.cwd,
        &paths.agent_dir,
        manager,
        None,
        None,
    )
    .await
}

pub async fn bind_session<W: Write + Send + 'static>(
    runtime: &AgentSessionRuntime,
    previous: Option<Subscription>,
    output: Arc<Mutex<W>>,
    colors: bool,
) -> Result<Subscription, pi_ai::request::CallbackError> {
    if let Some((session, id)) = previous {
        session.unsubscribe(id);
    }
    let session = runtime.session().clone();
    session
        .bind_extensions(ExtensionBindings::default())
        .await
        .map_err(pi_ai::request::CallbackError::from)?;
    let id = session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::QueueUpdate(event) = event {
            let result = writeln!(
                output.lock().expect("output mutex poisoned"),
                "Queued: {}",
                encode_node_utf8(&stylize(
                    (event.steering.len() + event.follow_up.len()).to_string().as_str(),
                    InspectStyle::Number,
                    colors
                ))
            );
            if let Err(error) = result {
                // Frozen AgentSession._emit catches subscriber errors and reports on stderr.
                // V8 stack frames are excluded; retain the Error name/message and prefix.
                eprintln!("Session event listener error (queue_update): Error: {error}");
            }
        }
    }));
    Ok((session, id))
}

/// `console.log` prints a string argument raw and `undefined` with the inspect style.
fn display_session_file(file: Option<&JsString>, colors: bool) -> String {
    file.map_or_else(
        || encode_node_utf8(&stylize("undefined", InspectStyle::Undefined, colors)),
        encode_node_utf8,
    )
}

pub async fn run(
    options: CreateAgentSessionOptions,
    output: impl Write + Send + 'static,
    colors: bool,
) -> Result<Vec<Option<JsString>>, pi_ai::request::CallbackError> {
    let runtime = create_runtime(options).await?;
    let output = Arc::new(Mutex::new(output));
    let mut subscription = bind_session(&runtime, None, Arc::clone(&output), colors).await?;
    let original = subscription.0.session_file();
    writeln!(
        output.lock().expect("output mutex poisoned"),
        "Initial session: {}",
        display_session_file(original.as_ref(), colors)
    )
    .map_err(|e| JsString::from(e.to_string()))?;
    let mut files = vec![original.clone()];
    runtime.new_session(Default::default()).await?;
    subscription = bind_session(&runtime, Some(subscription), Arc::clone(&output), colors).await?;
    files.push(subscription.0.session_file());
    writeln!(
        output.lock().expect("output mutex poisoned"),
        "After newSession(): {}",
        display_session_file(files[1].as_ref(), colors)
    )
    .map_err(|e| JsString::from(e.to_string()))?;
    if let Some(original) = original {
        runtime.switch_session(&original, Default::default()).await?;
        subscription = bind_session(&runtime, Some(subscription), Arc::clone(&output), colors).await?;
        files.push(subscription.0.session_file());
        writeln!(
            output.lock().expect("output mutex poisoned"),
            "After switchSession(): {}",
            display_session_file(files[2].as_ref(), colors)
        )
        .map_err(|e| JsString::from(e.to_string()))?;
    }
    subscription.0.unsubscribe(subscription.1);
    runtime.dispose().await.expect("runtime disposal succeeds");
    Ok(files)
}
#[tokio::main(flavor = "current_thread")]
pub async fn main() -> Result<(), error::ExampleError> {
    run(
        CreateAgentSessionOptions::default(),
        std::io::stdout(),
        pi_js_compat::node_tty::stdout_should_colorize(),
    )
    .await
    .map(|_| ())
    .map_err(error::ExampleError::new)
}
