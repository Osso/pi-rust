//! Query actor: drives one Claude query, decodes frames, parks at Pi tool boundaries and delivers steering and results.

mod account_frames;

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
        self.write_initial_prompt(context, process).await?;
        self.pump_query(launch, process).await?;
        self.logs()?.debug(pi_js_compat::js_format!(
            "consumeQuery: for-await loop exited, wasAborted=false, capturedSessionId={}",
            self.captured_session_label()
        ))?;
        self.release_pending_calls(&"Query ended".into(), process).await?;

        process.close().await
    }

    fn logs(&self) -> Result<&super::super::logging::Logs, CallbackError> {
        self.logs.as_ref().map_err(std::clone::Clone::clone)
    }

    fn captured_session_label(&self) -> JsString {
        self.native_session
            .as_deref()
            .map_or_else(|| "none".into(), super::super::logging::truncate_session_id)
    }

    async fn write_initial_prompt(&self, context: &Context, process: &mut ClaudeProcess) -> Result<(), CallbackError> {
        let prompt = if self.quota_retry_prompt {
            super::super::prompt::quota_retry_content(context)?
        } else {
            prompt_content(context)?
        };
        let written = process.write(&user_message(prompt, false)).await;
        if let Err(error) = &written {
            self.logs()?
                .debug_error("provider: initial prompt push rejected:", error)?;
        }
        written
    }

    async fn pump_query(&mut self, launch: &LaunchOptions, process: &mut ClaudeProcess) -> Result<(), CallbackError> {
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
                    None => return Ok(()),
                    Some(frame) => self.consume_frame(frame, launch, process).await?,
                }
            }
        }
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
            self.record_detached_result_error(frame);
            return Ok(());
        }
        self.logs()?.before_frame(frame, &self.decoder)?;
        let events = self.decoder.decode(frame)?;
        self.logs()?.after_frame(frame, &self.decoder)?;
        self.push_decoded_events(events);
        if self.decoder.parked {
            self.current.take();
        }
        Ok(())
    }

    fn record_detached_result_error(&mut self, frame: &JsValue) {
        if string(frame, "type") == "result"
            && let Some(error) = super::super::stream::result_error(frame)
        {
            self.decoder.output.stop_reason = StopReason::Error;
            self.decoder.output.error_message = Some(error);
        }
    }

    fn push_decoded_events(&self, events: Vec<AssistantMessageEvent>) {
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
        match result {
            Ok(()) => self.log_successful_completion(owned, aborted),
            Err(error) => self.log_failed_completion(error, owned, aborted, model),
        }
    }

    fn log_successful_completion(&self, owned: bool, aborted: bool) -> Result<(), CallbackError> {
        let logs = self.logs()?;
        if aborted {
            logs.debug(pi_js_compat::js_format!(
                "consumeQuery: for-await loop exited, wasAborted=true, capturedSessionId={}",
                self.captured_session_label()
            ))?;
        }
        let reason = super::super::logging::stop_reason(self.decoder.output.stop_reason);
        let error = self
            .decoder
            .output
            .error_message
            .clone()
            .unwrap_or_else(|| "undefined".into());
        logs.debug(pi_js_compat::js_format!(
            "provider: consumeQuery completed, stopReason={}, error={}, aborted={}",
            reason,
            error,
            bool_label(aborted)
        ))?;
        if !owned {
            return logs.debug("provider: discarded query completed, leaving session and stream to its replacement");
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
        Ok(())
    }

    fn log_failed_completion(
        &self,
        error: &CallbackError,
        owned: bool,
        aborted: bool,
        model: &str,
    ) -> Result<(), CallbackError> {
        let logs = self.logs()?;
        logs.debug_error(
            pi_js_compat::js_format!(
                "provider: query error, model={}, aborted={}, error=",
                model,
                bool_label(aborted)
            ),
            error,
        )?;
        if !owned {
            return logs
                .debug("provider: discarded query ended in error, leaving session and stream to its replacement");
        }
        if !self.is_reentrant {
            logs.debug("provider: clearing activeQuery before error stream completion")?;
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
    fn prompt_stream_live(&self) -> bool {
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
        live
    }
    async fn deliver_steer(&mut self, content: JsValue, process: &mut ClaudeProcess) -> Result<(), CallbackError> {
        let text = steer_text(&content);
        let live = self.prompt_stream_live();
        let logs = self.logs()?;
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
        self.logs()?
            .debug_deliver_results(context, &self.pending_calls, &self.pending_results)?;
        let (results, _) = super::super::logging_tools::tail_results(context);
        for result in results {
            self.accept_result(result, process).await?;
        }
        if !self.pending_calls.is_empty() {
            self.warn_waiting_handlers()?;
        }
        Ok(())
    }

    async fn accept_result(
        &mut self,
        result: &pi_ai::types::ToolResultMessage,
        process: &mut ClaudeProcess,
    ) -> Result<(), CallbackError> {
        let id = &result.tool_call_id;
        if id.is_empty() {
            return self
                .logs()?
                .debug("WARNING: tool result without toolCallId, cannot match");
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
        Ok(())
    }

    fn warn_waiting_handlers(&self) -> Result<(), CallbackError> {
        let waiting = self.pending_calls.len();
        let ui = self
            .ui
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(ui) = ui else {
            return Ok(());
        };
        ui.notify(
            &pi_js_compat::js_format!(
                "Claude bridge: {} tool handler(s) still waiting — provider may be stuck",
                waiting
            ),
            Some(crate::core::extensions::types::NotifyType::Warning),
        )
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
                    self.park_tool_call(frame, message, process).await
                } else {
                    self.send_mcp_response(frame, Ok(mcp_result(message, &self.tools)?), process)
                        .await
                }
            }
            "hook_callback" => {
                let result = if self.turn_ended {
                    JsValue::object([("continue", JsValue::Bool(false))])
                } else {
                    JsValue::Object(Default::default())
                };
                process.write_control_reply(&control_response(frame, result)).await
            }
            _ => {
                process
                    .write_control_reply(&control_response(frame, JsValue::Object(Default::default())))
                    .await
            }
        }
    }

    async fn park_tool_call(
        &mut self,
        frame: &JsValue,
        message: &JsValue,
        process: &mut ClaudeProcess,
    ) -> Result<(), CallbackError> {
        let params = message.get("params").unwrap_or(&pi_js_compat::js_json::JS_NULL);
        let name = string(params, "name");
        let call_id = params
            .get("_meta")
            .and_then(|v| v.get("claudecode/toolUseId"))
            .and_then(JsValue::as_string);
        if !self.tools.iter().any(|t| name == t.name.as_str()) {
            let error = pi_js_compat::js_format!("Unknown tool: {}", name);
            return self.send_mcp_response(frame, Err(error), process).await;
        }
        let Some(call_id) = call_id else {
            let error = pi_js_compat::js_format!(
                "{}: tools/call is missing _meta[\"claudecode/toolUseId\"] — cannot pair the result with its tool call",
                name
            );
            return self.send_mcp_response(frame, Err(error), process).await;
        };
        let id = call_id
            .to_utf8()
            .map_err(|_| CallbackError::new("Invalid Claude tool-use id"))?;
        self.logs()?.debug(pi_js_compat::js_format!(
            "mcp handler: {} [{}] → {}",
            name,
            call_id,
            self.queued_result_status(&id)
        ))?;
        self.pending_calls.insert(id, frame.clone());
        self.publish_pending_count();
        self.flush_results(process).await
    }

    fn queued_result_status(&self, id: &str) -> String {
        if self.pending_results.contains_key(id) {
            format!("resolved from queue ({} remaining)", self.pending_results.len() - 1)
        } else {
            "waiting".into()
        }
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

fn bool_label(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn steer_text(content: &JsValue) -> JsString {
    content.as_array().map_or_else(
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
    )
}
