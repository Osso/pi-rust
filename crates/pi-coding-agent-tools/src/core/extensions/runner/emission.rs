//! Event emission: dispatching extension events to handlers and combining their results.

use super::*;

impl ExtensionRunner {
    async fn emit_session_before_switch(&self, event: &SessionBeforeSwitchEvent, ctx: &ExtensionContext) -> EmitResult {
        let mut result = None;
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.session_before_switch.get(callback_index).cloned()
            } {
                callback_index += 1;
                match handler.call(event.clone(), ctx.clone()).await {
                    Ok(Some(handler_result)) => {
                        if handler_result.cancel == Some(true) {
                            return EmitResult::SessionBeforeSwitch(handler_result);
                        }
                        result = Some(handler_result);
                    }
                    Ok(None) => {}
                    Err(error) => self.emit_handler_error(extension, "session_before_switch", error),
                }
            }
        }
        match result {
            Some(result) => EmitResult::SessionBeforeSwitch(result),
            None => EmitResult::None,
        }
    }

    async fn emit_session_before_fork(&self, event: &SessionBeforeForkEvent, ctx: &ExtensionContext) -> EmitResult {
        let mut result = None;
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.session_before_fork.get(callback_index).cloned()
            } {
                callback_index += 1;
                match handler.call(event.clone(), ctx.clone()).await {
                    Ok(Some(handler_result)) => {
                        if handler_result.cancel == Some(true) {
                            return EmitResult::SessionBeforeFork(handler_result);
                        }
                        result = Some(handler_result);
                    }
                    Ok(None) => {}
                    Err(error) => self.emit_handler_error(extension, "session_before_fork", error),
                }
            }
        }
        match result {
            Some(result) => EmitResult::SessionBeforeFork(result),
            None => EmitResult::None,
        }
    }

    async fn emit_session_before_compact(
        &self,
        event: &SessionBeforeCompactEvent,
        ctx: &ExtensionContext,
    ) -> EmitResult {
        let mut result = None;
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration
                    .handlers
                    .session_before_compact
                    .get(callback_index)
                    .cloned()
            } {
                callback_index += 1;
                match handler.call(event.clone(), ctx.clone()).await {
                    Ok(Some(handler_result)) => {
                        if handler_result.cancel == Some(true) {
                            return EmitResult::SessionBeforeCompact(handler_result);
                        }
                        result = Some(handler_result);
                    }
                    Ok(None) => {}
                    Err(error) => self.emit_handler_error(extension, "session_before_compact", error),
                }
            }
        }
        match result {
            Some(result) => EmitResult::SessionBeforeCompact(result),
            None => EmitResult::None,
        }
    }

    async fn emit_session_before_tree(&self, event: &SessionBeforeTreeEvent, ctx: &ExtensionContext) -> EmitResult {
        let mut result = None;
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.session_before_tree.get(callback_index).cloned()
            } {
                callback_index += 1;
                match handler.call(event.clone(), ctx.clone()).await {
                    Ok(Some(handler_result)) => {
                        if handler_result.cancel == Some(true) {
                            return EmitResult::SessionBeforeTree(handler_result);
                        }
                        result = Some(handler_result);
                    }
                    Ok(None) => {}
                    Err(error) => self.emit_handler_error(extension, "session_before_tree", error),
                }
            }
        }
        match result {
            Some(result) => EmitResult::SessionBeforeTree(result),
            None => EmitResult::None,
        }
    }

    async fn emit_compaction(&self, event: &CompactionEvent, ctx: &ExtensionContext) -> EmitResult {
        let mut result = None;
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.compaction.get(callback_index).cloned()
            } {
                callback_index += 1;
                match handler.call(event.clone(), ctx.clone()).await {
                    Ok(Some(handler_result)) => {
                        if handler_result.cancel == Some(true) || handler_result.compaction.is_some() {
                            return EmitResult::Compaction(handler_result);
                        }
                        result = Some(handler_result);
                    }
                    Ok(None) => {}
                    Err(error) => self.emit_handler_error(extension, "compaction", error),
                }
            }
        }
        match result {
            Some(result) => EmitResult::Compaction(result),
            None => EmitResult::None,
        }
    }

    fn emit_handler_error(&self, extension: &Extension, event: &str, error: HandlerError) {
        let extension_path = extension.read().path.clone();
        self.emit_error(ExtensionError {
            extension_path,
            event: event.into(),
            error: error.caught_message(),
            stack: error.stack,
        });
    }

    /// Emit a generic runner event, preserving extension order and error isolation.
    pub async fn emit(&self, event: &mut ExtensionEvent) -> EmitResult {
        let ctx = self.create_context();
        match event {
            ExtensionEvent::SessionBeforeSwitch(event) => {
                return self.emit_session_before_switch(event, &ctx).await;
            }
            ExtensionEvent::SessionBeforeFork(event) => {
                return self.emit_session_before_fork(event, &ctx).await;
            }
            ExtensionEvent::SessionBeforeCompact(event) => {
                return self.emit_session_before_compact(event, &ctx).await;
            }
            ExtensionEvent::SessionBeforeTree(event) => {
                return self.emit_session_before_tree(event, &ctx).await;
            }
            ExtensionEvent::Compaction(event) => {
                return self.emit_compaction(event, &ctx).await;
            }
            ExtensionEvent::SessionCompactionSource(event) => {
                let mut result = None;
                for extension in &self.extensions {
                    let mut callback_index = 0;
                    while let Some(handler) = {
                        let registration = extension.read();
                        registration
                            .handlers
                            .session_compaction_source
                            .get(callback_index)
                            .cloned()
                    } {
                        callback_index += 1;
                        match handler.call(event.clone(), ctx.clone()).await {
                            Ok(Some(handler_result)) => result = Some(handler_result),
                            Ok(None) => {}
                            Err(error) => {
                                self.emit_handler_error(extension, "session_compaction_source", error);
                            }
                        }
                    }
                }
                return match result {
                    Some(result) => EmitResult::SessionCompactionSource(result),
                    None => EmitResult::None,
                };
            }
            _ => {}
        }
        self.emit_void(event, &ctx).await;
        EmitResult::None
    }

    /// Start settled handlers before the public session event, without waiting for their completion.
    pub async fn emit_agent_settled_before(&self, emit_public_event: impl FnOnce() + Send) {
        let runner = self.clone();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (continue_tx, continue_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let mut event = ExtensionEvent::AgentSettled(AgentSettledEvent {});
            let mut emission = Box::pin(runner.emit(&mut event));
            let first_poll = std::future::poll_fn(|context| {
                std::task::Poll::Ready(std::future::Future::poll(emission.as_mut(), context))
            })
            .await;
            let _ = started_tx.send(());
            if first_poll.is_pending() {
                let _ = continue_rx.await;
                emission.await;
            }
        });
        let _ = started_rx.await;
        emit_public_event();
        let _ = continue_tx.send(());
    }

    async fn emit_agent_settled_handlers(&self, event: &AgentSettledEvent, ctx: &ExtensionContext) {
        let mut first_handler = true;
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.agent_settled.get(callback_index).cloned()
            } {
                callback_index += 1;
                let result = handler.call(event.clone(), ctx.clone()).await;
                if first_handler {
                    first_handler = false;
                    tokio::task::yield_now().await;
                }
                if let Err(error) = result {
                    self.emit_handler_error(extension, "agent_settled", error);
                }
            }
        }
    }

    async fn emit_void(&self, event: &mut ExtensionEvent, ctx: &ExtensionContext) {
        macro_rules! dispatch {
            ($payload:expr, $field:ident, $name:literal) => {{
                for extension in &self.extensions {
                    let mut callback_index = 0;
                    while let Some(handler) = {
                        let registration = extension.read();
                        registration.handlers.$field.get(callback_index).cloned()
                    } {
                        callback_index += 1;
                        if let Err(error) = handler.call((*$payload).clone(), ctx.clone()).await {
                            self.emit_handler_error(extension, $name, error);
                        }
                    }
                }
            }};
        }
        match event {
            ExtensionEvent::SessionStart(event) => dispatch!(event, session_start, "session_start"),
            ExtensionEvent::SessionInfoChanged(event) => {
                dispatch!(event, session_info_changed, "session_info_changed")
            }
            ExtensionEvent::BackgroundCompactionStart(event) => {
                dispatch!(event, background_compaction_start, "background_compaction_start")
            }
            ExtensionEvent::BackgroundCompactionEnd(event) => {
                dispatch!(event, background_compaction_end, "background_compaction_end")
            }
            ExtensionEvent::SessionCompact(event) => dispatch!(event, session_compact, "session_compact"),
            ExtensionEvent::SessionShutdown(event) => dispatch!(event, session_shutdown, "session_shutdown"),
            ExtensionEvent::SessionTree(event) => dispatch!(event, session_tree, "session_tree"),
            ExtensionEvent::AfterProviderResponse(event) => {
                dispatch!(event, after_provider_response, "after_provider_response")
            }
            ExtensionEvent::AgentStart(event) => dispatch!(event, agent_start, "agent_start"),
            ExtensionEvent::ModelRequestStart(event) => dispatch!(event, model_request_start, "model_request_start"),
            ExtensionEvent::ModelRequestEnd(event) => dispatch!(event, model_request_end, "model_request_end"),
            ExtensionEvent::AgentEnd(event) => dispatch!(event, agent_end, "agent_end"),
            ExtensionEvent::AgentSettled(event) => self.emit_agent_settled_handlers(event, ctx).await,
            ExtensionEvent::TurnStart(event) => dispatch!(event, turn_start, "turn_start"),
            ExtensionEvent::TurnEnd(event) => dispatch!(event, turn_end, "turn_end"),
            ExtensionEvent::MessageStart(event) => dispatch!(event, message_start, "message_start"),
            ExtensionEvent::MessageUpdate(event) => dispatch!(event.as_mut(), message_update, "message_update"),
            ExtensionEvent::ToolExecutionStart(event) => {
                dispatch!(event, tool_execution_start, "tool_execution_start")
            }
            ExtensionEvent::ToolExecutionUpdate(event) => {
                dispatch!(event, tool_execution_update, "tool_execution_update")
            }
            ExtensionEvent::ToolExecutionEnd(event) => {
                dispatch!(event, tool_execution_end, "tool_execution_end")
            }
            ExtensionEvent::ModelSelect(event) => dispatch!(event.as_mut(), model_select, "model_select"),
            ExtensionEvent::ThinkingLevelSelect(event) => {
                dispatch!(event, thinking_level_select, "thinking_level_select")
            }
            // Events with dedicated emit methods are not handled here.
            ExtensionEvent::ProjectTrust(_)
            | ExtensionEvent::ResourcesDiscover(_)
            | ExtensionEvent::SessionBeforeSwitch(_)
            | ExtensionEvent::SessionBeforeFork(_)
            | ExtensionEvent::SessionBeforeCompact(_)
            | ExtensionEvent::Compaction(_)
            | ExtensionEvent::SessionCompactionSource(_)
            | ExtensionEvent::RuntimeMailbox(_)
            | ExtensionEvent::SessionBeforeTree(_)
            | ExtensionEvent::Context(_)
            | ExtensionEvent::BeforeProviderRequest(_)
            | ExtensionEvent::BeforeAgentStart(_)
            | ExtensionEvent::MessageEnd(_)
            | ExtensionEvent::UserBash(_)
            | ExtensionEvent::Input(_)
            | ExtensionEvent::ToolCall(_)
            | ExtensionEvent::ToolResult(_) => {}
        }
    }

    pub async fn emit_runtime_mailbox(
        &self,
        event: RuntimeMailboxEvent,
    ) -> Result<RuntimeMailboxEventResult, HandlerError> {
        let ctx = self.create_context();
        let mut registrations = Vec::new();
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.runtime_mailbox.get(callback_index).cloned()
            } {
                callback_index += 1;
                registrations.push((extension, handler.clone()));
            }
        }
        for (extension, handler) in registrations {
            match handler.call(event.clone(), ctx.clone()).await {
                Ok(Some(result)) if result.handled => return Ok(result),
                Ok(_) => {}
                Err(error) => {
                    let path = extension.read().path.clone();
                    self.report_runtime_mailbox_handler_error(&path, &event, &error);
                    return Err(error);
                }
            }
        }
        Ok(RuntimeMailboxEventResult { handled: false })
    }

    fn report_runtime_mailbox_handler_error(
        &self,
        extension_path: &JsString,
        event: &RuntimeMailboxEvent,
        error: &HandlerError,
    ) {
        let _ = event;
        self.emit_error(ExtensionError {
            extension_path: extension_path.to_owned(),
            event: "runtime_mailbox".into(),
            error: error.caught_message(),
            stack: error.stack.clone(),
        });
    }

    pub async fn emit_message_end(&self, event: MessageEndEvent) -> Option<pi_agent_core::AgentMessage> {
        let ctx = self.create_context();
        let mut current_message = event.message.clone();
        let mut modified = false;

        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.message_end.get(callback_index).cloned()
            } {
                callback_index += 1;
                let current_event = MessageEndEvent {
                    message: current_message.clone(),
                };
                match handler.call(current_event.clone(), ctx.clone()).await {
                    Ok(Some(handler_result)) => {
                        let Some(message) = handler_result.message else {
                            continue;
                        };
                        if message.role() != current_message.role() {
                            let extension_path = extension.read().path.clone();
                            self.emit_error(ExtensionError {
                                extension_path,
                                event: "message_end".into(),
                                error: "message_end handlers must return a message with the same role".into(),
                                stack: None,
                            });
                            continue;
                        }
                        current_message = message;
                        modified = true;
                    }
                    Ok(None) => {}
                    Err(error) => self.emit_handler_error(extension, "message_end", error),
                }
            }
        }

        if modified { Some(current_message) } else { None }
    }

    pub async fn emit_tool_result(&self, event: ToolResultEvent) -> Option<ToolResultEventResult> {
        let ctx = self.create_context();
        let mut current_event = event;
        let mut modified = false;

        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.tool_result.get(callback_index).cloned()
            } {
                if self.assert_active().is_err() {
                    return None;
                }
                callback_index += 1;
                match handler.call(current_event.clone(), ctx.clone()).await {
                    Ok(Some(handler_result)) => {
                        if let Some(content) = handler_result.content {
                            current_event.content = content;
                            modified = true;
                        }
                        if let Some(details) = handler_result.details {
                            current_event.details = Some(details);
                            modified = true;
                        }
                        if let Some(is_error) = handler_result.is_error {
                            current_event.is_error = is_error;
                            modified = true;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => self.emit_handler_error(extension, "tool_result", error),
                }
            }
        }

        if !modified {
            return None;
        }
        Some(ToolResultEventResult {
            content: Some(current_event.content),
            details: current_event.details,
            is_error: Some(current_event.is_error),
            usage: None,
        })
    }

    fn registered_tool_approval_authority_target(&self) -> Result<Option<JsString>, HandlerError> {
        let registrations: Vec<JsString> = self
            .extensions
            .iter()
            .filter_map(|extension| extension.read().tool_approval_authority.clone())
            .collect();
        match registrations.as_slice() {
            [] => Ok(None),
            [authority_target] if !authority_target.is_empty() => Ok(Some(authority_target.clone())),
            _ => Err(HandlerError::new(
                "Invalid or conflicting tool approval authority registrations",
            )),
        }
    }

    fn find_tool_approval_authority_extension(&self) -> Result<Option<Extension>, HandlerError> {
        let Some(authority_target) = self.registered_tool_approval_authority_target()? else {
            return Ok(None);
        };
        let cwd = self.live().cwd.clone();
        let authority_path = resolve_path(
            &authority_target,
            &cwd,
            &super::super::loader::normalize_unicode_space_options(),
        )?;
        let authority = self
            .extensions
            .iter()
            .find(|extension| extension.read().resolved_path == authority_path)
            .cloned();
        let has_loaded_handlers = authority
            .as_ref()
            .is_some_and(|extension| !extension.read().handlers.tool_call.is_empty());
        if has_loaded_handlers {
            return Ok(authority);
        }
        Err(HandlerError::new(pi_js_compat::js_format!(
            "Tool approval authority has no loaded tool_call handlers: {}",
            authority_path
        )))
    }

    pub async fn emit_tool_approval_authority(
        &self,
        event: &mut ToolCallEvent,
    ) -> Result<Option<ToolCallEventResult>, HandlerError> {
        let Some(authority) = self.find_tool_approval_authority_extension()? else {
            return Ok(None);
        };
        let ctx = self.create_context();
        let mut callback_index = 0;
        while let Some(handler) = {
            let registration = authority.read();
            registration.handlers.tool_call.get(callback_index).cloned()
        } {
            callback_index += 1;
            if let Some(result) = handler.call(event.clone(), ctx.clone()).await? {
                if let Some(input) = &result.input {
                    event.input = input.clone();
                }
                if result.block == Some(true) {
                    return Ok(Some(result));
                }
            }
        }
        Ok(Some(ToolCallEventResult {
            block: Some(false),
            ..Default::default()
        }))
    }

    pub async fn emit_tool_call(&self, event: &mut ToolCallEvent) -> Result<Option<ToolCallEventResult>, HandlerError> {
        let ctx = self.create_context();
        let mut result = None;
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.tool_call.get(callback_index).cloned()
            } {
                callback_index += 1;
                let handler_result = handler.call(event.clone(), ctx.clone()).await?;
                if let Some(handler_result) = handler_result {
                    if let Some(input) = &handler_result.input {
                        event.input = input.clone();
                    }
                    if handler_result.block == Some(true) {
                        return Ok(Some(handler_result));
                    }
                    result = Some(handler_result);
                }
            }
        }
        Ok(result)
    }

    pub async fn emit_tool_gates(
        &self,
        event: &mut ToolCallEvent,
    ) -> Result<Option<ToolCallEventResult>, HandlerError> {
        let ctx = self.create_context();
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(gate) = {
                let registration = extension.read();
                registration.tool_gates.get(callback_index).cloned()
            } {
                callback_index += 1;
                let result = gate.call(event.clone(), ctx.clone()).await?;
                if let Some(result) = &result
                    && let Some(input) = &result.input
                {
                    event.input = input.clone();
                }
                if result.as_ref().is_some_and(|result| result.block == Some(true)) {
                    return Ok(result);
                }
            }
        }
        Ok(None)
    }

    pub async fn emit_approval_reviewers(
        &self,
        event: &mut ToolCallEvent,
    ) -> Result<Option<ApprovalReviewerResult>, HandlerError> {
        let ctx = self.create_context();
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(reviewer) = {
                let registration = extension.read();
                registration.approval_reviewers.get(callback_index).cloned()
            } {
                callback_index += 1;
                let result = reviewer.call(event.clone(), ctx.clone()).await?;
                let decision = apply_approval_reviewer_result(event, result);
                if decision.is_some() {
                    return Ok(decision);
                }
            }
        }
        Ok(None)
    }

    pub async fn emit_user_bash(&self, event: &UserBashEvent) -> Result<Option<UserBashEventResult>, HandlerError> {
        let ctx = self.create_context();
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.user_bash.get(callback_index).cloned()
            } {
                callback_index += 1;
                let result = match handler.call(event.clone(), ctx.clone()).await {
                    Ok(Some(result)) => result,
                    Ok(None) => continue,
                    Err(error) => {
                        self.emit_handler_error(extension, "user_bash", error.clone());
                        return Err(error);
                    }
                };
                if is_valid_user_bash_event_result(&result) {
                    return Ok(Some(result));
                }
                let error = HandlerError::new(
                    "Invalid user_bash handler result: return undefined for local execution or exactly one valid { operations } or { result } object",
                );
                self.emit_handler_error(extension, "user_bash", error.clone());
                return Err(error);
            }
        }
        Ok(None)
    }

    pub async fn emit_context(
        &self,
        messages: Vec<pi_agent_core::AgentMessage>,
    ) -> Result<Vec<pi_agent_core::AgentMessage>, HandlerError> {
        let ctx = self.create_context();
        let signal = ctx.signal()?;
        let mut current_messages = messages;

        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.context.get(callback_index).cloned()
            } {
                callback_index += 1;
                let event = ContextEvent {
                    messages: current_messages.clone(),
                };
                let call = handler.call(event, ctx.clone());
                let result = match &signal {
                    Some(signal) => call_context_handler_abortable(call, signal).await,
                    None => call.await,
                };
                match result {
                    Ok(Some(handler_result)) => {
                        if let Some(messages) = handler_result.messages {
                            current_messages = messages;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        if signal.as_ref().is_some_and(AbortSignal::aborted) {
                            return Err(error);
                        }
                        self.emit_handler_error(extension, "context", error);
                    }
                }
            }
        }

        Ok(current_messages)
    }

    pub async fn emit_before_provider_request(&self, payload: JsValue, model: pi_ai::types::Model) -> JsValue {
        let ctx = self.create_context();
        let mut current_payload = payload;
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration
                    .handlers
                    .before_provider_request
                    .get(callback_index)
                    .cloned()
            } {
                callback_index += 1;
                let event = BeforeProviderRequestEvent {
                    payload: current_payload.clone(),
                    model: model.clone(),
                };
                let result = handler.call(event, ctx.clone()).await;
                match result {
                    Ok(Some(handler_result)) => current_payload = handler_result,
                    Ok(None) => {}
                    Err(error) => self.emit_handler_error(extension, "before_provider_request", error),
                }
            }
        }
        current_payload
    }

    pub async fn emit_before_agent_start(
        &self,
        prompt: &JsString,
        images: Option<Vec<ImageContent>>,
        system_prompt: &JsString,
        system_prompt_options: BuildSystemPromptOptions,
    ) -> Option<BeforeAgentStartCombinedResult> {
        let current_system_prompt = Arc::new(Mutex::new(system_prompt.to_owned()));
        let getter = {
            let current_system_prompt = Arc::clone(&current_system_prompt);
            Arc::new(move || {
                current_system_prompt
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            })
        };
        let ctx = self.create_context().with_system_prompt_override(getter);
        let mut messages = Vec::new();
        let mut system_prompt_modified = false;

        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.before_agent_start.get(callback_index).cloned()
            } {
                callback_index += 1;
                let event = BeforeAgentStartEvent {
                    prompt: prompt.to_owned(),
                    images: images.clone(),
                    system_prompt: current_system_prompt
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone(),
                    system_prompt_options: system_prompt_options.clone(),
                };
                match handler.call(event, ctx.clone()).await {
                    Ok(Some(handler_result)) => {
                        if let Some(message) = handler_result.message {
                            messages.push(message);
                        }
                        if let Some(system_prompt) = handler_result.system_prompt {
                            *current_system_prompt
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) = system_prompt;
                            system_prompt_modified = true;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => self.emit_handler_error(extension, "before_agent_start", error),
                }
            }
        }

        if messages.is_empty() && !system_prompt_modified {
            return None;
        }
        Some(BeforeAgentStartCombinedResult {
            messages: if messages.is_empty() { None } else { Some(messages) },
            system_prompt: if system_prompt_modified {
                Some(
                    current_system_prompt
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone(),
                )
            } else {
                None
            },
        })
    }

    pub async fn emit_resources_discover(
        &self,
        cwd: &JsString,
        reason: ResourcesDiscoverReason,
    ) -> ResourcesDiscoverPaths {
        let ctx = self.create_context();
        let mut result = ResourcesDiscoverPaths::default();
        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.resources_discover.get(callback_index).cloned()
            } {
                callback_index += 1;
                let event = ResourcesDiscoverEvent {
                    cwd: cwd.to_owned(),
                    reason,
                };
                match handler.call(event, ctx.clone()).await {
                    Ok(Some(handler_result)) => {
                        if let Some(paths) = handler_result.skill_paths.filter(|paths| !paths.is_empty()) {
                            result.skill_paths.extend(paths.into_iter().map(|path| DiscoveredPath {
                                path,
                                extension_path: extension.read().path.clone(),
                            }));
                        }
                        if let Some(paths) = handler_result.prompt_paths.filter(|paths| !paths.is_empty()) {
                            result.prompt_paths.extend(paths.into_iter().map(|path| DiscoveredPath {
                                path,
                                extension_path: extension.read().path.clone(),
                            }));
                        }
                        if let Some(paths) = handler_result.theme_paths.filter(|paths| !paths.is_empty()) {
                            result.theme_paths.extend(paths.into_iter().map(|path| DiscoveredPath {
                                path,
                                extension_path: extension.read().path.clone(),
                            }));
                        }
                    }
                    Ok(None) => {}
                    Err(error) => self.emit_handler_error(extension, "resources_discover", error),
                }
            }
        }
        result
    }

    /// Emit `input`; transforms chain and `handled` short-circuits.
    pub async fn emit_input(
        &self,
        text: &JsString,
        images: Option<InputImages>,
        source: InputSource,
        streaming_behavior: Option<StreamingBehavior>,
    ) -> InputEventResult {
        let ctx = self.create_context();
        let mut current_text = text.to_owned();
        let mut current_images = images.clone();

        for extension in &self.extensions {
            let mut callback_index = 0;
            while let Some(handler) = {
                let registration = extension.read();
                registration.handlers.input.get(callback_index).cloned()
            } {
                callback_index += 1;
                let event = InputEvent {
                    text: current_text.clone(),
                    images: current_images.clone(),
                    source,
                    streaming_behavior,
                };
                match handler.call(event, ctx.clone()).await {
                    Ok(Some(InputEventResult::Handled)) => return InputEventResult::Handled,
                    Ok(Some(InputEventResult::Transform { text, images })) => {
                        current_text = text;
                        if let Some(images) = images {
                            current_images = Some(InputImages::new(images.as_slice().to_vec()));
                        }
                    }
                    Ok(Some(InputEventResult::Continue)) | Ok(None) => {}
                    Err(error) => self.emit_handler_error(extension, "input", error),
                }
            }
        }

        let images_changed = match (&current_images, &images) {
            (Some(current), Some(original)) => !current.ptr_eq(original),
            (None, None) => false,
            _ => true,
        };
        if &current_text != text || images_changed {
            InputEventResult::Transform {
                text: current_text,
                images: current_images,
            }
        } else {
            InputEventResult::Continue
        }
    }
}

async fn call_context_handler_abortable(
    future: BoxFuture<'_, Result<Option<ContextEventResult>, HandlerError>>,
    signal: &AbortSignal,
) -> Result<Option<ContextEventResult>, HandlerError> {
    if signal.aborted() {
        return Err(HandlerError::new("Agent run aborted"));
    }
    tokio::select! {
        result = future => result,
        _ = signal.wait() => Err(HandlerError::new("Agent run aborted")),
    }
}

fn apply_approval_reviewer_result(
    event: &mut ToolCallEvent,
    result: Option<ApprovalReviewerResult>,
) -> Option<ApprovalReviewerResult> {
    let result = result?;
    if let ApprovalReviewerResult::Allow {
        updated_input: Some(updated_input),
    } = &result
    {
        replace_tool_input(&mut event.input, updated_input);
    }
    Some(result)
}

fn replace_tool_input(target: &mut JsObject, source: &JsObject) {
    target.clear();
    for (key, value) in source {
        target.insert(key.clone(), value.clone());
    }
}
