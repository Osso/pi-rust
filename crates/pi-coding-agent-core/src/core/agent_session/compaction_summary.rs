use super::*;

impl AgentSession {
    pub fn update_compaction_summary(&self, entry_id: &JsString, summary: &JsString) -> Result<(), AgentSessionError> {
        let background_cache = {
            let mut manager = lock(&self.inner.session_manager);
            manager
                .update_compaction_summary(entry_id, summary)
                .map_err(|failure| error(failure.message().clone()))?;
            lock(&self.inner.background_compaction_cache).take()
        };
        if let Some(cache) = background_cache {
            cache.abort.abort(None);
        }
        let messages = lock(&self.inner.session_manager).build_session_context_with_identities();
        self.inner
            .agent
            .set_messages_with_identities(messages.0.messages, messages.1)?;
        Ok(())
    }

    /// Materializes a provider-native compaction summary.
    pub async fn materialize_compaction_summary(
        &self,
        entry_id: &JsString,
    ) -> Result<crate::core::compaction::MaterializeCompactionSummaryResult, AgentSessionError> {
        let (entry, model) = self.require_compaction_summary_materialization_target(entry_id)?;
        if lock(&self.inner.compaction_summary_materialization_abort_controller).is_some() {
            return Err(error("Compaction summary materialization is already running"));
        }
        let controller_abort = AbortController::new();
        let abort = controller_abort.signal();
        *lock(&self.inner.compaction_summary_materialization_abort_controller) = Some(controller_abort.clone());
        let result = async {
            let auth = self.get_required_request_auth(&model).await?;
            let settings = compaction_settings(&self.inner.settings_manager)?;
            let stream_fn = self.inner.agent.stream_fn();
            crate::core::compaction::materialize_compaction_summary(
                &entry,
                &model,
                &crate::core::compaction::MaterializeCompactionSummaryOptions {
                    reserve_tokens: settings.reserve_tokens,
                    api_key: auth.api_key,
                    headers: auth.headers,
                    env: auth.env,
                    signal: Some(abort),
                    stream_fn: Some(&stream_fn),
                    session_id: Some(self.session_id()),
                },
            )
            .await
            .map_err(|compaction_error| error(compaction_error.message()))
        }
        .await;
        *lock(&self.inner.compaction_summary_materialization_abort_controller) = None;
        result
    }

    pub(super) fn require_compaction_summary_materialization_target(
        &self,
        entry_id: &JsString,
    ) -> Result<(crate::core::session_manager::CompactionEntry, Model), AgentSessionError> {
        let entry = lock(&self.inner.session_manager)
            .get_entry(entry_id)
            .cloned()
            .ok_or_else(|| error(pi_js_compat::js_format!("Entry {} not found", entry_id)))?;
        let Some(compaction) = entry.as_compaction().map(std::borrow::Cow::into_owned) else {
            return Err(error(pi_js_compat::js_format!(
                "Entry {} is not a compaction",
                entry_id
            )));
        };
        let Some(checkpoint) = &compaction.provider_native else {
            return Err(error(pi_js_compat::js_format!(
                "Compaction entry {} has no provider-native checkpoint",
                entry_id
            )));
        };
        let model = self.inner.agent.model();
        let provider = &checkpoint["provider"];
        let api = &checkpoint["api"];
        let matching_provider = provider.as_string() == Some(&JsString::from(&model.provider));
        let matching_api = api.as_string() == Some(&JsString::from(&model.api));
        let supported_format = checkpoint["format"].as_string() == Some(&JsString::from("openai.responses.input"))
            && checkpoint["value"].as_array().is_some();
        if !matching_provider || !matching_api || !supported_format {
            return Err(error(pi_js_compat::js_format!(
                "Compaction summary materialization requires an active {}/{} model",
                pi_js_compat::js_json::to_js_string(provider).map_err(error)?,
                pi_js_compat::js_json::to_js_string(api).map_err(error)?
            )));
        }
        Ok((compaction, model))
    }

    pub(super) async fn get_required_request_auth(
        &self,
        model: &Model,
    ) -> Result<CompactionRequestAuth, AgentSessionError> {
        match self
            .inner
            .model_registry
            .get_api_key_and_headers(model)
            .await
            .map_err(|error| AgentSessionError::new(error.message))?
        {
            ResolvedRequestAuth::Err { error } => {
                return Err(normalize_required_request_auth_error(error, &model.provider));
            }
            ResolvedRequestAuth::Ok {
                api_key: Some(api_key),
                headers,
                env,
            } if !api_key.is_empty() => {
                return Ok(CompactionRequestAuth {
                    model: model.clone(),
                    api_key: Some(api_key),
                    headers: without_deleted_headers(headers.as_ref()),
                    env,
                });
            }
            ResolvedRequestAuth::Ok { .. } => {}
        }
        if self.inner.model_registry.is_using_oauth(model) {
            return Err(error(format!(
                "Authentication failed for \"{}\". Credentials may have expired or network is unavailable. Run '/login {}' to re-authenticate.",
                model.provider, model.provider
            )));
        }
        Err(error(crate::core::auth_guidance::format_no_api_key_found_message(
            &model.provider,
        )?))
    }

    // =========================================================================
    // Tree navigation
    // =========================================================================
}
