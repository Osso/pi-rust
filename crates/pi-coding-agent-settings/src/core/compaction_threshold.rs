//! Positive integer compaction token settings (`core/compaction-threshold.ts`).

use pi_js_compat::js_json::{JsString, JsValue, to_js_string};

use super::settings_manager::SettingsFailure;

fn parse_token_count_setting(name: &str, value: Option<&JsValue>) -> Result<Option<f64>, SettingsFailure> {
    let Some(value) = value else {
        return Ok(None);
    };
    if let Some(tokens) = value.as_f64()
        && tokens.is_finite()
        && tokens.fract() == 0.0
        && tokens > 0.0
    {
        return Ok(Some(tokens));
    }
    let text = to_js_string(value).map_err(SettingsFailure::new)?;
    Err(SettingsFailure::new(
        JsString::from("Invalid compaction.")
            + name
            + " setting: "
            + text
            + ". Use a positive integer, or remove the setting.",
    ))
}

/// Validate the optional absolute context token count that triggers automatic compaction.
pub fn parse_compaction_threshold_tokens(value: Option<&JsValue>) -> Result<Option<f64>, SettingsFailure> {
    parse_token_count_setting("thresholdTokens", value)
}

/// Validate the optional absolute context token count that starts background compaction.
pub fn parse_background_compaction_start_tokens(value: Option<&JsValue>) -> Result<Option<f64>, SettingsFailure> {
    parse_token_count_setting("backgroundStartTokens", value)
}
