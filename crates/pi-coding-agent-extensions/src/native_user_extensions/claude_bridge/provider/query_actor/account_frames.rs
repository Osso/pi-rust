use super::*;

impl QueryActor {
    fn observe_rate_limit_event(&mut self, frame: &JsValue) -> Result<(), CallbackError> {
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
        Ok(())
    }

    fn record_account_rejection(
        &mut self,
        frame: &mut JsValue,
        launch: &LaunchOptions,
        result_error: Option<JsString>,
        rejection: Option<&JsValue>,
    ) -> Result<(), CallbackError> {
        let Some(name) = launch.account_profile.as_deref() else {
            return Ok(());
        };
        let Some(error) = result_error else {
            return Ok(());
        };
        let Some(reset) = quota_rejection(&error, rejection) else {
            return Ok(());
        };
        self.quota_failed = true;
        let mut accounts = self.accounts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(manager) = accounts.as_mut().map_err(|e| e.clone())?
            && let Some(next_profile) =
                manager.reject(name, reset, super::super::super::account_state::now_seconds()?)?
        {
            self.quota_retry_profile = Some(next_profile);
        } else if accounts.as_ref().map_err(std::clone::Clone::clone)?.is_some() {
            *frame = JsValue::object([
                ("type", JsValue::String("result".into())),
                ("subtype", JsValue::String("success".into())),
                ("is_error", JsValue::Bool(true)),
                (
                    "result",
                    JsValue::String(super::super::super::account_state::ACCOUNTS_EXHAUSTED.into()),
                ),
            ]);
        }
        Ok(())
    }

    pub(super) fn settle_account_frame(
        &mut self,
        frame: &mut JsValue,
        launch: &LaunchOptions,
    ) -> Result<(), CallbackError> {
        if string(frame, "type") == "rate_limit_event" {
            self.observe_rate_limit_event(frame)?;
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
        let result_error = super::super::super::stream::result_error(frame);
        if let (Some(error), Some(rejection)) = (&result_error, &rejection) {
            if let Some(retry_after_ms) = super::super::super::rate_limit::retry_after_ms_from_rejection(rejection)? {
                self.decoder.output.retry_after_ms = Some(retry_after_ms);
            }
            let labeled = super::super::super::rate_limit::label(rejection, error);
            if let JsValue::Object(fields) = frame {
                fields.insert("subtype".into(), JsValue::String("success".into()));
                fields.insert("is_error".into(), JsValue::Bool(true));
                fields.insert("result".into(), JsValue::String(labeled));
            }
        }
        if let Some(error) = super::super::super::stream::result_error(frame) {
            self.logs
                .as_ref()
                .map_err(std::clone::Clone::clone)?
                .debug(pi_js_compat::js_format!(
                    "consumeQuery: error result, subtype={}, error={}",
                    string(frame, "subtype"),
                    error
                ))?;
        }
        self.record_account_rejection(frame, launch, result_error, rejection.as_ref())
    }
}
