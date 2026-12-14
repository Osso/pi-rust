use super::*;

pub(super) async fn review_and_apply_tool_input(
    event: &mut ToolCallEvent,
    runner: &ExtensionRunner,
    args: &Arc<Mutex<JsValue>>,
) -> Result<Option<ApprovalReviewerResult>, HandlerError> {
    let result = runner.emit_approval_reviewers(event).await?;
    if let Some(ApprovalReviewerResult::Allow { updated_input: Some(_) }) = &result {
        write_back_tool_input(args, &event.input);
    }
    Ok(result)
}

pub(super) fn write_back_tool_input(args: &Arc<Mutex<JsValue>>, input: &JsObject) {
    *args.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = JsValue::Object(input.clone());
}

pub(super) fn is_permission_prompt_protocol_tool(name: &str, parameters: &Value) -> bool {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let pattern =
        PATTERN.get_or_init(|| regex::Regex::new(r"^mcp__[^_]+(?:_[^_]+)*__[^_]+(?:_[^_]+)*$").expect("valid pattern"));
    if !pattern.is_match(name) {
        return false;
    }
    let Some(tool_name) = name.split("__").nth(2) else {
        return false;
    };
    if tool_name != "approval_prompt" {
        return false;
    }
    let Some(properties) = parameters.get("properties").and_then(Value::as_object) else {
        return false;
    };
    ["tool_name", "input", "tool_use_id", "cwd"]
        .iter()
        .all(|field| properties.contains_key(*field))
}
/// `ExtensionBindings` passed to [`AgentSession::bind_extensions`].
#[derive(Default)]
pub struct ExtensionBindings {
    pub ui_context: Option<Arc<dyn ExtensionUiContext>>,
    pub footer_data: Option<Arc<FooterDataProvider>>,
    pub mode: Option<ExtensionMode>,
    pub control_db_path: Option<JsString>,
    pub worker_rpc: Option<WorkerRpc>,
    pub command_context_actions: Option<ExtensionCommandContextActions>,
    pub abort_handler: Option<Arc<dyn Fn() + Send + Sync>>,
    pub shutdown_handler: Option<Arc<dyn Fn() + Send + Sync>>,
    pub on_error: Option<ExtensionErrorListener>,
}

/// An extension user-message send awaiting execution on a replacement session.
pub type ReplacementUserMessage = BoxFuture<'static, Result<(), AgentSessionError>>;

impl AgentSession {
    pub(super) fn create_command_context(&self) -> ExtensionCommandContext {
        self.extension_runner().create_command_context()
    }

    /// `_createCommandContext`: `model` and `effort` commands from a main
    /// session act on the selected child session when one is being viewed.
    pub(super) fn create_command_context_for(&self, command_name: &JsString) -> ExtensionCommandContext {
        let context = self.create_command_context();
        if self.inner.multi_agent_agent_id.is_some() || (command_name != "model" && command_name != "effort") {
            return context;
        }
        let resolver = lock(&self.inner.session_mutation_target_resolver).clone();
        let Some(resolver) = resolver else {
            return context;
        };
        ExtensionCommandContext {
            context: context.context.with_viewed_session_mutation_target(resolver),
        }
    }

    pub(in crate::core) fn create_replaced_session_context(
        &self,
        deferred: Option<tokio::sync::mpsc::UnboundedSender<ReplacementUserMessage>>,
    ) -> crate::core::extensions::types::ReplacedSessionContext {
        let command = self.extension_runner().create_command_context();
        let send_session = self.clone();
        let send_message: crate::core::extensions::types::ReplacedSendMessageCallback =
            Arc::new(move |message, options| {
                let session = send_session.clone();
                Box::pin(async move { send_custom_message_from_extension(&session, message, options.as_ref()) })
            });
        let send_user_session = self.clone();
        let send_user_message: crate::core::extensions::types::ReplacedSendUserMessageCallback =
            Arc::new(move |content, options| {
                let session = send_user_session.clone();
                let deferred = deferred.clone();
                Box::pin(async move {
                    if let Some(deferred) = deferred {
                        let send = extension_user_message_future(&session, content, options.as_ref());
                        deferred
                            .send(send)
                            .map_err(|_| HandlerError::new("Replacement prompt receiver closed"))
                    } else {
                        send_user_message_from_extension(&session, content, options.as_ref())
                    }
                })
            });
        crate::core::extensions::types::ReplacedSessionContext {
            command,
            send_message,
            send_user_message,
        }
    }

    pub(super) fn slash_commands(&self) -> Vec<SlashCommandInfo> {
        let runner = self.extension_runner();
        let mut commands: Vec<SlashCommandInfo> = runner
            .get_registered_commands()
            .into_iter()
            .map(|command| SlashCommandInfo {
                name: command.invocation_name,
                description: command.description,
                source: crate::core::slash_commands::SlashCommandSource::Extension,
                source_info: command.source_info,
            })
            .collect();
        for template in self.prompt_templates() {
            commands.push(SlashCommandInfo {
                name: template.name,
                description: Some(template.description),
                source: crate::core::slash_commands::SlashCommandSource::Prompt,
                source_info: template.source_info,
            });
        }
        for skill in self.inner.resource_loader.get_skills().skills {
            commands.push(SlashCommandInfo {
                name: JsString::from("skill:") + skill.name,
                description: Some(skill.description),
                source: crate::core::slash_commands::SlashCommandSource::Skill,
                source_info: skill.source_info,
            });
        }
        commands
    }
}
