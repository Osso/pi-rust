use super::*;

/// Creates the initial runtime from a factory and initial session target.
pub async fn create_agent_session_runtime(
    create_runtime: CreateAgentSessionRuntimeFactory,
    cwd: &JsString,
    agent_dir: &JsString,
    session_manager: SessionManager,
    no_supervisor: Option<bool>,
    session_start_event: Option<SessionStartEvent>,
) -> Result<AgentSessionRuntime, CallbackError> {
    if no_supervisor == Some(true) && session_manager.is_persisted() {
        return Err("Standalone worker requires an in-memory session".into());
    }
    assert_session_cwd_exists(&session_manager, cwd)?;
    let startup_archive = if no_supervisor != Some(true)
        && let Some(control_db_path) = session_manager.get_metadata_control_db_path()
    {
        crate::core::detached_job_cleanup::run_detached_job_artifact_cleanup(control_db_path, Some(agent_dir), None)?;
        Some(crate::core::session_archive_storage::run_idle_session_archive(
            control_db_path,
            agent_dir,
            session_manager.get_session_file(),
        ))
    } else {
        None
    };
    let result = create_runtime(CreateAgentSessionRuntimeOptions {
        project_trust_context: None,
        no_supervisor,
        cwd: cwd.to_owned(),
        agent_dir: agent_dir.to_owned(),
        session_manager,
        session_start_event,
    })
    .await?;
    let runtime = AgentSessionRuntime::new(
        result.session,
        result.services,
        create_runtime,
        result.diagnostics,
        result.model_fallback_message,
    );
    *lock(&runtime.inner.startup_archive) = startup_archive;
    Ok(runtime)
}

/// Convenience factory that creates services and a session for one cwd.
pub fn default_runtime_factory(options: DefaultRuntimeFactoryOptions) -> CreateAgentSessionRuntimeFactory {
    Arc::new(move |request| {
        let options = options.clone();
        Box::pin(async move {
            let services = create_agent_session_services(default_factory_services_options(
                &request,
                Arc::clone(&options.resource_loader),
            ))
            .await?;
            let result: CreateAgentSessionResult =
                create_agent_session_from_services(options.into_from_services_options(request, services.clone()))
                    .await?;
            Ok(CreateAgentSessionRuntimeResult {
                session: result.session,
                services,
                diagnostics: Vec::new(),
                model_fallback_message: result.model_fallback_message,
            })
        })
    })
}

fn default_factory_services_options(
    request: &CreateAgentSessionRuntimeOptions,
    resource_loader: Arc<dyn crate::core::resource_loader::ResourceLoader>,
) -> crate::core::agent_session_services::CreateAgentSessionServicesOptions {
    crate::core::agent_session_services::CreateAgentSessionServicesOptions {
        cwd: request.cwd.clone(),
        agent_dir: Some(request.agent_dir.clone()),
        settings_manager: None,
        model_registry: None,
        auth_storage: None,
        extension_flag_values: None,
        resource_loader_options: None,
        resource_loader: Some(resource_loader),
        resource_loader_reload_options: None,
    }
}

impl DefaultRuntimeFactoryOptions {
    fn into_from_services_options(
        self,
        request: CreateAgentSessionRuntimeOptions,
        services: AgentSessionServices,
    ) -> crate::core::agent_session_services::CreateAgentSessionFromServicesOptions {
        crate::core::agent_session_services::CreateAgentSessionFromServicesOptions {
            no_supervisor: request.no_supervisor,
            services,
            session_manager: request.session_manager,
            model: self.model,
            thinking_level: self.thinking_level,
            scoped_models: self.scoped_models,
            tools: self.tools,
            exclude_tools: self.exclude_tools,
            no_tools: self.no_tools,
            permission_prompt_tool: self.permission_prompt_tool,
            multi_agent_runtime_role: None,
            multi_agent_execution_capability: None,
            custom_tools: self.custom_tools,
            base_tools: self.base_tools,
            multi_agent_store: None,
            on_shared_channel_message_delivered: None,
            session_start_event: request.session_start_event,
            tool_session: false,
        }
    }
}

/// Options for [`default_runtime_factory`].
#[derive(Clone)]
pub struct DefaultRuntimeFactoryOptions {
    pub resource_loader: Arc<dyn crate::core::resource_loader::ResourceLoader>,
    pub model: Option<Model>,
    pub thinking_level: Option<pi_agent_core::harness::types::ThinkingLevel>,
    pub scoped_models: Vec<crate::core::model_resolver::ScopedModel>,
    pub tools: Option<Vec<String>>,
    pub exclude_tools: Option<Vec<String>>,
    pub no_tools: Option<crate::core::sdk::NoTools>,
    pub permission_prompt_tool: Option<String>,
    pub custom_tools: Vec<crate::core::agent_session::ToolDefinition>,
    pub base_tools: Vec<Arc<dyn pi_agent_core::agent::types::AgentTool>>,
}

pub(super) fn user_content_text(content: &pi_ai::types::UserContent) -> pi_js_compat::js_json::JsString {
    match content {
        pi_ai::types::UserContent::Text(text) => text.clone(),
        pi_ai::types::UserContent::Blocks(blocks) => pi_js_compat::js_json::JsString::join(
            blocks.iter().filter_map(|block| match block {
                pi_ai::types::UserContentBlock::Text(text) => Some(&text.text),
                pi_ai::types::UserContentBlock::Image(_) => None,
            }),
            "",
        ),
    }
}
