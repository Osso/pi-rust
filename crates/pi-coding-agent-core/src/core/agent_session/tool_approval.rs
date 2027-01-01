use super::*;
use crate::core::remote_host::remote_host_target;

#[cfg(test)]
mod tests;

const RESTORED_REMOTE_CALL_REASON: &str =
    "Remote execution outcome is unknown. The call was not repeated. Check the remote result before retrying.";

fn is_standalone_call(context: &BeforeToolCallContext) -> bool {
    // A restored assistant message contains only the calls without saved results.
    let partly_saved = context.restored && matches!(context.context.messages.last(), Some(AgentMessage::ToolResult(_)));
    !partly_saved && assistant_tool_calls(&context.assistant_message).len() == 1
}

fn block_restored_remote_call(context: &BeforeToolCallContext) -> Option<BeforeToolCallResult> {
    let name = context.tool_call.name.as_str();
    if !context.restored || !matches!(name, "pyrun_eval" | "bash") {
        return None;
    }
    let args = context.args_snapshot();
    let host = args.get("host").filter(|host| !host.is_null());
    remote_host_target(host, name).ok().flatten()?;
    Some(BeforeToolCallResult {
        block: Some(true),
        reason: Some(RESTORED_REMOTE_CALL_REASON.into()),
    })
}

/// Tool-call rejection for a `host=` call from a `networkAccess: "disabled"` session.
pub const NETWORK_DISABLED_HOST_CALL_REASON: &str =
    "Network access is disabled for this session; host= calls are not allowed";

impl AgentSession {
    /// A network-disabled session cannot forward tool calls to another host. `spawn_agent` is
    /// exempt here because its own validation rejects `host=` with a specific message.
    fn block_remote_call_without_network(&self, context: &BeforeToolCallContext) -> Option<BeforeToolCallResult> {
        if context.tool_call.name == "spawn_agent" || !lock(&self.inner.settings_manager).is_session_network_disabled()
        {
            return None;
        }
        let args = context.args_snapshot();
        args.get("host").filter(|host| !host.is_null())?;
        Some(BeforeToolCallResult {
            block: Some(true),
            reason: Some(NETWORK_DISABLED_HOST_CALL_REASON.into()),
        })
    }

    /// A child agent can send its report and end its turn in one response.
    fn child_sends_then_ends_turn(&self, message: &AssistantMessage) -> bool {
        self.inner.multi_agent_agent_id.is_some() && sends_then_ends_turn(&assistant_tool_calls(message))
    }

    /// The model must still see a message that was not sent.
    fn ends_child_turn_after_sent_messages(&self, context: &BeforeToolCallContext) -> bool {
        if context.restored || !self.child_sends_then_ends_turn(&context.assistant_message) {
            return false;
        }
        let messages = self.messages();
        assistant_tool_calls(&context.assistant_message)
            .iter()
            .filter(|call| is_message_send(call))
            .all(|call| {
                messages.iter().rev().any(|message| {
                    matches!(message, AgentMessage::ToolResult(result) if result.tool_call_id == call.id && !result.is_error)
                })
            })
    }

    pub(super) async fn before_tool_call(
        &self,
        context: BeforeToolCallContext,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        self.clear_thinking_phase_deadline();
        if context.tool_call.name == "end_turn"
            && !is_standalone_call(&context)
            && !self.ends_child_turn_after_sent_messages(&context)
        {
            return Ok(Some(BeforeToolCallResult {
                block: Some(true),
                reason: Some("Turn still active. Check the other tool results. Call end_turn alone when ready.".into()),
            }));
        }
        if let Some(blocked) = block_restored_remote_call(&context) {
            return Ok(Some(blocked));
        }
        let result = self.resolve_tool_approval(&context).await?;
        if result.as_ref().is_some_and(|result| result.block == Some(true)) {
            return Ok(result);
        }
        // Approval handlers can rewrite the validated arguments.
        if let Some(blocked) = block_restored_remote_call(&context) {
            return Ok(Some(blocked));
        }
        if let Err(error) = self.start_compaction_before_blocking_question(&context).await {
            eprintln!("Failed to prepare compaction before the blocking question: {error}");
        }
        Ok(result)
    }

    async fn resolve_tool_approval(
        &self,
        context: &BeforeToolCallContext,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        use crate::core::permissions::orchestrator::{ApprovalOrchestratorOptions, orchestrate_tool_approval};

        if self.inner.no_supervisor
            && crate::core::tool_capabilities::STANDALONE_DISABLED_TOOL_NAMES.contains(&context.tool_call.name.as_str())
        {
            return Ok(Some(BeforeToolCallResult {
                block: Some(true),
                reason: Some(js_format!(
                    "Tool {} is unavailable in standalone worker mode",
                    context.tool_call.name
                )),
            }));
        }
        if let Some(blocked) = self.block_remote_call_without_network(context) {
            return Ok(Some(blocked));
        }
        let runner = self.extension_runner();
        let mut event = ToolCallEvent {
            tool_name: crate::core::extensions::types::ToolName::parse(&context.tool_call.name),
            tool_call_id: context.tool_call.id.clone(),
            bypass_permissions: crate::core::permissions::presets::approval_preset_to_bypass_permissions(
                lock(&self.inner.settings_manager).get_approval_preset(),
            ),
            input: context.args_snapshot().as_object().cloned().unwrap_or_default(),
        };
        if runner.has_tool_gates() {
            if let Some(result) = runner
                .emit_tool_gates(&mut event)
                .await
                .map_err(handler_error_to_agent_error)?
            {
                write_back_tool_input(&context.args, &event.input);
                return Ok(Some(tool_call_result_to_before(result)));
            }
            write_back_tool_input(&context.args, &event.input);
        }
        if let Some(result) = runner
            .emit_tool_approval_authority(&mut event)
            .await
            .map_err(handler_error_to_agent_error)?
        {
            write_back_tool_input(&context.args, &event.input);
            return Ok(Some(tool_call_result_to_before(result)));
        }

        let approval_required = self
            .find_tool_definition(&context.tool_call.name)
            .is_none_or(|entry| entry.definition.approval_required);
        let policy = lock(&self.inner.settings_manager).get_approval_policy();
        if policy == ApprovalPolicy::AutoApprove
            && let Some(result) = self
                .review_auto_approved_tool_call(&mut event, &runner, approval_required, &context.args)
                .await
                .map_err(handler_error_to_agent_error)?
        {
            return Ok(Some(tool_call_result_to_before(result)));
        }

        let current_user_request = find_last_user_text(&context.context.messages);
        let result = orchestrate_tool_approval(&ApprovalOrchestratorOptions {
            policy,
            approval_required,
            hook_reviewer: self.create_tool_approval_hook_reviewer(&event, &runner, Arc::clone(&context.args)),
            reviewer: self.create_tool_approval_human_reviewer(&event, &runner, None, false),
            llm_reviewer: self.create_tool_approval_llm_reviewer(&event, current_user_request),
        })
        .await
        .map_err(handler_error_to_agent_error)?;
        Ok(result.map(tool_call_result_to_before))
    }

    pub(super) async fn review_auto_approved_tool_call(
        &self,
        event: &mut ToolCallEvent,
        runner: &ExtensionRunner,
        approval_required: bool,
        args: &Arc<Mutex<JsValue>>,
    ) -> Result<Option<ToolCallEventResult>, HandlerError> {
        if !approval_required || !runner.has_approval_reviewers() {
            return Ok(None);
        }
        match review_and_apply_tool_input(event, runner, args).await? {
            Some(ApprovalReviewerResult::Deny { reason }) => Ok(Some(ToolCallEventResult {
                block: Some(true),
                input: None,
                reason: Some(reason),
                terminate: None,
            })),
            _ => Ok(None),
        }
    }

    pub(super) fn resolve_permission_prompt_tool(&self) -> Option<String> {
        if let Some(tool) = &self.inner.permission_prompt_tool {
            return Some(tool.clone());
        }
        let discovered: Vec<String> = lock(&self.inner.tool_registry)
            .iter()
            .filter(|(name, tool)| is_permission_prompt_protocol_tool(name, tool.parameters()))
            .map(|(name, _)| name.clone())
            .collect();
        (discovered.len() == 1).then(|| discovered[0].clone())
    }

    pub(super) fn create_tool_approval_hook_reviewer(
        &self,
        event: &ToolCallEvent,
        runner: &ExtensionRunner,
        args: Arc<Mutex<JsValue>>,
    ) -> Option<crate::core::permissions::orchestrator::ApprovalReviewer> {
        let permission_prompt_tool = self.resolve_permission_prompt_tool();
        if !runner.has_approval_reviewers() && permission_prompt_tool.is_none() && !runner.has_handlers("tool_call") {
            return None;
        }
        let session = self.clone();
        let runner = runner.clone();
        let event = event.clone();
        Some(Arc::new(move || {
            let session = session.clone();
            let runner = runner.clone();
            let mut event = event.clone();
            let args = Arc::clone(&args);
            let permission_prompt_tool = permission_prompt_tool.clone();
            Box::pin(async move {
                if let Some(result) = session
                    .review_registered_approval_reviewers(&mut event, &runner, &args)
                    .await?
                {
                    return Ok(Some(result));
                }
                let tool_inner = Arc::downgrade(&session.inner);
                let call_tool: crate::core::permissions::mcp_permission_prompt::PermissionPromptCaller =
                    Arc::new(move |tool_name, input| {
                        let tool_inner = tool_inner.clone();
                        Box::pin(async move {
                            let Some(inner) = tool_inner.upgrade() else {
                                return Err(JsString::from("Session is disposed"));
                            };
                            let tool = lock(&inner.tool_registry).get(tool_name).cloned().ok_or_else(|| {
                                JsString::from(format!("Permission prompt tool not found: {tool_name}"))
                            })?;
                            let tool_use_id = input.tool_use_id.clone();
                            let params = pi_js_compat::js_json::to_value(&input)
                                .map_err(|error| JsString::from(error.to_string()))?;
                            let result = tool
                                .execute(
                                    format!("permission-prompt:{tool_use_id}"),
                                    params,
                                    None,
                                    Arc::new(|_| Ok(())),
                                    None,
                                )
                                .await
                                .map_err(|error| error.message)?;
                            pi_js_compat::js_json::to_value(&result).map_err(|error| JsString::from(error.to_string()))
                        })
                    });
                let cwd = session.inner.cwd.clone();
                let handler = crate::core::permissions::mcp_permission_prompt::create_permission_prompt_handler(
                    crate::core::permissions::mcp_permission_prompt::PermissionPromptHandlerOptions {
                        permission_prompt_tool,
                        cwd,
                        call_tool,
                        desktop_notifier: Some(Arc::new(crate::core::desktop_notification::SystemDesktopNotifier)),
                        rule_store: Some(Arc::clone(&session.inner.permission_rule_store)),
                    },
                );
                if let Some(result) = handler(&mut event).await? {
                    write_back_tool_input(&args, &event.input);
                    return Ok(Some(result));
                }
                write_back_tool_input(&args, &event.input);
                if !runner.has_handlers("tool_call") {
                    return Ok(None);
                }
                let result = runner.emit_tool_call(&mut event).await;
                write_back_tool_input(&args, &event.input);
                result
            })
        }))
    }

    pub(super) async fn review_registered_approval_reviewers(
        &self,
        event: &mut ToolCallEvent,
        runner: &ExtensionRunner,
        args: &Arc<Mutex<JsValue>>,
    ) -> Result<Option<ToolCallEventResult>, HandlerError> {
        if !runner.has_approval_reviewers() {
            return Ok(None);
        }
        let Some(result) = review_and_apply_tool_input(event, runner, args).await? else {
            return Ok(None);
        };
        match result {
            ApprovalReviewerResult::Allow { .. } => Ok(Some(ToolCallEventResult {
                block: Some(false),
                input: None,
                reason: None,
                terminate: None,
            })),
            ApprovalReviewerResult::Deny { reason } => Ok(Some(ToolCallEventResult {
                block: Some(true),
                input: None,
                reason: Some(reason),
                terminate: None,
            })),
            ApprovalReviewerResult::Ask { reason } => {
                let human = self.create_tool_approval_human_reviewer(event, runner, reason.clone(), false);
                match human {
                    // A human approval ends the review.
                    Some(human) => Ok(Some((human)().await?.unwrap_or_else(|| ToolCallEventResult {
                        block: Some(false),
                        input: None,
                        reason: None,
                        terminate: None,
                    }))),
                    None => Ok(Some(ToolCallEventResult {
                        block: Some(true),
                        input: None,
                        reason: Some(reason.unwrap_or_else(|| "Approval required".into())),
                        terminate: None,
                    })),
                }
            }
        }
    }

    pub(super) fn create_tool_approval_human_reviewer(
        &self,
        event: &ToolCallEvent,
        runner: &ExtensionRunner,
        reason: Option<JsString>,
        force: bool,
    ) -> Option<crate::core::permissions::orchestrator::ApprovalReviewer> {
        let approval_preset = lock(&self.inner.settings_manager).get_approval_preset();
        if (!force
            && approval_preset != ApprovalPresetName::AskMe
            && approval_preset != ApprovalPresetName::LlmApprovedAsk)
            || !runner.has_ui()
        {
            return None;
        }
        let event = event.clone();
        let ui = runner.get_ui_context();
        let session = self.clone();
        Some(Arc::new(move || {
            let event = event.clone();
            let ui = Arc::clone(&ui);
            let reason = reason.clone();
            let session = session.clone();
            Box::pin(async move {
                let reason_text = reason
                    .as_ref()
                    .filter(|reason| !reason.is_empty())
                    .map(|reason| JsString::from("\nReason: ") + reason)
                    .unwrap_or_default();
                let input = pi_js_compat::js_json::stringify_lossless_pretty(&JsValue::Object(event.input.clone()));
                let title =
                    JsString::from(format!("Approve {}?", event.tool_name.as_str())) + reason_text + "\n" + input;
                let options = crate::core::extensions::types::ExtensionUiDialogOptions {
                    signal: session.inner.agent.signal(),
                    ..Default::default()
                };
                let selection = ui
                    .select(&title, &["Allow once".into(), "Deny".into()], Some(&options))
                    .await
                    .map_err(crate::core::extensions::types::HandlerError::from)?;
                match selection.as_ref() {
                    Some(choice) if choice == "Allow once" => Ok(None),
                    _ => Ok(Some(crate::core::extensions::types::ToolCallEventResult {
                        block: Some(true),
                        input: None,
                        reason: Some("Tool call rejected by user".into()),
                        terminate: None,
                    })),
                }
            })
        }))
    }

    pub(super) fn is_read_only_auto_approved(&self, event: &ToolCallEvent) -> bool {
        let approval_kind = self
            .find_tool_definition(event.tool_name.as_str())
            .and_then(|entry| entry.definition.approval_kind);
        approval_kind == Some(crate::core::extensions::types::ApprovalKind::ReadOnly)
            && SUPERVISOR_AUTO_APPROVED_READ_ONLY_TOOLS.contains(&event.tool_name.as_str())
    }

    pub(super) fn create_tool_approval_llm_reviewer(
        &self,
        event: &ToolCallEvent,
        current_user_request: Option<JsString>,
    ) -> Option<crate::core::permissions::orchestrator::ApprovalReviewer> {
        let approval_preset = lock(&self.inner.settings_manager).get_approval_preset();
        if approval_preset != ApprovalPresetName::LlmApprovedDeny
            && approval_preset != ApprovalPresetName::LlmApprovedAsk
        {
            return None;
        }
        if self.is_read_only_auto_approved(event) {
            return Some(Arc::new(|| Box::pin(async { Ok(None) })));
        }
        if self.inner.no_supervisor {
            return Some(Arc::new(|| {
                Box::pin(async {
                    Ok(Some(crate::core::extensions::types::ToolCallEventResult {
                        block: Some(true),
                        reason: Some("Supervisor approval is unavailable in standalone worker mode".into()),
                        ..Default::default()
                    }))
                })
            }));
        }
        let settings = lock(&self.inner.settings_manager).get_merged_settings();
        let session_id = self.session_id();
        let is_supervisor_session = settings
            .get("supervisor")
            .and_then(JsValue::as_object)
            .and_then(|supervisor| supervisor.get("sessionId"))
            .and_then(JsValue::as_string)
            .is_some_and(|supervisor_session_id| supervisor_session_id == &session_id);
        if is_supervisor_session {
            // Do not request self-review. The ask preset still falls through to human review.
            if approval_preset == ApprovalPresetName::LlmApprovedAsk {
                return None;
            }
            return Some(Arc::new(|| Box::pin(async { Ok(None) })));
        }
        let session = self.clone();
        let event = event.clone();
        Some(Arc::new(move || {
            let session = session.clone();
            let event = event.clone();
            let current_user_request = current_user_request.clone();
            Box::pin(async move {
                let request_decision = session.supervisor_approval_call(&event, current_user_request, approval_preset);
                let ask_human = session.create_supervisor_human_reviewer(&event);
                crate::supervisor::approval_reviewer::review_tool_call_with_supervisor(
                    request_decision,
                    ask_human,
                    approval_preset == ApprovalPresetName::LlmApprovedAsk,
                )
                .await
                .map_err(crate::core::extensions::types::HandlerError::new)
            })
        }))
    }

    fn create_supervisor_human_reviewer(
        &self,
        event: &ToolCallEvent,
    ) -> Option<crate::supervisor::approval_reviewer::SupervisorHumanReviewer> {
        let session = self.clone();
        let event = event.clone();
        if !session.extension_runner().has_ui() {
            return None;
        }
        Some(Arc::new(move |reason: JsString| {
            let session = session.clone();
            let event = event.clone();
            Box::pin(async move {
                let Some(reviewer) = session.create_tool_approval_human_reviewer(
                    &event,
                    &session.extension_runner(),
                    Some(reason),
                    true,
                ) else {
                    return Ok(None);
                };
                reviewer().await.map_err(|error| error.message)
            })
        }))
    }

    pub(super) async fn after_tool_call(&self, context: AfterToolCallContext) -> Option<AfterToolCallResult> {
        let runner = self.extension_runner();
        let hook_result = if runner.has_handlers("tool_result") {
            let event = crate::core::extensions::types::ToolResultEvent {
                tool_name: crate::core::extensions::types::ToolName::parse(&context.tool_call.name),
                tool_call_id: context.tool_call.id.clone(),
                input: context.args.as_object().cloned().unwrap_or_default(),
                content: context.result.content.clone(),
                is_error: context.is_error,
                usage: None,
                details: context.result.details.clone(),
            };
            runner.emit_tool_result(event).await
        } else {
            None
        };
        let is_error = hook_result
            .as_ref()
            .and_then(|result| result.is_error)
            .unwrap_or(context.is_error);
        // The loop stops only when each result of the batch asks for it.
        let terminate = (!is_error
            && is_message_send(&context.tool_call)
            && self.child_sends_then_ends_turn(&context.assistant_message))
        .then_some(true);
        if hook_result.is_none() && terminate.is_none() {
            return None;
        }
        let (content, details) = hook_result.map_or((None, None), |result| (result.content, result.details));
        Some(AfterToolCallResult {
            content,
            details,
            is_error: Some(is_error),
            terminate,
        })
    }

    pub(super) fn supervisor_approval_call(
        &self,
        event: &ToolCallEvent,
        current_user_request: Option<JsString>,
        approval_preset: ApprovalPresetName,
    ) -> crate::supervisor::approval_reviewer::SupervisorApprovalCall {
        let decision_session = self.clone();
        let decision_event = event.clone();
        Arc::new(move || {
            let session = decision_session.clone();
            let event = decision_event.clone();
            let current_user_request = current_user_request.clone();
            Box::pin(async move {
                let control_db_path = session.inner.control_db_path.clone().unwrap_or_default();
                let kb_dir = JsString::from(
                    pi_js_compat::process_env::get("PI_KB_DIR")
                        .unwrap_or_else(|| crate::supervisor::project_resolver::DEFAULT_SUPERVISOR_KB_DIR.to_owned()),
                );
                let project_id = crate::supervisor::project_resolver::resolve_supervisor_project_for_cwd(
                    &session.inner.cwd,
                    &kb_dir,
                )?;
                let active_goal = match lock(&session.inner.session_manager).get_session_goal_json() {
                    Ok(goal) => goal,
                    Err(error) => {
                        // The source throws here, aborting the tool call.
                        return Err(error.message().clone());
                    }
                };
                let mut payload = JsObject::new();
                if let Some(active_goal) = active_goal {
                    payload.insert("activeGoal".into(), JsValue::String(active_goal));
                }
                if let Some(current_user_request) = current_user_request {
                    payload.insert("currentUserRequest".into(), JsValue::String(current_user_request));
                }
                payload.insert("input".into(), JsValue::Object(event.input.clone()));
                payload.insert("preset".into(), JsValue::String(approval_preset.as_str().into()));
                payload.insert("toolCallId".into(), JsValue::String(event.tool_call_id.clone().into()));
                payload.insert("toolName".into(), JsValue::String(event.tool_name.as_str().into()));
                let request = crate::supervisor::client::RequestSupervisorDecisionInput {
                    control_db_path,
                    kind: crate::core::session_control_db::SupervisorRequestKind::ApprovalReview,
                    payload,
                    project_id,
                    sender_session_id: session.session_id(),
                    sender_agent_id: session.inner.multi_agent_agent_id.clone(),
                    timeout_ms: SUPERVISOR_APPROVAL_TIMEOUT_MS,
                    signal: None,
                };
                let requester = Arc::clone(&session.inner.supervisor_decision_requester);
                requester(request).await
            })
        })
    }
}
