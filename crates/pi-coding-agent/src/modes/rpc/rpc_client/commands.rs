use super::*;

impl RpcClient {
    async fn send_and_check_success(&self, body: RpcCommandBody) -> Result<(), RpcClientError> {
        let response = self.send(body).await?;
        get_data(&response).map(|_| ())
    }

    pub async fn prompt(
        &self,
        message: impl Into<JsString>,
        images: Option<Vec<ImageContent>>,
    ) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::Prompt {
            message: message.into(),
            images,
            streaming_behavior: None,
        })
        .await
    }

    pub async fn steer(
        &self,
        message: impl Into<JsString>,
        images: Option<Vec<ImageContent>>,
    ) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::Steer {
            message: message.into(),
            images,
        })
        .await
    }

    pub async fn follow_up(
        &self,
        message: impl Into<JsString>,
        images: Option<Vec<ImageContent>>,
    ) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::FollowUp {
            message: message.into(),
            images,
        })
        .await
    }

    pub async fn abort(&self) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::Abort).await
    }

    pub async fn interrupt(&self) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::Interrupt).await
    }

    pub async fn new_session(&self, parent_session: Option<JsString>) -> Result<CancelledResult, RpcClientError> {
        let response = self.send(RpcCommandBody::NewSession { parent_session }).await?;
        response_data(&response, "new_session")
    }

    pub async fn get_state(&self) -> Result<RpcSessionState, RpcClientError> {
        let response = self.send(RpcCommandBody::GetState).await?;
        response_data(&response, "get_state")
    }

    pub async fn set_model(
        &self,
        provider: impl Into<JsString>,
        model_id: impl Into<JsString>,
    ) -> Result<ModelReference, RpcClientError> {
        let response = self
            .send(RpcCommandBody::SetModel {
                provider: provider.into(),
                model_id: model_id.into(),
            })
            .await?;
        response_data(&response, "set_model")
    }

    pub async fn cycle_model(&self) -> Result<Option<CycleModelResult>, RpcClientError> {
        let response = self.send(RpcCommandBody::CycleModel { direction: None }).await?;
        response_data(&response, "cycle_model")
    }

    pub async fn get_available_models(&self) -> Result<Vec<ModelInfo>, RpcClientError> {
        let response = self.send(RpcCommandBody::GetAvailableModels).await?;
        response_field_data(&response, "get_available_models", "models")
    }

    pub async fn set_thinking_level(&self, level: ThinkingLevel) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetThinkingLevel { level })
            .await
    }

    pub async fn cycle_thinking_level(&self) -> Result<Option<CycleThinkingLevelResult>, RpcClientError> {
        let response = self.send(RpcCommandBody::CycleThinkingLevel).await?;
        response_data(&response, "cycle_thinking_level")
    }

    pub async fn set_steering_mode(&self, mode: QueueMode) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetSteeringMode { mode })
            .await
    }

    pub async fn set_follow_up_mode(&self, mode: QueueMode) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetFollowUpMode { mode })
            .await
    }

    pub async fn set_auto_compaction(&self, enabled: bool) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetAutoCompaction { enabled })
            .await
    }

    pub async fn compact(&self, custom_instructions: Option<JsString>) -> Result<CompactionResult, RpcClientError> {
        let response = self.send(RpcCommandBody::Compact { custom_instructions }).await?;
        response_data(&response, "compact")
    }

    pub async fn set_auto_retry(&self, enabled: bool) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetAutoRetry { enabled })
            .await
    }

    pub async fn abort_retry(&self) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::AbortRetry).await
    }

    pub async fn bash(&self, command: impl Into<JsString>) -> Result<BashResult, RpcClientError> {
        let response = self
            .send(RpcCommandBody::Bash {
                command: command.into(),
                exclude_from_context: None,
            })
            .await?;
        response_data(&response, "bash")
    }

    pub async fn abort_bash(&self) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::AbortBash).await
    }

    /// Detach the running tool into a background job, if a detachable call is active.
    pub async fn detach_running_tool(&self) -> Result<bool, RpcClientError> {
        let response = self.send(RpcCommandBody::DetachRunningTool).await?;
        response_field_data(&response, "detach_running_tool", "detached")
    }

    pub async fn get_session_stats(&self) -> Result<SessionStats, RpcClientError> {
        let response = self.send(RpcCommandBody::GetSessionStats).await?;
        response_data(&response, "get_session_stats")
    }

    pub async fn export_html(&self, output_path: Option<JsString>) -> Result<ExportHtmlResult, RpcClientError> {
        let response = self.send(RpcCommandBody::ExportHtml { output_path }).await?;
        response_data(&response, "export_html")
    }

    pub async fn switch_session(&self, session_path: impl Into<JsString>) -> Result<CancelledResult, RpcClientError> {
        let response = self
            .send(RpcCommandBody::SwitchSession {
                session_path: session_path.into(),
            })
            .await?;
        response_data(&response, "switch_session")
    }

    pub async fn fork(&self, entry_id: impl Into<JsString>) -> Result<ForkResult, RpcClientError> {
        let response = self
            .send(RpcCommandBody::Fork {
                entry_id: entry_id.into(),
            })
            .await?;
        response_data(&response, "fork")
    }

    pub async fn clone_session(&self) -> Result<CancelledResult, RpcClientError> {
        let response = self.send(RpcCommandBody::Clone).await?;
        response_data(&response, "clone")
    }

    pub async fn get_fork_messages(&self) -> Result<Vec<ForkMessage>, RpcClientError> {
        let response = self.send(RpcCommandBody::GetForkMessages).await?;
        response_field_data(&response, "get_fork_messages", "messages")
    }

    pub async fn get_entries(&self, since: Option<JsString>) -> Result<EntriesResult, RpcClientError> {
        let response = self
            .send(RpcCommandBody::GetEntries {
                since,
                custom_type: None,
            })
            .await?;
        response_data(&response, "get_entries")
    }

    pub async fn get_tree(&self) -> Result<TreeResult, RpcClientError> {
        let response = self.send(RpcCommandBody::GetTree).await?;
        response_data(&response, "get_tree")
    }

    pub async fn update_compaction_summary(
        &self,
        entry_id: impl Into<JsString>,
        summary: impl Into<JsString>,
    ) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::UpdateCompactionSummary {
            entry_id: entry_id.into(),
            summary: summary.into(),
        })
        .await
    }

    pub async fn materialize_compaction_summary(
        &self,
        entry_id: impl Into<JsString>,
    ) -> Result<MaterializedSummary, RpcClientError> {
        let response = self
            .send(RpcCommandBody::MaterializeCompactionSummary {
                entry_id: entry_id.into(),
            })
            .await?;
        response_data(&response, "materialize_compaction_summary")
    }

    pub async fn abort_compaction_summary_materialization(&self) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::AbortCompactionSummaryMaterialization)
            .await
    }

    pub async fn get_last_assistant_text(&self) -> Result<Option<JsString>, RpcClientError> {
        let response = self.send(RpcCommandBody::GetLastAssistantText).await?;
        response_field_data(&response, "get_last_assistant_text", "text")
    }

    pub async fn set_session_name(&self, name: impl Into<JsString>) -> Result<(), RpcClientError> {
        self.send_and_check_success(RpcCommandBody::SetSessionName { name: name.into() })
            .await
    }

    pub async fn get_messages(&self) -> Result<Vec<pi_agent_core::agent::AgentMessage>, RpcClientError> {
        let response = self.send(RpcCommandBody::GetMessages).await?;
        response_field_data(&response, "get_messages", "messages")
    }

    pub async fn get_commands(&self) -> Result<Vec<RpcSlashCommand>, RpcClientError> {
        let response = self.send(RpcCommandBody::GetCommands).await?;
        response_field_data(&response, "get_commands", "commands")
    }
}

fn get_data(response: &JsValue) -> Result<Option<&JsValue>, RpcClientError> {
    if response.get("success").is_some_and(js_json::is_truthy) {
        return Ok(response.get("data"));
    }
    let message = match response.get("error") {
        None => JsString::default(),
        Some(value) => js_json::to_js_string(value).map_err(|message| RpcClientError::TypeError {
            message: message.into(),
        })?,
    };
    Err(RpcClientError::CommandFailed { message })
}

fn response_data<T: DeserializeOwned + Serialize>(response: &JsValue, command: &str) -> Result<T, RpcClientError> {
    decode_data(get_data(response)?, command)
}

fn response_field_data<T: DeserializeOwned + Serialize>(
    response: &JsValue,
    command: &str,
    field: &str,
) -> Result<T, RpcClientError> {
    let data = get_data(response)?;
    let absent = match data {
        None => Some("undefined"),
        Some(JsValue::Null) => Some("null"),
        _ => None,
    };
    if let Some(absent) = absent {
        return Err(RpcClientError::TypeError {
            message: format!("Cannot read properties of {absent} (reading '{field}')").into(),
        });
    }
    decode_data(data.and_then(|data| data.get(field)), command)
}

fn decode_data<T: DeserializeOwned + Serialize>(data: Option<&JsValue>, command: &str) -> Result<T, RpcClientError> {
    let data = data.ok_or_else(|| RpcClientError::MissingData {
        command: command.to_owned(),
    })?;
    let value: T = js_json::from_value(data).map_err(|error| RpcClientError::InvalidData {
        command: command.to_owned(),
        message: error.to_string(),
    })?;
    let encoded = js_json::to_value(&value).map_err(|error| RpcClientError::InvalidData {
        command: command.to_owned(),
        message: error.to_string(),
    })?;
    if &encoded != data {
        return Err(RpcClientError::InvalidData {
            command: command.to_owned(),
            message: "declared return type cannot preserve this response value".to_owned(),
        });
    }
    Ok(value)
}
