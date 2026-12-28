use super::*;

impl AgentSession {
    pub(super) fn refresh_current_model_from_registry(&self) -> Result<(), AgentSessionError> {
        let current = self.inner.agent.model();
        let Some(refreshed) = self.inner.model_registry.find(&current.provider, &current.id) else {
            return Ok(());
        };
        self.inner.agent.set_model(refreshed);
        self.set_thinking_level(self.thinking_level())
    }

    /// Sets the active model after validating auth.
    pub async fn set_model(&self, model: Model) -> Result<(), AgentSessionError> {
        self.set_model_with_thinking_level(model, None).await
    }

    /// Source model selection with an optional explicit effort, published before mutation.
    pub async fn set_model_with_thinking_level(
        &self,
        model: Model,
        thinking_level: Option<ThinkingLevel>,
    ) -> Result<(), AgentSessionError> {
        let thinking_level = self.get_thinking_level_for_model_switch(thinking_level);
        self.select_model(model, ModelSelectSource::Set, thinking_level).await
    }

    pub(super) async fn select_model(
        &self,
        model: Model,
        source: ModelSelectSource,
        thinking_level: ThinkingLevel,
    ) -> Result<(), AgentSessionError> {
        if !self.inner.model_registry.has_configured_auth(&model)? {
            return Err(error(format!("No API key for {}/{}", model.provider, model.id)));
        }
        let effective = thinking_level_from_model(pi_ai::models::clamp_thinking_level(
            &model,
            model_thinking_level(thinking_level),
        ));
        self.publish_child_agent_model(&model, effective)?;
        self.clear_compaction_failure();
        let previous_model = self.inner.agent.model();
        self.inner.agent.set_model(model.clone());
        lock(&self.inner.session_manager)
            .set_session_model(&JsString::from(&model.provider), &JsString::from(&model.id))
            .map_err(AgentSessionError::from)?;
        self.set_thinking_level(thinking_level)?;
        self.emit_model_select(&model, Some(&previous_model), source).await;
        Ok(())
    }

    /// Cycles to the next/previous scoped model.
    pub async fn cycle_model(&self, direction: CycleDirection) -> Result<Option<ModelCycleResult>, AgentSessionError> {
        let scoped_models = self.get_scoped_models_for_cycle()?;
        if scoped_models.is_empty() {
            return Ok(None);
        }
        self.cycle_scoped_model(direction, &scoped_models).await
    }

    pub(super) fn get_scoped_models_for_cycle(&self) -> Result<Vec<ScopedModel>, AgentSessionError> {
        let configured = lock(&self.inner.scoped_models).clone();
        if !configured.is_empty() {
            return Ok(configured);
        }
        let enabled_models = lock(&self.inner.settings_manager).get_enabled_models();
        let Some(enabled_models) = enabled_models.filter(|models| !models.is_empty()) else {
            return Ok(Vec::new());
        };
        let resolved = resolve_model_scope(&enabled_models, &self.inner.model_registry, None)?;
        self.filter_narrow_model_scope(resolved)
    }

    pub(super) fn filter_narrow_model_scope(
        &self,
        models: Vec<ScopedModel>,
    ) -> Result<Vec<ScopedModel>, AgentSessionError> {
        let available_models = self.inner.model_registry.get_available()?;
        let covers_every_model = available_models.iter().all(|model| {
            models
                .iter()
                .any(|scoped| pi_ai::models::models_are_equal(Some(&scoped.model), Some(model)))
        });
        if covers_every_model {
            return Ok(Vec::new());
        }
        Ok(models)
    }

    pub(super) async fn cycle_scoped_model(
        &self,
        direction: CycleDirection,
        models: &[ScopedModel],
    ) -> Result<Option<ModelCycleResult>, AgentSessionError> {
        // The scope keeps the models resolved at startup; select the registry's current definition so
        // a `/reload` of models.json (thinking levels, limits) applies to cycled models too.
        let mut eligible_models = Vec::new();
        for scoped in models {
            let Some(model) = self
                .inner
                .model_registry
                .find(scoped.model.provider.as_str(), scoped.model.id.as_str())
            else {
                continue;
            };
            if self.inner.model_registry.has_configured_auth(&model)? {
                eligible_models.push(ScopedModel {
                    model,
                    ..scoped.clone()
                });
            }
        }
        let current_model = self.inner.agent.model();
        let current_index = eligible_models
            .iter()
            .position(|scoped| pi_ai::models::models_are_equal(Some(&scoped.model), Some(&current_model)));
        let length = eligible_models.len();
        // An active model outside the scope cycles onto it: forward to the first entry, backward to the last.
        if length == 0 || (length == 1 && current_index == Some(0)) {
            return Ok(None);
        }
        let next_index = match (current_index, direction) {
            (None, CycleDirection::Forward) => 0,
            (None, CycleDirection::Backward) => length - 1,
            (Some(index), CycleDirection::Forward) => (index + 1) % length,
            (Some(index), CycleDirection::Backward) => (index + length - 1) % length,
        };
        let next = eligible_models[next_index].clone();
        let thinking_level = self.get_thinking_level_for_model_switch(next.thinking_level);
        self.select_model(next.model.clone(), ModelSelectSource::Cycle, thinking_level)
            .await?;
        Ok(Some(ModelCycleResult {
            model: next.model,
            thinking_level: self.thinking_level(),
            is_scoped: true,
        }))
    }

    // =========================================================================
    // Thinking level management
    // =========================================================================

    /// Makes the current model the default of new sessions. Only for a choice that the user made in the terminal:
    /// a change by an agent, Pyrun or RPC applies to its session alone.
    pub fn save_model_as_default(&self) {
        if !self.is_sub_agent() {
            let model = self.inner.agent.model();
            lock_settings_manager(&self.inner.settings_manager)
                .set_default_model_and_provider(&model.provider, &model.id);
        }
    }

    /// Makes the current effort the default of new sessions, under the same condition as the model.
    pub fn save_thinking_level_as_default(&self) {
        if !self.is_sub_agent() && self.supports_thinking() {
            lock_settings_manager(&self.inner.settings_manager).set_default_thinking_level(self.thinking_level());
        }
    }

    /// A sub-agent's model and effort are its own; they never become the global defaults. A worker
    /// started for another host's parent is a sub-agent by its transcript, without a local agent ID.
    pub(super) fn is_sub_agent(&self) -> bool {
        self.inner.multi_agent_agent_id.is_some() || lock(&self.inner.session_manager).is_subagent_session()
    }

    pub(super) fn publish_child_agent_model(
        &self,
        model: &Model,
        level: ThinkingLevel,
    ) -> Result<(), AgentSessionError> {
        let Some(store) = self.inner.multi_agent_store.as_ref() else {
            return Ok(());
        };
        let Some(agent_id) = self.inner.multi_agent_agent_id.as_ref() else {
            return Ok(());
        };
        store
            .publish_agent_model(
                agent_id,
                &crate::core::multi_agent_store::AgentModel {
                    provider_id: model.provider.clone(),
                    model_id: model.id.clone(),
                    thinking_level: Some(level.as_str().to_owned()),
                },
                self.current_agent_activity_owner().as_ref(),
            )
            .map_err(AgentSessionError::from)?;
        Ok(())
    }

    /// Sets the thinking level, clamped to the model capabilities.
    pub fn set_thinking_level(&self, level: ThinkingLevel) -> Result<(), AgentSessionError> {
        let available = self.get_available_thinking_levels();
        let effective = if available.contains(&level) {
            level
        } else {
            self.clamp_thinking_level(level)
        };
        let previous = self.inner.agent.thinking_level();
        let is_changing = effective != previous;
        self.publish_child_agent_model(&self.inner.agent.model(), effective)?;
        self.inner.agent.set_thinking_level(effective);
        if is_changing {
            lock(&self.inner.session_manager)
                .set_session_thinking_level(&effective.as_str().into())
                .map_err(AgentSessionError::from)?;
            self.emit(&AgentSessionEvent::ThinkingLevelChanged(ThinkingLevelChangedEvent {
                event_type: "thinking_level_changed",
                level: effective,
            }));
            let session = self.clone();
            Self::start_extension_event(async move { session.emit_thinking_level_select(effective, previous).await })?;
        }
        Ok(())
    }

    /// Cycles to the next thinking level.
    pub fn cycle_thinking_level(&self) -> Result<Option<ThinkingLevel>, AgentSessionError> {
        if !self.supports_thinking() {
            return Ok(None);
        }
        let levels = self.get_available_thinking_levels();
        let current = self.thinking_level();
        let next_index = levels
            .iter()
            .position(|level| *level == current)
            .map_or(0, |index| (index + 1) % levels.len());
        let next = levels[next_index];
        self.set_thinking_level(next)?;
        Ok(Some(next))
    }

    /// Available thinking levels for the current model.
    pub fn get_available_thinking_levels(&self) -> Vec<ThinkingLevel> {
        pi_ai::models::get_supported_thinking_levels(&self.inner.agent.model())
            .into_iter()
            .map(thinking_level_from_model)
            .collect()
    }

    pub fn supports_thinking(&self) -> bool {
        self.inner.agent.model().reasoning
    }

    pub(super) fn get_thinking_level_for_model_switch(&self, explicit: Option<ThinkingLevel>) -> ThinkingLevel {
        if let Some(level) = explicit {
            return level;
        }
        if !self.supports_thinking() {
            return lock(&self.inner.settings_manager)
                .get_default_thinking_level()
                .unwrap_or(DEFAULT_THINKING_LEVEL);
        }
        self.thinking_level()
    }

    pub(super) fn clamp_thinking_level(&self, level: ThinkingLevel) -> ThinkingLevel {
        let model = self.inner.agent.model();
        thinking_level_from_model(pi_ai::models::clamp_thinking_level(&model, model_thinking_level(level)))
    }

    pub fn set_steering_mode(&self, mode: pi_agent_core::harness::QueueMode) {
        self.inner.agent.set_steering_mode(mode);
        lock_settings_manager(&self.inner.settings_manager).set_steering_mode(mode);
    }

    pub fn set_follow_up_mode(&self, mode: pi_agent_core::harness::QueueMode) {
        self.inner.agent.set_follow_up_mode(mode);
        lock_settings_manager(&self.inner.settings_manager).set_follow_up_mode(mode);
    }

    // =========================================================================
    // Retry
    // =========================================================================
}
