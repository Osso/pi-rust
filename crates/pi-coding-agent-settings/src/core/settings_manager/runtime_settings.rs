use super::*;

impl SettingsManager {
    pub fn get_last_changelog_version(&self) -> Option<&JsString> {
        self.settings.get("lastChangelogVersion").and_then(Value::as_string)
    }

    pub fn set_last_changelog_version(&mut self, version: &JsString) {
        set_string(&mut self.global_settings, "lastChangelogVersion", version);
        self.mark_modified("lastChangelogVersion", None);
        self.save();
    }

    /// Frozen `getSessionDir`: `normalizePath` throws (e.g. a `file://host/...` URL) at the getter.
    pub fn get_session_dir(&self) -> Result<Option<JsString>, PathError> {
        let Some(value) = self.settings.get("sessionDir").and_then(Value::as_string) else {
            return Ok(None);
        };
        if value.is_empty() {
            return Ok(Some(JsString::default()));
        }
        normalize_path(value.clone(), &PathInputOptions::default()).map(Some)
    }

    pub fn get_default_provider(&self) -> Option<&JsString> {
        self.settings.get("defaultProvider").and_then(Value::as_string)
    }

    pub fn get_default_model(&self) -> Option<&JsString> {
        self.settings.get("defaultModel").and_then(Value::as_string)
    }

    pub fn set_default_provider(&mut self, provider: &str) {
        set_string(&mut self.global_settings, "defaultProvider", provider);
        self.mark_modified("defaultProvider", None);
        self.save();
    }

    pub fn set_default_model(&mut self, model_id: &str) {
        set_string(&mut self.global_settings, "defaultModel", model_id);
        self.mark_modified("defaultModel", None);
        self.save();
    }

    pub fn set_default_model_and_provider(&mut self, provider: &str, model_id: &str) {
        set_string(&mut self.global_settings, "defaultProvider", provider);
        set_string(&mut self.global_settings, "defaultModel", model_id);
        self.mark_modified("defaultProvider", None);
        self.mark_modified("defaultModel", None);
        self.save();
    }

    pub fn get_steering_mode(&self) -> pi_agent_core::harness::QueueMode {
        parse_queue_mode(enum_literal(self.settings.get("steeringMode")).as_deref())
            .unwrap_or(pi_agent_core::harness::QueueMode::All)
    }

    pub fn set_steering_mode(&mut self, mode: pi_agent_core::harness::QueueMode) {
        set_string(&mut self.global_settings, "steeringMode", mode.as_str());
        self.mark_modified("steeringMode", None);
        self.save();
    }

    pub fn get_follow_up_mode(&self) -> pi_agent_core::harness::QueueMode {
        parse_queue_mode(enum_literal(self.settings.get("followUpMode")).as_deref())
            .unwrap_or(pi_agent_core::harness::QueueMode::OneAtATime)
    }

    pub fn set_follow_up_mode(&mut self, mode: pi_agent_core::harness::QueueMode) {
        set_string(&mut self.global_settings, "followUpMode", mode.as_str());
        self.mark_modified("followUpMode", None);
        self.save();
    }

    pub fn get_theme_setting(&self) -> Option<&JsString> {
        self.settings.get("theme").and_then(Value::as_string)
    }

    pub fn get_theme(&self) -> Option<&JsString> {
        self.get_theme_setting().filter(|theme| !theme.contains("/"))
    }

    pub fn set_theme(&mut self, theme: &JsString) {
        set_string(&mut self.global_settings, "theme", theme);
        self.mark_modified("theme", None);
        self.save();
    }

    pub fn get_default_thinking_level(&self) -> Option<ThinkingLevel> {
        parse_thinking_level(enum_literal(self.settings.get("defaultThinkingLevel")).as_deref())
    }

    pub fn set_default_thinking_level(&mut self, level: ThinkingLevel) {
        set_string(&mut self.global_settings, "defaultThinkingLevel", level.as_str());
        self.mark_modified("defaultThinkingLevel", None);
        self.save();
    }

    pub fn get_transport(&self) -> Transport {
        parse_transport(enum_literal(self.settings.get("transport")).as_deref()).unwrap_or(Transport::Auto)
    }

    pub fn set_transport(&mut self, transport: Transport) {
        let value = match transport {
            Transport::Sse => "sse",
            Transport::Websocket => "websocket",
            Transport::WebsocketCached => "websocket-cached",
            Transport::Auto => "auto",
        };
        set_string(&mut self.global_settings, "transport", value);
        self.mark_modified("transport", None);
        self.save();
    }

    pub fn get_compaction_enabled(&self) -> bool {
        self.settings
            .get("compaction")
            .and_then(Value::as_object)
            .and_then(|compaction| compaction.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    pub fn set_compaction_enabled(&mut self, enabled: bool) {
        set_nested(&mut self.global_settings, "compaction", "enabled", Value::Bool(enabled));
        self.mark_modified("compaction", Some("enabled"));
        self.save();
    }

    pub fn get_compaction_reserve_tokens(&self) -> f64 {
        nested_number(&self.settings, "compaction", "reserveTokens").unwrap_or(16_384.0)
    }

    pub fn get_idle_compaction_enabled(&self) -> bool {
        nested_bool(&self.settings, "compaction", "idle").unwrap_or(true)
    }

    pub fn get_compaction_settings(&self) -> Result<CompactionSettingsView, SettingsFailure> {
        let threshold_tokens = crate::core::compaction_threshold::parse_compaction_threshold_tokens(
            self.settings
                .get("compaction")
                .and_then(|settings| settings.get("thresholdTokens")),
        )?;
        Ok(CompactionSettingsView {
            threshold_tokens,
            enabled: self.get_compaction_enabled(),
            reserve_tokens: self.get_compaction_reserve_tokens(),
            keep_recent_messages: nested_number(&self.settings, "compaction", "keepRecentMessages").unwrap_or(20.0),
        })
    }

    pub fn get_branch_summary_settings(&self) -> BranchSummarySettingsView {
        BranchSummarySettingsView {
            reserve_tokens: nested_number(&self.settings, "branchSummary", "reserveTokens").unwrap_or(16_384.0),
            skip_prompt: self.get_branch_summary_skip_prompt(),
        }
    }

    pub fn get_branch_summary_skip_prompt(&self) -> bool {
        self.settings
            .get("branchSummary")
            .and_then(Value::as_object)
            .and_then(|branch_summary| branch_summary.get("skipPrompt"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn get_retry_enabled(&self) -> bool {
        self.settings
            .get("retry")
            .and_then(Value::as_object)
            .and_then(|retry| retry.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    pub fn set_retry_enabled(&mut self, enabled: bool) {
        set_nested(&mut self.global_settings, "retry", "enabled", Value::Bool(enabled));
        self.mark_modified("retry", Some("enabled"));
        self.save();
    }

    pub fn get_retry_settings(&self) -> Result<RetrySettingsView, SettingsFailure> {
        let base_delay_ms = self.parse_retry_delay("baseDelayMs", 30_000.0)?;
        let max_backoff_ms = self.parse_retry_delay("maxBackoffMs", 300_000.0)?;
        if max_backoff_ms < base_delay_ms {
            return Err(SettingsFailure::new(
                "retry.maxBackoffMs must be at least retry.baseDelayMs",
            ));
        }
        Ok(RetrySettingsView {
            enabled: self.get_retry_enabled(),
            max_retries: nested_number(&self.settings, "retry", "maxRetries").unwrap_or(30.0),
            base_delay_ms,
            max_backoff_ms,
        })
    }

    pub(super) fn parse_retry_delay(&self, name: &str, default: f64) -> Result<f64, SettingsFailure> {
        let Some(value) = self.settings.get("retry").and_then(|retry| retry.get(name)) else {
            return Ok(default);
        };
        if let Some(delay) = value.as_f64()
            && delay.is_finite()
            && delay.fract() == 0.0
            && (0.0..=2_147_483_647.0).contains(&delay)
        {
            return Ok(delay);
        }
        Err(SettingsFailure::new(format!(
            "Invalid retry.{name} setting: {}; expected integer milliseconds between 0 and 2147483647",
            js_json::to_js_string(&js_json::JsValue::from(value))
                .map_err(SettingsFailure::new)?
                .to_utf8_lossy()
        )))
    }

    pub fn get_http_idle_timeout_ms(&self) -> Result<u64, SettingsFailure> {
        self.parse_timeout_setting("httpIdleTimeoutMs")?
            .map_or(Ok(DEFAULT_HTTP_IDLE_TIMEOUT_MS), Ok)
    }

    pub fn set_http_idle_timeout_ms(&mut self, timeout_ms: f64) -> Result<(), SettingsFailure> {
        if !timeout_ms.is_finite() || timeout_ms < 0.0 {
            return Err(SettingsFailure::new(format!(
                "Invalid httpIdleTimeoutMs setting: {}",
                js_number::js_number_to_string(timeout_ms)
            )));
        }
        set_number(&mut self.global_settings, "httpIdleTimeoutMs", timeout_ms.floor());
        self.mark_modified("httpIdleTimeoutMs", None);
        self.save();
        Ok(())
    }

    pub(super) fn parse_timeout_setting(&self, setting_name: &str) -> Result<Option<u64>, SettingsFailure> {
        let value = self.settings.get(setting_name);
        let parsed = match value {
            None => None,
            Some(Value::Number(number)) => parse_http_idle_timeout_ms(HttpIdleTimeout::Number(*number)),
            // The timeout grammar is ASCII: unpaired units are an invalid number, as in JavaScript.
            Some(Value::String(text)) => text
                .to_utf8()
                .ok()
                .and_then(|text| parse_http_idle_timeout_ms(HttpIdleTimeout::String(&text))),
            Some(_) => None,
        };
        if parsed.is_some() {
            return Ok(parsed);
        }
        if let Some(value) = value {
            return Err(SettingsFailure::new(
                JsString::from(format!("Invalid {setting_name} setting: "))
                    + js_json::to_js_string(value).map_err(SettingsFailure::new)?,
            ));
        }
        Ok(None)
    }

    pub fn get_provider_retry_settings(&self) -> ProviderRetrySettingsView {
        let provider = self
            .settings
            .get("retry")
            .and_then(Value::as_object)
            .and_then(|retry| retry.get("provider"))
            .and_then(Value::as_object);
        ProviderRetrySettingsView {
            timeout_ms: provider
                .and_then(|provider| provider.get("timeoutMs"))
                .and_then(Value::as_f64),
            max_retries: provider
                .and_then(|provider| provider.get("maxRetries"))
                .and_then(Value::as_f64),
            max_retry_delay_ms: provider
                .and_then(|provider| provider.get("maxRetryDelayMs"))
                .and_then(Value::as_f64)
                .unwrap_or(60_000.0),
        }
    }

    pub fn get_websocket_connect_timeout_ms(&self) -> Result<Option<u64>, SettingsFailure> {
        self.parse_timeout_setting("websocketConnectTimeoutMs")
    }

    pub fn get_hide_thinking_block(&self) -> bool {
        self.settings
            .get("hideThinkingBlock")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn get_hide_tool_output(&self) -> bool {
        self.settings
            .get("hideToolOutput")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn set_hide_tool_output(&mut self, hide: bool) {
        set_bool(&mut self.global_settings, "hideToolOutput", hide);
        self.mark_modified("hideToolOutput", None);
        self.save();
    }

    pub fn get_hide_coordination_messages(&self) -> bool {
        self.settings
            .get("hideCoordinationMessages")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn set_hide_coordination_messages(&mut self, hide: bool) {
        set_bool(&mut self.global_settings, "hideCoordinationMessages", hide);
        self.mark_modified("hideCoordinationMessages", None);
        self.save();
    }

    pub fn get_external_editor_command(&self) -> JsString {
        if let Some(configured) = self.settings.get("externalEditor").and_then(Value::as_string)
            && !configured.trim().is_empty()
        {
            return configured.clone();
        }
        if let Some(environment_editor) = pi_js_compat::process_env::get("VISUAL")
            .filter(|value| !value.is_empty())
            .or_else(|| pi_js_compat::process_env::get("EDITOR").filter(|value| !value.is_empty()))
        {
            return environment_editor.into();
        }
        if cfg!(target_os = "windows") {
            "notepad".into()
        } else {
            "nano".into()
        }
    }

    pub fn set_hide_thinking_block(&mut self, hide: bool) {
        set_bool(&mut self.global_settings, "hideThinkingBlock", hide);
        self.mark_modified("hideThinkingBlock", None);
        self.save();
    }

    pub fn get_shell_path(&self) -> Option<JsString> {
        self.settings.get("shellPath").and_then(Value::as_string).cloned()
    }

    pub fn set_shell_path(&mut self, path: Option<&JsString>) {
        set_optional_string(&mut self.global_settings, "shellPath", path);
        self.mark_modified("shellPath", None);
        self.save();
    }

    pub fn get_quiet_startup(&self) -> bool {
        self.settings
            .get("quietStartup")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn set_quiet_startup(&mut self, quiet: bool) {
        set_bool(&mut self.global_settings, "quietStartup", quiet);
        self.mark_modified("quietStartup", None);
        self.save();
    }

    pub fn get_default_project_trust(&self) -> DefaultProjectTrust {
        match enum_literal(self.global_settings.get("defaultProjectTrust")).as_deref() {
            Some("always") => DefaultProjectTrust::Always,
            Some("never") => DefaultProjectTrust::Never,
            _ => DefaultProjectTrust::Ask,
        }
    }

    pub fn set_default_project_trust(&mut self, trust: DefaultProjectTrust) {
        let value = match trust {
            DefaultProjectTrust::Ask => "ask",
            DefaultProjectTrust::Always => "always",
            DefaultProjectTrust::Never => "never",
        };
        set_string(&mut self.global_settings, "defaultProjectTrust", value);
        self.mark_modified("defaultProjectTrust", None);
        self.save();
    }

    pub fn get_shell_command_prefix(&self) -> Option<&JsString> {
        self.settings.get("shellCommandPrefix").and_then(Value::as_string)
    }

    pub fn set_shell_command_prefix(&mut self, prefix: Option<&JsString>) {
        set_optional_string(&mut self.global_settings, "shellCommandPrefix", prefix);
        self.mark_modified("shellCommandPrefix", None);
        self.save();
    }

    pub fn get_npm_command(&self) -> Option<Vec<JsString>> {
        string_array(self.settings.get("npmCommand"))
    }

    pub fn set_npm_command(&mut self, command: Option<&[JsString]>) {
        set_optional_string_array(&mut self.global_settings, "npmCommand", command);
        self.mark_modified("npmCommand", None);
        self.save();
    }

    pub fn get_collapse_changelog(&self) -> bool {
        self.settings
            .get("collapseChangelog")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn set_collapse_changelog(&mut self, collapse: bool) {
        set_bool(&mut self.global_settings, "collapseChangelog", collapse);
        self.mark_modified("collapseChangelog", None);
        self.save();
    }

    pub fn get_enable_install_telemetry(&self) -> bool {
        self.settings
            .get("enableInstallTelemetry")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    pub fn set_enable_install_telemetry(&mut self, enabled: bool) {
        set_bool(&mut self.global_settings, "enableInstallTelemetry", enabled);
        self.mark_modified("enableInstallTelemetry", None);
        self.save();
    }

    pub fn get_enable_analytics(&self) -> bool {
        self.settings
            .get("enableAnalytics")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn get_tracking_id(&self) -> Option<&JsString> {
        self.settings.get("trackingId").and_then(Value::as_string)
    }

    pub fn set_enable_analytics(&mut self, enabled: bool) -> Result<(), pi_js_compat::node_error::NativeNodeError> {
        set_bool(&mut self.global_settings, "enableAnalytics", enabled);
        self.mark_modified("enableAnalytics", None);
        if enabled
            && self
                .global_settings
                .get("trackingId")
                .and_then(Value::as_string)
                .is_none_or(JsString::is_empty)
        {
            set_string(&mut self.global_settings, "trackingId", random_uuid()?);
            self.mark_modified("trackingId", None);
        }
        self.save();
        Ok(())
    }
}
