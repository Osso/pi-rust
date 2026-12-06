//! Query actor: drives one Claude query, decodes frames, parks at Pi tool boundaries and delivers steering and results.

use super::*;

pub(super) struct QueryActor {
    model: Model,
    pub(super) decoder: StreamDecoder,
    pub(super) current: Option<Sender>,
    commands: mpsc::UnboundedReceiver<QueryCommand>,
    pub(super) stop: pi_js_compat::abort::AbortSignal,
    pub(super) tool_ids: Arc<Mutex<HashSet<String>>>,
    tools: Vec<Tool>,
    pub(super) pending_calls: indexmap::IndexMap<String, JsValue>,
    pub(super) pending_results: HashMap<String, JsValue>,
    turn_ended: bool,
    pub(super) native_session: Option<String>,
    accounts: SharedAccounts,
    rate_limit_rejection: Option<JsValue>,
    pub(super) quota_retry_profile: Option<String>,
    quota_retry_prompt: bool,
    pub(super) latest_cursor: usize,
    pub(super) quota_failed: bool,
    pub(super) observations: Arc<Mutex<QueryObservations>>,
    ui: SharedUi,
    warnings: super::super::rate_limit::WarningState,
    logs: Result<super::super::logging::Logs, CallbackError>,
    sessions: Arc<Mutex<Result<super::super::sessions::SessionStore, CallbackError>>>,
    pub(super) session_key: JsString,
    pub(super) missed_steer: bool,
    pub(super) is_reentrant: bool,
    #[cfg(test)]
    steer_write_fault: Arc<Mutex<Option<SteerWriteFault>>>,
}

impl QueryActor {
    pub(super) fn new(
        model: &Model,
        context: &Context,
        sender: Sender,
        commands: (mpsc::UnboundedReceiver<QueryCommand>, pi_js_compat::abort::AbortSignal),
        tool_ids: Arc<Mutex<HashSet<String>>>,
        bridge: &BridgeProvider,
        observations: Arc<Mutex<QueryObservations>>,
    ) -> Self {
        let tools = context.tools.clone().unwrap_or_default();
        Self {
            model: model.clone(),
            decoder: StreamDecoder::with_tools(model, tools.iter().map(|t| t.name.clone())),
            current: Some(sender),
            commands: commands.0,
            stop: commands.1,
            tool_ids,
            tools,
            pending_calls: indexmap::IndexMap::new(),
            pending_results: HashMap::new(),
            turn_ended: false,
            native_session: None,
            accounts: bridge.accounts.clone(),
            rate_limit_rejection: None,
            quota_retry_profile: None,
            quota_retry_prompt: false,
            latest_cursor: context.messages.len(),
            quota_failed: false,
            observations,
            ui: bridge.ui.clone(),
            warnings: Default::default(),
            logs: bridge.logs.clone(),
            sessions: bridge.sessions.clone(),
            session_key: "(none)".into(),
            missed_steer: false,
            is_reentrant: false,
            #[cfg(test)]
            steer_write_fault: bridge.steer_write_fault.clone(),
        }
    }

    pub(super) async fn run(
        &mut self,
        launch: &LaunchOptions,
        context: &Context,
        options: &SimpleStreamOptions,
    ) -> Result<(), CallbackError> {
        validate_tools(&self.tools)?;
        let signal = options.stream.request.signal.clone().unwrap_or_default();
        if signal.aborted() {
            self.mark_aborted();
            return Ok(());
        }
        let mut process = ClaudeProcess::spawn_child(launch)?;
        {
            let mut observation = self
                .observations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            observation.active = true;
            observation.prompt_stream = true;
        }
        let stop = self.stop.clone();
        let outcome = tokio::select! {
            biased;
            _ = signal.wait() => None,
            reason = stop.wait() => Some(Err(CallbackError::new(js_json::to_js_string(&reason.value()).map_err(CallbackError::new)?))),
            result = self.run_query(launch, context, &mut process) => Some(result),
        };
        match outcome {
            None => {
                self.mark_aborted();
                let released = self
                    .release_pending_calls(&"Operation aborted".into(), &mut process)
                    .await;
                process.cancel().await?;
                released
            }
            Some(Err(error)) => {
                process.terminate().await?;
                Err(error)
            }
            Some(Ok(())) => Ok(()),
        }
    }

    pub(super) fn reset_for_quota_retry(&mut self, context: &Context) {
        self.decoder = StreamDecoder::with_tools(&self.model, self.tools.iter().map(|tool| tool.name.clone()));
        self.pending_calls.clear();
        self.pending_results.clear();
        self.tool_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.turn_ended = false;
        self.native_session = None;
        self.rate_limit_rejection = None;
        self.quota_retry_profile = None;
        self.quota_retry_prompt = true;
        self.latest_cursor = context.messages.len();
        self.missed_steer = false;
        self.warnings = Default::default();
        self.observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .session_id = None;
        self.publish_pending_count();
    }

    async fn run_query(
        &mut self,
        launch: &LaunchOptions,
        context: &Context,
        process: &mut ClaudeProcess,
    ) -> Result<(), CallbackError> {
        process.initialize(launch).await?;
        let prompt = if self.quota_retry_prompt {
            super::super::prompt::quota_retry_content(context)?
        } else {
            prompt_content(context)?
        };
        if let Err(error) = process.write(&user_message(prompt, false)).await {
            self.logs
                .as_ref()
                .map_err(std::clone::Clone::clone)?
                .debug_error("provider: initial prompt push rejected:", &error)?;
            return Err(error);
        }
        loop {
            tokio::select! {
                command = self.commands.recv() => match command {
                    Some(QueryCommand::Shutdown { reason }) => {
                        self.tool_ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
                        return Err(CallbackError::new(reason));
                    }
                    Some(command) => self.deliver(command,process).await?,
                    None => { return Err(CallbackError::new("Claude query command channel closed")); },
                },
                frame = process.read() => match frame? {
                    None => break,
                    Some(frame) => self.consume_frame(frame, launch, process).await?,
                }
            }
        }
        self.logs
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .debug(pi_js_compat::js_format!(
                "consumeQuery: for-await loop exited, wasAborted=false, capturedSessionId={}",
                self.native_session
                    .as_deref()
                    .map_or_else(|| "none".into(), super::super::logging::truncate_session_id)
            ))?;
        self.release_pending_calls(&"Query ended".into(), process).await?;

        process.close().await
    }

    async fn consume_frame(
        &mut self,
        mut frame: JsValue,
        launch: &LaunchOptions,
        process: &mut ClaudeProcess,
    ) -> Result<(), CallbackError> {
        let kind = string(&frame, "type");
        record_sdk_message(&kind, &frame)?;
        if kind == "control_request" {
            return self.control(&frame, process).await;
        }
        if kind == "result" {
            process.end_input();
        }
        self.settle_account_frame(&mut frame, launch)?;
        if kind == "system" && string(&frame, "subtype") == "init" {
            let id = string(&frame, "session_id")
                .to_utf8()
                .map_err(|e| CallbackError::new(e.to_string()))?;
            self.native_session = Some(id.clone());
            self.observations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .session_id = Some(id);
        }
        self.decode(&frame)
    }

    fn settle_account_frame(&mut self, frame: &mut JsValue, launch: &LaunchOptions) -> Result<(), CallbackError> {
        if string(frame, "type") == "rate_limit_event" {
            self.logs
                .as_ref()
                .map_err(std::clone::Clone::clone)?
                .debug(pi_js_compat::js_format!(
                    "consumeQuery: rate_limit_event {}",
                    frame
                        .get("rate_limit_info")
                        .map_or_else(
                            || JsString::from("undefined"),
                            |value| JsString::from(js_json::stringify_lossless(value))
                        )
                        .slice(0, 300)
                ))?;
            if let Some(info) = frame.get("rate_limit_info")
                && let Some(message) = self.warnings.observe(info)
            {
                let ui = self
                    .ui
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                if let Some(ui) = ui {
                    ui.notify(&message, Some(crate::core::extensions::types::NotifyType::Warning))?;
                }
            }
            if let Some(info) = frame.get("rate_limit_info")
                && string(info, "status") == "rejected"
            {
                self.rate_limit_rejection = Some(info.clone());
            }
            return Ok(());
        }
        if string(frame, "type") != "result" {
            return Ok(());
        }
        self.logs
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .debug_served_context("result", frame, &self.model)?;
        let rejection = self.rate_limit_rejection.take();
        let result_error = super::super::stream::result_error(frame);
        if let (Some(error), Some(rejection)) = (&result_error, &rejection) {
            if let Some(retry_after_ms) = super::super::rate_limit::retry_after_ms_from_rejection(rejection)? {
                self.decoder.output.retry_after_ms = Some(retry_after_ms);
            }
            let labeled = super::super::rate_limit::label(rejection, error);
            if let JsValue::Object(fields) = frame {
                fields.insert("subtype".into(), JsValue::String("success".into()));
                fields.insert("is_error".into(), JsValue::Bool(true));
                fields.insert("result".into(), JsValue::String(labeled));
            }
        }
        if let Some(error) = super::super::stream::result_error(frame) {
            self.logs
                .as_ref()
                .map_err(std::clone::Clone::clone)?
                .debug(pi_js_compat::js_format!(
                    "consumeQuery: error result, subtype={}, error={}",
                    string(frame, "subtype"),
                    error
                ))?;
        }
        let Some(name) = launch.account_profile.as_deref() else {
            return Ok(());
        };
        let Some(error) = result_error else {
            return Ok(());
        };
        let Some(reset) = quota_rejection(&error, rejection.as_ref()) else {
            return Ok(());
        };
        self.quota_failed = true;
        let mut accounts = self.accounts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(manager) = accounts.as_mut().map_err(|e| e.clone())?
            && let Some(next_profile) = manager.reject(name, reset, super::super::account_state::now_seconds()?)?
        {
            self.quota_retry_profile = Some(next_profile);
        } else if accounts.as_ref().map_err(std::clone::Clone::clone)?.is_some() {
            *frame = JsValue::object([
                ("type", JsValue::String("result".into())),
                ("subtype", JsValue::String("success".into())),
                ("is_error", JsValue::Bool(true)),
                (
                    "result",
                    JsValue::String(super::super::account_state::ACCOUNTS_EXHAUSTED.into()),
                ),
            ]);
        }
        Ok(())
    }

    fn publish_pending_count(&self) {
        self.observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending_tool_calls = self.pending_calls.len();
    }
    pub(super) fn drain_pending_calls(&mut self, reason: &JsString) -> Vec<JsValue> {
        self.observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending_tool_calls = 0;
        self.pending_results.clear();
        std::mem::take(&mut self.pending_calls)
            .into_values()
            .map(|request| {
                let result = JsValue::object([(
                    "content",
                    JsValue::Array(vec![JsValue::object([
                        ("type", JsValue::String("text".into())),
                        ("text", JsValue::String(reason.clone())),
                    ])]),
                )]);
                mcp_response_frame(&request, Ok(result))
            })
            .collect()
    }

    async fn release_pending_calls(
        &mut self,
        reason: &JsString,
        process: &mut ClaudeProcess,
    ) -> Result<(), CallbackError> {
        let frames = self.drain_pending_calls(reason);
        // SDK resolves all parked callbacks before close, but does not await the
        // resulting transport writes. A blocked peer must not delay teardown.
        tokio::select! {
            biased;
            result = async { for frame in frames {process.write_control_reply(&frame).await?;} Ok(()) } => result,
            _ = std::future::ready(()) => Ok(()),
        }
    }

    fn mark_aborted(&mut self) {
        self.decoder.output.stop_reason = StopReason::Aborted;
        self.decoder.output.error_message = Some("Operation aborted".into());
        self.tool_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    fn decode(&mut self, frame: &JsValue) -> Result<(), CallbackError> {
        if self.current.is_none() {
            if string(frame, "type") == "result"
                && let Some(error) = super::super::stream::result_error(frame)
            {
                self.decoder.output.stop_reason = StopReason::Error;
                self.decoder.output.error_message = Some(error);
            }
            return Ok(());
        }
        self.logs
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .before_frame(frame, &self.decoder)?;
        let events = self.decoder.decode(frame)?;
        self.logs
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .after_frame(frame, &self.decoder)?;
        for event in events {
            if !self.decoder.parked
                && matches!(
                    event,
                    AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. }
                )
            {
                continue;
            }
            if let AssistantMessageEvent::ToolCallEnd { tool_call, .. } = &event {
                self.tool_ids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(tool_call.id.clone());
            }
            if let Some(sender) = &self.current {
                sender.push(event);
            }
        }
        if self.decoder.parked {
            self.current.take();
        }
        Ok(())
    }

    pub(super) fn log_completion(
        &self,
        result: &Result<(), CallbackError>,
        owned: bool,
        aborted: bool,
        model: &str,
    ) -> Result<(), CallbackError> {
        if result.is_err()
            && !self
                .observations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .active
        {
            return Ok(());
        }
        let logs = self.logs.as_ref().map_err(std::clone::Clone::clone)?;
        let reason = super::super::logging::stop_reason(self.decoder.output.stop_reason);
        match result {
            Ok(()) => {
                if aborted {
                    logs.debug(pi_js_compat::js_format!(
                        "consumeQuery: for-await loop exited, wasAborted=true, capturedSessionId={}",
                        self.native_session
                            .as_deref()
                            .map_or_else(|| "none".into(), super::super::logging::truncate_session_id)
                    ))?;
                }
                logs.debug(pi_js_compat::js_format!(
                    "provider: consumeQuery completed, stopReason={}, error={}, aborted={}",
                    reason,
                    self.decoder
                        .output
                        .error_message
                        .as_ref()
                        .cloned()
                        .unwrap_or_else(|| "undefined".into()),
                    if aborted { "true" } else { "false" }
                ))?;
                if !owned {
                    return logs
                        .debug("provider: discarded query completed, leaving session and stream to its replacement");
                }
                if aborted {
                    return logs.debug("provider: abort detected, marked sharedSession needsRebuild + forceRotate");
                }
                if !self.is_reentrant {
                    logs.debug("provider: clearing activeQuery before final stream completion")?;
                }
                if self.current.is_some() {
                    logs.debug_final_stream(&self.decoder.output)?;
                }
            }
            Err(error) => {
                logs.debug_error(
                    pi_js_compat::js_format!(
                        "provider: query error, model={}, aborted={}, error=",
                        model,
                        if aborted { "true" } else { "false" }
                    ),
                    error,
                )?;
                if !owned {
                    return logs.debug(
                        "provider: discarded query ended in error, leaving session and stream to its replacement",
                    );
                }
                if !self.is_reentrant {
                    logs.debug("provider: clearing activeQuery before error stream completion")?;
                }
            }
        }
        Ok(())
    }
    pub(super) fn finish(&mut self) {
        if let Some(sender) = self.current.take() {
            for event in self.decoder.finish_events() {
                sender.push(event);
            }
            sender.end(None);
        }
    }

    pub(super) fn fail(&mut self, error: CallbackError, aborted: bool) {
        self.decoder.output.stop_reason = if aborted {
            StopReason::Aborted
        } else {
            StopReason::Error
        };
        self.decoder.output.error_message.get_or_insert(error.message);
        self.finish();
    }

    async fn deliver(&mut self, command: QueryCommand, process: &mut ClaudeProcess) -> Result<(), CallbackError> {
        match command {
            QueryCommand::Shutdown { reason } => return Err(CallbackError::new(reason)),
            QueryCommand::EndTurn { context } => {
                self.turn_ended = true;
                self.latest_cursor += 1 + recent_tool_result_ids(&context).len();
                self.accept_results(&context, process).await?;
            }
            QueryCommand::Resume { sender, context } => {
                if self.current.is_some() {
                    self.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(format!("WARNING: currentPiStream overwritten before terminal event (tool-result); activeQuery={} pendingHandlers={}", self.observations.lock().unwrap_or_else(std::sync::PoisonError::into_inner).active, self.pending_calls.len()))?;
                }
                self.current = Some(sender);
                self.decoder = StreamDecoder::with_tools(&self.model, self.tools.iter().map(|t| t.name.clone()));
                if matches!(context.messages.last(), Some(pi_ai::types::Message::User(_))) {
                    self.logs
                        .as_ref()
                        .map_err(std::clone::Clone::clone)?
                        .debug_prompt_blocks(&context)?;
                    self.deliver_steer(prompt_content(&context)?, process).await?;
                }
                self.latest_cursor = self.latest_cursor.max(context.messages.len());
                self.accept_results(&context, process).await?;
            }
        }
        Ok(())
    }

    fn mark_missed_steer(&mut self, text: &JsString) -> Result<(), CallbackError> {
        self.missed_steer = true;
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
            .map_err(|e| e.clone())?
            .mark_rebuild(&self.session_key, false);
        self.logs
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .debug(pi_js_compat::js_format!(
                "provider: steer never reached CC, marked query for rebuild: {}",
                text.slice(0, 60)
            ))
    }
    async fn write_steer(&self, content: JsValue, process: &mut ClaudeProcess) -> Result<(), CallbackError> {
        #[cfg(test)]
        if let Some(SteerWriteFault::Rejected(message)) = self
            .steer_write_fault
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Err(CallbackError::new(message));
        }
        process.write(&user_message(content, true)).await
    }
    async fn deliver_steer(&mut self, content: JsValue, process: &mut ClaudeProcess) -> Result<(), CallbackError> {
        let text = content.as_array().map_or_else(
            || content.as_string().cloned().unwrap_or_default(),
            |blocks| {
                JsString::join(
                    blocks.iter().map(|b| {
                        if string(b, "type") == "text" {
                            string(b, "text")
                        } else {
                            "[image]".into()
                        }
                    }),
                    "\n",
                )
            },
        );
        let live = self
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .prompt_stream;
        #[cfg(test)]
        let live = live
            && !matches!(
                self.steer_write_fault
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref(),
                Some(SteerWriteFault::MissingStream)
            );
        let logs = self.logs.as_ref().map_err(std::clone::Clone::clone)?;
        if !live {
            logs.debug(pi_js_compat::js_format!(
                "WARNING: steer with no prompt stream, dropping: {}",
                text.slice(0, 60)
            ))?;
            self.mark_missed_steer(&text)?;
        } else if let Err(error) = self.write_steer(content, process).await {
            logs.debug_error("provider: steer push rejected, delivering tool result anyway:", &error)?;
            self.mark_missed_steer(&text)?;
        } else {
            logs.debug(pi_js_compat::js_format!(
                "provider: steer written to CC stdin before tool result: {}",
                text.slice(0, 60)
            ))?;
        }
        Ok(())
    }
    async fn accept_results(&mut self, context: &Context, process: &mut ClaudeProcess) -> Result<(), CallbackError> {
        self.logs
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .debug_deliver_results(context, &self.pending_calls, &self.pending_results)?;
        let (results, _) = super::super::logging_tools::tail_results(context);
        for result in results {
            let id = &result.tool_call_id;
            if id.is_empty() {
                self.logs
                    .as_ref()
                    .map_err(std::clone::Clone::clone)?
                    .debug("WARNING: tool result without toolCallId, cannot match")?;
                continue;
            }
            let content = js_json::to_value(&result.content).map_err(|e| CallbackError::new(e.to_string()))?;
            let mcp_result = JsValue::object([
                ("content", super::super::convert::tool_result_to_mcp_content(&content)),
                ("isError", JsValue::Bool(result.is_error)),
            ]);
            if let Some(request) = self.pending_calls.shift_remove(id) {
                self.publish_pending_count();
                self.send_mcp_response(&request, Ok(mcp_result), process).await?;
            } else {
                self.pending_results.insert(id.clone(), mcp_result);
            }
        }
        if !self.pending_calls.is_empty() {
            let waiting = self.pending_calls.len();
            let ui = self
                .ui
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(ui) = ui {
                ui.notify(
                    &pi_js_compat::js_format!(
                        "Claude bridge: {} tool handler(s) still waiting — provider may be stuck",
                        waiting
                    ),
                    Some(crate::core::extensions::types::NotifyType::Warning),
                )?;
            }
        }
        Ok(())
    }

    async fn flush_results(&mut self, process: &mut ClaudeProcess) -> Result<(), CallbackError> {
        let ready: Vec<_> = self
            .pending_calls
            .keys()
            .filter(|id| self.pending_results.contains_key(*id))
            .cloned()
            .collect();
        for id in ready {
            if let (Some(request), Some(result)) =
                (self.pending_calls.shift_remove(&id), self.pending_results.remove(&id))
            {
                self.publish_pending_count();
                self.send_mcp_response(&request, Ok(result), process).await?;
            }
        }
        Ok(())
    }

    async fn control(&mut self, frame: &JsValue, process: &mut ClaudeProcess) -> Result<(), CallbackError> {
        let request = frame.get("request").unwrap_or(&pi_js_compat::js_json::JS_NULL);
        match string(request, "subtype")
            .to_utf8()
            .map_err(|_| CallbackError::new("Invalid Claude control subtype"))?
            .as_str()
        {
            "mcp_message" => {
                let message = request.get("message").unwrap_or(&pi_js_compat::js_json::JS_NULL);
                if string(message, "method") == "tools/call" {
                    let params = message.get("params").unwrap_or(&pi_js_compat::js_json::JS_NULL);
                    let name = string(params, "name");
                    let call_id = params
                        .get("_meta")
                        .and_then(|v| v.get("claudecode/toolUseId"))
                        .and_then(JsValue::as_string);
                    if !self.tools.iter().any(|t| name == t.name.as_str()) {
                        return self
                            .send_mcp_response(frame, Err(pi_js_compat::js_format!("Unknown tool: {}", name)), process)
                            .await;
                    }
                    let Some(call_id) = call_id else {
                        return self.send_mcp_response(frame, Err(pi_js_compat::js_format!("{}: tools/call is missing _meta[\"claudecode/toolUseId\"] — cannot pair the result with its tool call",name)),process).await;
                    };
                    let id = call_id
                        .to_utf8()
                        .map_err(|_| CallbackError::new("Invalid Claude tool-use id"))?;
                    self.logs
                        .as_ref()
                        .map_err(std::clone::Clone::clone)?
                        .debug(pi_js_compat::js_format!(
                            "mcp handler: {} [{}] → {}",
                            name,
                            call_id,
                            if self.pending_results.contains_key(&id) {
                                format!("resolved from queue ({} remaining)", self.pending_results.len() - 1)
                            } else {
                                "waiting".into()
                            }
                        ))?;
                    self.pending_calls.insert(id, frame.clone());
                    self.publish_pending_count();
                    self.flush_results(process).await?;
                } else {
                    self.send_mcp_response(frame, Ok(mcp_result(message, &self.tools)?), process)
                        .await?;
                }
            }
            "hook_callback" => {
                let result = if self.turn_ended {
                    JsValue::object([("continue", JsValue::Bool(false))])
                } else {
                    JsValue::Object(Default::default())
                };
                process.write_control_reply(&control_response(frame, result)).await?;
            }
            _ => {
                process
                    .write_control_reply(&control_response(frame, JsValue::Object(Default::default())))
                    .await?;
            }
        }
        Ok(())
    }

    async fn send_mcp_response(
        &self,
        request: &JsValue,
        result: Result<JsValue, JsString>,
        process: &mut ClaudeProcess,
    ) -> Result<(), CallbackError> {
        process.write_control_reply(&mcp_response_frame(request, result)).await
    }
}
