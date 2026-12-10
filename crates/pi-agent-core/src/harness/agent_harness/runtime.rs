use super::super::convert_to_llm;
use super::super::prompt_templates::format_prompt_template_invocation;
use super::super::skills::format_skill_invocation;
use super::*;

mod provider_callbacks;
use crate::agent::types::reasoning_for;
use crate::agent::{
    AgentContext, AgentError, AgentEvent, AgentEventSink, AgentLoopConfig, AgentLoopTurnUpdate, StreamFn,
    run_agent_loop,
};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{
    AssistantContent, ImageContent, StopReason, TextContent, TextOrImageContent, UserContent, UserMessage, UserRole,
};
use pi_js_compat::{js_format, js_json::JsValue};
use std::time::{SystemTime, UNIX_EPOCH};

/// The prompt text for a plain, skill or prompt-template invocation.
fn invocation_text(
    resources: &AgentHarnessResources,
    invocation: PromptInvocation,
) -> Result<JsString, AgentHarnessError> {
    match invocation {
        PromptInvocation::Text(text) => Ok(text),
        PromptInvocation::Skill(name, instructions) => {
            let skill = resources
                .skills
                .as_deref()
                .unwrap_or_default()
                .iter()
                .find(|skill| skill.name == name)
                .ok_or_else(|| invalid_argument(js_format!("Unknown skill: {}", name)))?;
            Ok(format_skill_invocation(skill, instructions.as_ref()))
        }
        PromptInvocation::Template(name, args) => {
            let template = resources
                .prompt_templates
                .as_deref()
                .unwrap_or_default()
                .iter()
                .find(|template| template.name == name)
                .ok_or_else(|| invalid_argument(js_format!("Unknown prompt template: {}", name)))?;
            Ok(format_prompt_template_invocation(template, &args))
        }
    }
}

fn invalid_argument(message: JsString) -> AgentHarnessError {
    AgentHarnessError::new(AgentHarnessErrorCode::InvalidArgument, message)
}

fn last_assistant_message(messages: Vec<AgentMessage>) -> Result<AssistantMessage, AgentHarnessError> {
    messages
        .into_iter()
        .rev()
        .find_map(|message| match message {
            AgentMessage::Assistant(message) => Some(*message),
            _ => None,
        })
        .ok_or_else(|| {
            AgentHarnessError::new(
                AgentHarnessErrorCode::InvalidState,
                "AgentHarness prompt completed without an assistant message",
            )
        })
}

#[derive(Clone)]
struct TurnState {
    messages: Vec<AgentMessage>,
    resources: AgentHarnessResources,
    stream_options: AgentHarnessStreamOptions,
    session_id: JsString,
    system_prompt: JsString,
    model: Model,
    thinking_level: ThinkingLevel,
    active_tools: Vec<Arc<dyn AgentTool>>,
}
impl TurnState {
    fn context(&self, system_prompt: Option<JsString>) -> AgentContext {
        AgentContext {
            system_prompt: system_prompt.unwrap_or_else(|| self.system_prompt.clone()),
            messages: self.messages.clone(),
            tools: Some(self.active_tools.clone()),
        }
    }
}
impl<M: SessionMetadataValue> AgentHarness<M> {
    async fn create_turn_state(&self) -> Result<TurnState, AgentHarnessError> {
        let context = self.inner.session.build_context().await?;
        let resources = self.get_resources();
        let metadata = self.inner.session.get_metadata().await?;
        let active_tools = self.get_active_tools();
        let system_prompt = self.resolve_system_prompt(&active_tools, &resources).await?;
        // Read the current model and options after the asynchronous system prompt callback.
        let state = self.state();
        Ok(TurnState {
            messages: context.messages,
            resources,
            stream_options: state.stream_options.clone(),
            session_id: metadata.id().clone(),
            system_prompt,
            model: state.model.clone(),
            thinking_level: state.thinking_level,
            active_tools,
        })
    }
    async fn resolve_system_prompt(
        &self,
        active_tools: &[Arc<dyn AgentTool>],
        resources: &AgentHarnessResources,
    ) -> Result<JsString, AgentHarnessError> {
        let (model, thinking_level, system_prompt) = {
            let state = self.state();
            (state.model.clone(), state.thinking_level, state.system_prompt.clone())
        };
        Ok(match system_prompt {
            None => "You are a helpful assistant.".into(),
            Some(HarnessSystemPrompt::Text(text)) => text,
            Some(HarnessSystemPrompt::Callback(callback)) => {
                callback(SystemPromptContext {
                    env: self.env(),
                    session: self.session(),
                    model,
                    thinking_level,
                    active_tools: active_tools.to_vec(),
                    resources: resources.clone(),
                })
                .await?
            }
        })
    }
    pub(super) async fn run_prompt(
        &self,
        invocation: PromptInvocation,
        options: Option<AgentHarnessPromptOptions>,
    ) -> Result<AssistantMessage, AgentHarnessError> {
        let completion = self.start_run()?;
        let result = self.prepare_and_execute(invocation, options).await;
        if result.is_err() {
            self.state().phase = AgentHarnessPhase::Idle;
        }
        self.state().completion = None;
        completion.send_replace(true);
        result
    }
    async fn prepare_and_execute(
        &self,
        invocation: PromptInvocation,
        options: Option<AgentHarnessPromptOptions>,
    ) -> Result<AssistantMessage, AgentHarnessError> {
        let turn = self.create_turn_state().await?;
        let text = invocation_text(&turn.resources, invocation)?;
        self.execute_turn(turn, text, options).await
    }
    async fn execute_turn(
        &self,
        turn: TurnState,
        text: JsString,
        options: Option<AgentHarnessPromptOptions>,
    ) -> Result<AssistantMessage, AgentHarnessError> {
        let result = self.execute_turn_inner(turn, text, options).await;
        let flushed = self.flush_pending().await;
        self.state().abort = None;
        flushed?;
        result
    }

    async fn execute_turn_inner(
        &self,
        turn: TurnState,
        text: JsString,
        options: Option<AgentHarnessPromptOptions>,
    ) -> Result<AssistantMessage, AgentHarnessError> {
        let (messages, system_prompt) = self.prepare_turn_messages(&turn, text, options).await?;
        let abort = AbortController::new();
        self.state().abort = Some(abort.clone());
        let active = Arc::new(Mutex::new(turn.clone()));
        let result = run_agent_loop(
            messages,
            turn.context(system_prompt),
            self.loop_config(active.clone()),
            self.agent_event_sink(abort.signal()),
            Some(abort.signal()),
            Some(self.stream_fn(active.clone())),
        )
        .await;
        let result = match result {
            Ok(messages) => Ok(messages),
            Err(error) => {
                let model = active.lock().expect("turn state").model.clone();
                self.emit_failure(model, error, abort.signal()).await
            }
        };
        result.and_then(last_assistant_message)
    }

    /// Forwards loop events to the harness handlers with the turn's abort signal.
    fn agent_event_sink(&self, signal: AbortSignal) -> AgentEventSink {
        let harness = self.clone();
        Arc::new(move |event| {
            let harness = harness.clone();
            let signal = signal.clone();
            Box::pin(async move {
                harness
                    .handle_agent_event(event, Some(signal))
                    .await
                    .map_err(Into::into)
            }) as pi_ai::request::BoxFuture<'static, Result<(), AgentError>>
        })
    }
    async fn prepare_turn_messages(
        &self,
        turn: &TurnState,
        text: JsString,
        options: Option<AgentHarnessPromptOptions>,
    ) -> Result<(Vec<AgentMessage>, Option<JsString>), AgentHarnessError> {
        let images = options.and_then(|options| options.images);
        let mut messages = self.drain_next_turn().await?;
        messages.push(create_user_message(text.clone(), images.clone()));
        let before = self
            .hook(
                HarnessHookKind::BeforeAgentStart,
                HarnessEvent::BeforeAgentStart {
                    prompt: text,
                    images,
                    system_prompt: turn.system_prompt.clone(),
                    resources: turn.resources.clone(),
                },
            )
            .await?;
        let system_prompt = if let Some(HarnessHookResult::BeforeAgentStart {
            messages: extra,
            system_prompt,
        }) = before
        {
            messages.extend(extra.unwrap_or_default());
            system_prompt
        } else {
            None
        };
        Ok((messages, system_prompt))
    }

    async fn emit_failure(
        &self,
        model: Model,
        error: AgentError,
        signal: AbortSignal,
    ) -> Result<Vec<AgentMessage>, AgentHarnessError> {
        let message: AgentMessage = create_failure_message(&model, error.message().clone(), signal.aborted()).into();
        let events = [
            AgentEvent::MessageStart {
                message: message.clone(),
            },
            AgentEvent::MessageEnd {
                message: message.clone(),
            },
            AgentEvent::TurnEnd {
                message: message.clone(),
                tool_results: Vec::new(),
            },
            AgentEvent::AgentEnd {
                messages: vec![message.clone()],
            },
        ];
        for event in events {
            if let Err(failure) = self.handle_agent_event(event, Some(signal.clone())).await {
                return Err(AgentHarnessError::aggregate(
                    AgentHarnessErrorCode::Unknown,
                    "Agent run failed and failure reporting failed",
                    vec![error.into_original(), Arc::new(failure)],
                ));
            }
        }
        Ok(vec![message])
    }
    async fn handle_agent_event(
        &self,
        event: AgentEvent,
        signal: Option<AbortSignal>,
    ) -> Result<(), AgentHarnessError> {
        match &event {
            AgentEvent::MessageEnd { message } => {
                self.inner.session.append_message(message.clone()).await?;
                self.emit(HarnessEvent::Agent(event), signal).await
            }
            AgentEvent::TurnEnd { .. } => {
                let emitted = self.emit(HarnessEvent::Agent(event), signal).await;
                let had_pending_mutations = !self.state().pending.is_empty();
                self.flush_pending().await?;
                emitted?;
                self.emit(HarnessEvent::SavePoint { had_pending_mutations }, None).await
            }
            AgentEvent::AgentEnd { .. } => {
                self.flush_pending().await?;
                self.state().phase = AgentHarnessPhase::Idle;
                self.emit(HarnessEvent::Agent(event), signal.clone()).await?;
                let next_turn_count = self.state().next_turn.len() as f64;
                self.emit(HarnessEvent::Settled { next_turn_count }, signal).await
            }
            _ => self.emit(HarnessEvent::Agent(event), signal).await,
        }
    }
    async fn queue_update(&self) -> Result<(), AgentHarnessError> {
        let event = {
            let state = self.state();
            HarnessEvent::QueueUpdate {
                steer: state.steer.clone(),
                follow_up: state.follow_up.clone(),
                next_turn: state.next_turn.clone(),
            }
        };
        self.emit(event, None).await
    }
    async fn drain_next_turn(&self) -> Result<Vec<AgentMessage>, AgentHarnessError> {
        let queued = std::mem::take(&mut self.state().next_turn);
        if queued.is_empty() {
            return Ok(queued);
        }
        if let Err(error) = self.queue_update().await {
            self.state().next_turn.splice(0..0, queued);
            return Err(error);
        }
        Ok(queued)
    }
    async fn drain_queue(&self, steering: bool) -> Result<Vec<AgentMessage>, AgentHarnessError> {
        let messages = {
            let mut state = self.state();
            let mode = if steering {
                state.steering_mode
            } else {
                state.follow_up_mode
            };
            let queue = if steering {
                &mut state.steer
            } else {
                &mut state.follow_up
            };
            let count = if mode == QueueMode::All {
                queue.len()
            } else {
                queue.len().min(1)
            };
            queue.drain(..count).collect::<Vec<_>>()
        };
        if messages.is_empty() {
            return Ok(messages);
        }
        if let Err(error) = self.queue_update().await {
            let mut state = self.state();
            let queue = if steering {
                &mut state.steer
            } else {
                &mut state.follow_up
            };
            queue.splice(0..0, messages);
            return Err(error);
        }
        Ok(messages)
    }
    pub async fn steer(
        &self,
        text: JsString,
        options: Option<AgentHarnessPromptOptions>,
    ) -> Result<(), AgentHarnessError> {
        {
            let mut state = self.state();
            if state.phase == AgentHarnessPhase::Idle {
                return Err(AgentHarnessError::new(
                    AgentHarnessErrorCode::InvalidState,
                    "Cannot steer while idle",
                ));
            }
            state
                .steer
                .push(create_user_message(text, options.and_then(|options| options.images)));
        }
        self.queue_update().await
    }
    pub async fn follow_up(
        &self,
        text: JsString,
        options: Option<AgentHarnessPromptOptions>,
    ) -> Result<(), AgentHarnessError> {
        {
            let mut state = self.state();
            if state.phase == AgentHarnessPhase::Idle {
                return Err(AgentHarnessError::new(
                    AgentHarnessErrorCode::InvalidState,
                    "Cannot follow up while idle",
                ));
            }
            state
                .follow_up
                .push(create_user_message(text, options.and_then(|options| options.images)));
        }
        self.queue_update().await
    }
    pub async fn next_turn(
        &self,
        text: JsString,
        options: Option<AgentHarnessPromptOptions>,
    ) -> Result<(), AgentHarnessError> {
        self.state()
            .next_turn
            .push(create_user_message(text, options.and_then(|options| options.images)));
        self.queue_update().await
    }
    pub async fn abort(&self) -> Result<AbortResult, AgentHarnessError> {
        let result = {
            let mut state = self.state();
            let result = AbortResult {
                cleared_steer: std::mem::take(&mut state.steer),
                cleared_follow_up: std::mem::take(&mut state.follow_up),
            };
            if let Some(abort) = &state.abort {
                abort.abort(None);
            }
            result
        };
        let mut errors = Vec::new();
        if let Err(error) = self.queue_update().await {
            errors.push(error);
        }
        self.wait_for_idle().await;
        if let Err(error) = self.emit(HarnessEvent::Abort(result.clone()), None).await {
            errors.push(error);
        }
        match errors.len() {
            0 => Ok(result),
            1 => Err(errors.remove(0)),
            _ => Err(AgentHarnessError::aggregate(
                AgentHarnessErrorCode::Hook,
                "Abort completed with errors",
                errors
                    .into_iter()
                    .map(|error| Arc::new(error) as Arc<dyn std::error::Error + Send + Sync>)
                    .collect(),
            )),
        }
    }
}
fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs_f64()
        * 1000.0
}
fn create_user_message(text: JsString, images: Option<Vec<ImageContent>>) -> AgentMessage {
    let mut content = vec![TextOrImageContent::Text(TextContent::new(text))];
    content.extend(images.unwrap_or_default().into_iter().map(TextOrImageContent::Image));
    UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(content),
        timestamp: now_ms().floor(),
        input_source: None,
        provider_native: None,
    }
    .into()
}
fn create_failure_message(model: &Model, error: JsString, aborted: bool) -> AssistantMessage {
    let mut message = AssistantMessage::empty(
        model.api.clone(),
        model.provider.clone(),
        model.id.clone(),
        now_ms().floor(),
    );
    message.content = vec![AssistantContent::Text(TextContent::new(""))];
    message.error_message = Some(error);
    message.stop_reason = if aborted {
        StopReason::Aborted
    } else {
        StopReason::Error
    };
    message
}

#[cfg(test)]
mod callback_tests {
    use super::*;
    use pi_js_compat::{js_json, node_error::NativeNodeError};
    #[test]
    fn callback_projection_keeps_builtin_fields_and_typed_extension_sources() {
        use crate::harness::session::{SessionError, SessionErrorCode};
        use crate::harness::types::{ExecutionError, ExecutionErrorCode, FileError, FileErrorCode};
        use crate::harness::{BranchSummaryError, BranchSummaryErrorCode, CompactionError, CompactionErrorCode};
        use pi_ai::request::CallbackError;
        use pi_js_compat::abort::AbortReason;
        use std::error::Error;
        let raw = JsString::from_utf16(vec![0xd800]);
        let native =
            NativeNodeError::new("TypeError", raw.clone()).with_property("code", JsValue::String("NATIVE".into()));
        let syntax = js_json::parse("{").unwrap_err();
        let cases: Vec<(Arc<dyn Error + Send + Sync>, JsValue)> = vec![
            (
                Arc::new(syntax.clone()),
                js_json!({"name":"SyntaxError","message":syntax.message()}),
            ),
            (Arc::new(native.clone()), native.value()),
            (
                Arc::new(CallbackError::from_rejection(AbortReason::Value(JsValue::Array(vec![
                    JsValue::String(raw.clone()),
                    JsValue::Number(f64::INFINITY),
                ])))),
                JsValue::Array(vec![JsValue::String(raw.clone()), JsValue::Number(f64::INFINITY)]),
            ),
            (
                Arc::new(SessionError::new(SessionErrorCode::InvalidEntry, raw.clone())),
                js_json!({"name":"SessionError","code":"invalid_entry","message":raw}),
            ),
            (
                Arc::new(CompactionError::new(
                    CompactionErrorCode::Unknown,
                    raw.clone(),
                    Some(Box::new(native.clone())),
                )),
                js_json!({"name":"CompactionError","code":"unknown","message":raw,"cause":native.value()}),
            ),
            (
                Arc::new(BranchSummaryError::new(
                    BranchSummaryErrorCode::Aborted,
                    raw.clone(),
                    None,
                )),
                js_json!({"name":"BranchSummaryError","code":"aborted","message":raw}),
            ),
            (
                Arc::new(FileError::new(
                    FileErrorCode::PermissionDenied,
                    raw.clone(),
                    Some(raw.clone()),
                    None,
                )),
                js_json!({"name":"FileError","code":"permission_denied","message":raw,"path":raw}),
            ),
            (
                Arc::new(ExecutionError::new(
                    ExecutionErrorCode::CallbackError,
                    raw.clone(),
                    None,
                )),
                js_json!({"name":"ExecutionError","code":"callback_error","message":raw}),
            ),
            (
                Arc::new(AgentHarnessError::new(AgentHarnessErrorCode::Hook, raw.clone())),
                js_json!({"name":"AgentHarnessError","code":"hook","message":raw}),
            ),
            (
                Arc::new(HarnessAggregateError {
                    message: raw.clone(),
                    errors: vec![Arc::new(native.clone())],
                }),
                js_json!({"name":"AggregateError","message":raw,"errors":[native.value()]}),
            ),
        ];
        for (cause, expected) in cases {
            let mut error = AgentHarnessError::new(AgentHarnessErrorCode::Auth, "outer");
            error.cause = Some(cause);
            let callback = error.into_callback_error();
            assert_eq!(callback.thrown_value().value()["cause"], expected);
            assert!(callback.source().unwrap().downcast_ref::<AgentHarnessError>().is_some());
        }
        #[derive(Debug)]
        struct ExtensionError;
        impl std::fmt::Display for ExtensionError {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("extension-display")
            }
        }
        impl Error for ExtensionError {}
        let mut error = AgentHarnessError::new(AgentHarnessErrorCode::Hook, "outer");
        error.cause = Some(Arc::new(ExtensionError));
        let callback = error.into_callback_error();
        assert_eq!(
            callback.thrown_value().value()["cause"],
            js_json!({"name":"Error","message":"extension-display"})
        );
        let original = callback.source().unwrap().downcast_ref::<AgentHarnessError>().unwrap();
        assert!(original.source().unwrap().downcast_ref::<ExtensionError>().is_some());
    }
}
