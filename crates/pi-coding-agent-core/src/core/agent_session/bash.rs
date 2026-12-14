use super::*;

impl AgentSession {
    /// Executes a bash command, records the result, and streams output.
    pub async fn execute_bash(
        &self,
        command: &JsString,
        on_chunk: Option<crate::core::bash_executor::BashChunkCallback>,
        options: ExecuteBashOptions,
    ) -> Result<crate::core::bash_executor::BashResult, AgentSessionError> {
        use crate::core::bash_executor::{BashExecutorOptions, execute_user_bash_with_operations};

        let controller_abort = AbortController::new();
        let abort = controller_abort.signal();
        let call_id = self.inner.next_bash_call_id.fetch_add(1, Ordering::SeqCst);
        lock(&self.inner.bash_abort_controllers).push((call_id, controller_abort));
        // Remove this call's controller even when the call is dropped mid-run.
        let _registration = BashCallRegistration {
            inner: &self.inner,
            call_id,
        };
        let (resolved_command, shell_path) = self.read_prefixed_bash_command(command);
        let operations = options.operations.clone().unwrap_or_else(|| {
            Arc::new(crate::core::tools::bash::create_local_bash_operations(
                shell_path.as_ref(),
            ))
        });
        let (cwd, session_id, computer_use) = self.read_session_tool_context().await?;
        let result = execute_user_bash_with_operations(
            &resolved_command,
            &cwd,
            operations,
            &BashExecutorOptions {
                on_chunk,
                signal: Some(abort.clone()),
            },
            session_id,
            computer_use,
        )
        .await;
        match result {
            Ok(result) => {
                self.record_bash_result(command, &result, options.exclude_from_context);
                Ok(result)
            }
            Err(cause) => Err(error(cause.message)),
        }
    }

    /// Applies the configured shell command prefix and returns the shell path setting.
    fn read_prefixed_bash_command(&self, command: &JsString) -> (JsString, Option<JsString>) {
        let (prefix, shell_path) = {
            let settings = lock(&self.inner.settings_manager);
            (settings.get_shell_command_prefix().cloned(), settings.get_shell_path())
        };
        let resolved_command = match prefix.filter(|prefix| !prefix.is_empty()) {
            Some(prefix) => prefix + "\n" + command,
            None => command.clone(),
        };
        (resolved_command, shell_path)
    }

    /// The session's cwd, ID and computer use flag for a user shell command.
    async fn read_session_tool_context(&self) -> Result<(JsString, JsString, bool), AgentSessionError> {
        let permission = crate::core::extensions::types::worker_computer_use().await?;
        let manager = lock(&self.inner.session_manager);
        Ok((
            manager.get_cwd().to_owned(),
            manager.get_session_id().to_owned(),
            match permission {
                Some(value) => value,
                None => manager.is_computer_use_enabled()?,
            },
        ))
    }

    /// Records a bash execution result in session history.
    pub fn record_bash_result(
        &self,
        command: &JsString,
        result: &crate::core::bash_executor::BashResult,
        exclude_from_context: Option<bool>,
    ) {
        let bash_message = BashExecutionMessage {
            role: BashExecutionRole::BashExecution,
            command: command.clone(),
            output: result.output.clone(),
            exit_code: result.exit_code,
            cancelled: result.cancelled,
            truncated: result.truncated,
            full_output_path: result.full_output_path.clone(),
            timestamp: pi_js_compat::date::js_now_millis() as f64,
            exclude_from_context,
        };
        if self.is_streaming() {
            lock(&self.inner.pending_bash_messages).push(bash_message);
            return;
        }
        self.commit_bash_messages(std::iter::once(bash_message));
    }

    /// Cancels a running bash command.
    pub fn abort_bash(&self) {
        let controllers: Vec<_> = lock(&self.inner.bash_abort_controllers)
            .iter()
            .map(|(_, controller)| controller.clone())
            .collect();
        for controller in controllers {
            controller.abort(None);
        }
    }

    pub fn is_bash_running(&self) -> bool {
        !lock(&self.inner.bash_abort_controllers).is_empty()
    }

    // Detach errors propagate to the caller.
    pub fn detach_running_tool(&self) -> Result<bool, CallbackError> {
        self.inner
            .tool_detach_registry
            .as_ref()
            .map_or(Ok(false), |registry| registry.detach_running())
    }

    pub fn detach_all_running_tools(&self) -> Result<(), CallbackError> {
        if let Some(registry) = &self.inner.tool_detach_registry {
            registry.detach_all()?;
        }
        Ok(())
    }

    pub fn detach_bash_tool(&self) -> Result<bool, CallbackError> {
        self.detach_running_tool()
    }

    /// Tool call ids that can detach now, oldest first.
    pub fn detachable_tool_call_ids(&self) -> Vec<JsString> {
        self.inner
            .tool_detach_registry
            .as_ref()
            .map(|registry| registry.running_tool_call_ids())
            .unwrap_or_default()
    }

    pub fn detach_tool_call(
        &self,
        tool_call_id: &JsString,
    ) -> Result<crate::core::tool_detach_registry::ToolCallDetach, CallbackError> {
        self.inner.tool_detach_registry.as_ref().map_or(
            Ok(crate::core::tool_detach_registry::ToolCallDetach::NotActive),
            |registry| registry.detach_tool_call(tool_call_id),
        )
    }

    pub fn has_detachable_tool(&self) -> bool {
        self.inner
            .tool_detach_registry
            .as_ref()
            .is_some_and(|registry| registry.has_running())
    }

    pub fn has_detachable_bash_tool(&self) -> bool {
        self.has_detachable_tool()
    }

    pub fn has_pending_bash_messages(&self) -> bool {
        !lock(&self.inner.pending_bash_messages).is_empty()
    }

    pub(super) fn flush_pending_bash_messages(&self) {
        let mut pending = lock(&self.inner.pending_bash_messages);
        if pending.is_empty() {
            return;
        }
        let messages = std::mem::take(&mut *pending);
        drop(pending);
        self.commit_bash_messages(messages);
    }

    pub(super) fn commit_bash_messages(&self, messages: impl IntoIterator<Item = BashExecutionMessage>) {
        let mut committed = Vec::new();
        for bash_message in messages {
            let message = bash_message_to_agent_message(&bash_message);
            let identity = self.inner.agent.append_message(message.clone());
            let mut manager = lock(&self.inner.session_manager);
            if let Err(error) = manager
                .append_message(message.clone())
                .and_then(|id| manager.bind_message_identity(&id, identity))
            {
                crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message().clone());
            }
            drop(manager);
            committed.push(message);
        }
        self.emit(&AgentSessionEvent::BashMessagesCommitted(BashMessagesCommittedEvent {
            event_type: "bash_messages_committed",
            messages: committed,
        }));
    }

    // =========================================================================
    // Session management
    // =========================================================================
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BashExecutionWire<'a> {
    role: &'static str,
    command: &'a JsString,
    output: &'a JsString,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "pi_js_compat::number::serialize_option"
    )]
    exit_code: Option<f64>,
    cancelled: bool,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_output_path: Option<&'a JsString>,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    timestamp: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    exclude_from_context: Option<bool>,
}

fn bash_message_to_agent_message(message: &BashExecutionMessage) -> AgentMessage {
    let wire = BashExecutionWire {
        role: "bashExecution",
        command: &message.command,
        output: &message.output,
        exit_code: message.exit_code,
        cancelled: message.cancelled,
        truncated: message.truncated,
        full_output_path: message.full_output_path.as_ref(),
        timestamp: message.timestamp,
        exclude_from_context: message.exclude_from_context,
    };
    AgentMessage::Custom(
        pi_js_compat::js_json::to_value(&wire)
            .expect("bash message serializes")
            .as_object()
            .expect("bash message object")
            .clone(),
    )
}
