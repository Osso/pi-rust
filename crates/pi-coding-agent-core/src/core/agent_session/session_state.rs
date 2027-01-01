use super::*;

pub(super) struct CompactionRequestAuth {
    pub(super) model: Model,
    pub(super) api_key: Option<JsString>,
    pub(super) headers: Option<ProviderHeaders>,
    pub(super) env: Option<pi_ai::types::ProviderEnv>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ThinkingTimeoutRecovery {
    #[default]
    None,
    Retry,
    Validation,
}

/// A dispatch can no longer be cancelled once cleanup starts, but its public event is still due.
/// Manual compaction can take over settlement before the interrupted dispatch returns.
pub(super) struct PendingSettlement<'a>(&'a tokio::sync::watch::Sender<usize>);

impl AgentSession {
    pub(super) fn track_settlement(&self) -> PendingSettlement<'_> {
        self.inner.pending_settlements.send_modify(|count| *count += 1);
        PendingSettlement(&self.inner.pending_settlements)
    }
}

impl Drop for PendingSettlement<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count -= 1);
    }
}

#[derive(Default)]
pub(super) struct ThinkingTimeoutDispatch {
    pub(super) recovery_used: ThinkingTimeoutRecovery,
    pub(super) cancelled: bool,
    /// Manual compaction interrupted this dispatch and emits its one `agent_settled` event.
    pub(super) settled_by_compaction: bool,
}

#[derive(Default)]
pub(super) struct IdleCompactionState {
    pub(super) timer: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub(super) running: AtomicBool,
}

pub(super) struct IdleCompactionTarget {
    pub(super) identity: pi_agent_core::agent::AgentMessageIdentity,
    pub(super) due_at: f64,
    pub(super) expires_at: f64,
    pub(super) request_prefix_hash: Option<String>,
}
#[derive(Default)]
pub(super) struct SharedChannelDrainState {
    pub(super) active: tokio::sync::Mutex<()>,
    pub(super) requested: Mutex<bool>,
}

#[derive(Default)]
pub(super) struct RuntimeMailboxState {
    pub(super) drain_lock: tokio::sync::Mutex<()>,
    /// Until this time (Unix ms) new mail stays pending, because the server is stopping the process.
    pub(super) held_until_ms: std::sync::atomic::AtomicI64,
    pub(super) steering_agent_ids: Mutex<Vec<JsString>>,
    pub(super) acceptance: Mutex<crate::core::runtime_mailbox_acceptance::RuntimeMailboxAcceptance>,
    pub(super) pending_terminal: Mutex<indexmap::IndexMap<JsString, PendingSteeringTerminal>>,
    pub(super) pending_terminal_unsubscribe: Mutex<Option<crate::core::multi_agent_store::AgentSubscription>>,
    pub(super) poll_token: Mutex<Option<AbortController>>,
    pub(super) heartbeat_token: Mutex<Option<AbortController>>,
    pub(super) signal_token: Mutex<Option<AbortController>>,
    pub(super) control_db_path: Mutex<Option<JsString>>,
    pub(super) control_db_release: Mutex<Option<crate::core::session_control_db::RetainedControlDbGuard>>,
}

#[derive(Clone)]
pub(super) struct PendingSteeringTerminal {
    pub(super) lifecycle: crate::core::multi_agent_store::AgentLifecycle,
    pub(super) detail: Option<JsString>,
}

pub(super) struct ActiveTool {
    pub(super) started_at_ms: f64,
    pub(super) tool_call_id: String,
    pub(super) tool_name: String,
    pub(super) detail: Option<JsString>,
}

pub(super) fn active_tool_activity(
    active: Option<&(String, ActiveTool)>,
) -> Option<crate::core::multi_agent_store::AgentCurrentActivity> {
    let (_, tool) = active?;
    Some(crate::core::multi_agent_store::AgentCurrentActivity::Tool {
        started_at: crate::utils::iso_time::format_iso_millis(tool.started_at_ms as i64).into(),
        tool_call_id: tool.tool_call_id.clone().into(),
        tool_name: tool.tool_name.clone().into(),
        detail: tool.detail.clone(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BackgroundCompactionState {
    Pending,
    Ready,
    Failed,
}

#[derive(Clone)]
pub(super) struct BackgroundCompactionCache {
    pub(super) token: u64,
    pub(super) state: BackgroundCompactionState,
    pub(super) session_id: JsString,
    pub(super) snapshot_leaf_id: JsString,
    pub(super) branch_entries: Vec<SessionEntry>,
    pub(super) preparation: crate::core::compaction::CompactionPreparation,
    pub(super) settings: crate::core::compaction::CompactionSettings,
    pub(super) model_provider: String,
    pub(super) model_id: String,
    pub(super) model_api: String,
    pub(super) cached_request: crate::core::compaction::CachedSummaryRequest,
    pub(super) thinking_level: ThinkingLevel,
    pub(super) system_prompt: JsString,
    pub(super) runner: ExtensionRunner,
    pub(super) abort: AbortController,
    pub(super) compaction: Option<crate::core::compaction::CompactionResult>,
    pub(super) from_extension: bool,
    pub(super) generation_duration_ms: Option<i64>,
    pub(super) generation: futures_util::future::Shared<BoxFuture<'static, ()>>,
}

pub(super) const BACKGROUND_COMPACTION_CONTEXT_RATIO: f64 = 0.7;
pub(super) const BACKGROUND_COMPACTION_RETRY_DELAY_MS: f64 = 60_000.0;

pub(super) enum CompactionExtensionDecision {
    None,
    Cancel,
    Compaction(Box<crate::core::compaction::CompactionResult>),
}

pub(super) fn compaction_extension_decision(
    cancel: Option<bool>,
    compaction: Option<crate::core::compaction::CompactionResult>,
) -> CompactionExtensionDecision {
    if cancel == Some(true) {
        CompactionExtensionDecision::Cancel
    } else if let Some(compaction) = compaction {
        CompactionExtensionDecision::Compaction(Box::new(compaction))
    } else {
        CompactionExtensionDecision::None
    }
}

pub(super) fn compaction_reason(reason: &str) -> CompactionReason {
    match reason {
        "threshold" => CompactionReason::Threshold,
        "overflow" => CompactionReason::Overflow,
        "idle" => CompactionReason::Idle,
        _ => CompactionReason::Manual,
    }
}

pub(super) async fn emit_compaction_event(
    runner: &ExtensionRunner,
    preparation: &crate::core::compaction::CompactionPreparation,
    branch_entries: &[SessionEntry],
    custom_instructions: Option<&JsString>,
    reason: &str,
    will_retry: bool,
    abort: &AbortSignal,
) -> CompactionExtensionDecision {
    if !runner.has_handlers("compaction") {
        return CompactionExtensionDecision::None;
    }
    let mut event = ExtensionEvent::Compaction(CompactionEvent {
        preparation: preparation.clone(),
        branch_entries: branch_entries.to_vec(),
        custom_instructions: custom_instructions.cloned(),
        reason: compaction_reason(reason),
        will_retry,
        signal: Some(abort.clone()),
    });
    match runner.emit(&mut event).await {
        EmitResult::Compaction(result) => compaction_extension_decision(result.cancel, result.compaction),
        _ => CompactionExtensionDecision::None,
    }
}
/// `DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE`.
pub const DETACHED_TOOL_CALL_COMPLETION_CUSTOM_TYPE: &str = "detached_tool_call_completion";

/// Terminal outcome recorded for a detached tool call.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedToolCallCompletionEntryData {
    pub agent_id: JsString,
    pub lifecycle: String,
    pub tool_call_id: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsString>,
}

/// `buildDetachedToolCallCompletionEntry`.
pub fn build_detached_tool_call_completion_entry(
    agent: Option<&crate::core::multi_agent_store::AgentSnapshot>,
) -> Option<DetachedToolCallCompletionEntryData> {
    use crate::core::multi_agent_store::AgentLifecycle;

    let agent = agent?;
    let tool_call_id = agent.tool_call_id()?.clone();
    let lifecycle = match agent.lifecycle {
        AgentLifecycle::Completed => "completed",
        AgentLifecycle::Failed => "failed",
        AgentLifecycle::Aborted => "aborted",
        _ => return None,
    };
    Some(DetachedToolCallCompletionEntryData {
        agent_id: agent.id.clone(),
        lifecycle: lifecycle.to_owned(),
        tool_call_id,
        summary: agent.result.as_ref().and_then(|result| result.summary.clone()),
        error: agent.error.as_ref().map(|error| error.message.clone()),
    })
}

#[derive(Clone, Copy)]
pub(super) struct DrainCoordinationOptions {
    pub(super) checkpoint: Option<SteeringCheckpoint>,
    pub(super) include_next_model_call: bool,
    pub(super) trigger_if_idle: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MailboxDeliveryMode {
    Steer,
    Prompt,
    Cooldown,
}

impl MailboxDeliveryMode {
    pub(super) fn can_claim(self, message: &RuntimeMailboxMessage) -> bool {
        if self != Self::Cooldown || message.from_user == Some(true) {
            return true;
        }
        // Service envelopes still need their normal extension handler and ownership checks.
        let supervisor_mail = message.store_ref.session_path == crate::supervisor::mail::STORE_PATH
            && !crate::supervisor::interrupt::is_supervisor_interrupt(message);
        supervisor_mail || message.is_pyrun_bridge_request()
    }
}

pub(super) fn is_runtime_mailbox_message_due(
    message: &RuntimeMailboxMessage,
    options: DrainCoordinationOptions,
    is_streaming: bool,
) -> bool {
    if message.is_remote_blocking_question_answer() {
        return false;
    }
    if crate::supervisor::interrupt::is_supervisor_interrupt(message) {
        return options.trigger_if_idle && !is_streaming;
    }
    if message.kind != crate::core::session_control_db::RuntimeMailboxMessageKind::Steer {
        return options.checkpoint != Some(SteeringCheckpoint::AfterToolResult) || options.include_next_model_call;
    }
    match message.target_checkpoint.unwrap_or(SteeringCheckpoint::NextModelCall) {
        SteeringCheckpoint::AfterToolResult => {
            options.checkpoint == Some(SteeringCheckpoint::AfterToolResult) || options.trigger_if_idle
        }
        SteeringCheckpoint::WhenWaiting => options.trigger_if_idle,
        SteeringCheckpoint::NextModelCall => {
            options.checkpoint == Some(SteeringCheckpoint::NextModelCall)
                || options.include_next_model_call
                || options.trigger_if_idle
        }
    }
}

pub(super) fn create_user_message(
    text: impl Into<JsString>,
    images: &[ImageContent],
    source: Option<InputSource>,
) -> AgentMessage {
    let mut content = vec![TextOrImageContent::Text(TextContent::new(text))];
    content.extend(images.iter().cloned().map(TextOrImageContent::Image));
    AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(content),
        input_source: source,
        provider_native: None,
        timestamp: pi_js_compat::date::js_now_millis(),
    })
}

pub(super) fn runtime_mailbox_checkpoint_priority(message: &RuntimeMailboxMessage) -> u8 {
    u8::from(message.target_checkpoint != Some(SteeringCheckpoint::AfterToolResult))
}

pub(super) fn is_own_shared_channel_message(
    message: &crate::core::session_control_db::SharedChannelMessage,
    recipient: &crate::core::session_control_db::RuntimeMailboxAddress,
) -> bool {
    message.sender.session_id == recipient.session_id && message.sender.agent_id == recipient.agent_id
}

pub(super) fn is_subagent_shared_channel_message(
    message: &crate::core::session_control_db::SharedChannelMessage,
) -> bool {
    message.sender.agent_id.is_some()
}
/// Codex restriction rescope state: cached request context, advice abort, pending validation, retry attempt.
#[derive(Default)]
pub(super) struct CodexRestrictionState {
    pub(super) context: Mutex<CodexRestrictionContextCache>,
    pub(super) abort: Mutex<Option<AbortController>>,
    pub(super) validation: Mutex<Option<CodexRestrictionValidation>>,
    pub(super) attempt_active: AtomicBool,
}
pub(super) fn compaction_settings(
    settings_manager: &Arc<Mutex<SettingsManager>>,
) -> Result<crate::core::compaction::CompactionSettings, AgentSessionError> {
    let view = lock(settings_manager)
        .get_compaction_settings()
        .map_err(|failure| error(failure.message().clone()))?;
    Ok(crate::core::compaction::CompactionSettings {
        threshold_tokens: view.threshold_tokens,
        enabled: view.enabled,
        reserve_tokens: view.reserve_tokens,
        keep_recent_messages: view.keep_recent_messages,
    })
}

pub(super) struct CompactedContextEstimate {
    pub(super) estimated_tokens_after: f64,
    pub(super) kept_from_previous_context_tokens: f64,
}

pub(super) fn estimate_compacted_context_tokens(
    messages: &[AgentMessage],
    summary: &JsString,
    tokens_before: f64,
    compacted_result_tokens: Option<f64>,
) -> CompactedContextEstimate {
    let synthetic_tokens_after = estimate_messages_tokens(messages);
    let synthetic_summary = create_compaction_summary_probe(summary, tokens_before);
    let synthetic_summary_tokens = estimate_tokens(&synthetic_summary);
    let compacted_result_tokens = compacted_result_tokens.unwrap_or(synthetic_summary_tokens);
    let kept_from_previous_context_tokens = (synthetic_tokens_after - synthetic_summary_tokens).max(0.0);
    CompactedContextEstimate {
        estimated_tokens_after: kept_from_previous_context_tokens + compacted_result_tokens,
        kept_from_previous_context_tokens,
    }
}

pub(super) fn create_compaction_summary_probe(summary: &JsString, tokens_before: f64) -> AgentMessage {
    pi_agent_core::harness::messages::create_compaction_summary_message(
        summary,
        tokens_before,
        "1970-01-01T00:00:00.000Z",
        &pi_agent_core::harness::messages::CompactionSummaryOptions::default(),
    )
}

pub(super) fn should_continue_after_manual_compaction(messages: &[AgentMessage]) -> bool {
    let mut has_later_user_message = false;
    for message in messages.iter().rev() {
        match message {
            AgentMessage::User(_) => has_later_user_message = true,
            AgentMessage::Assistant(assistant) => {
                let interrupted = matches!(assistant.stop_reason, StopReason::Aborted | StopReason::Error);
                return interrupted || has_later_user_message;
            }
            _ => {}
        }
    }
    has_later_user_message
}
/// Removes one `execute_bash` call's abort controller when the call ends.
pub(super) struct BashCallRegistration<'a> {
    pub(super) inner: &'a Inner,
    pub(super) call_id: u64,
}

impl Drop for BashCallRegistration<'_> {
    fn drop(&mut self) {
        lock(&self.inner.bash_abort_controllers).retain(|(id, _)| *id != self.call_id);
    }
}
