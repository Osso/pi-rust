use pi_js_compat::js_json::JsValue;

use crate::types::{Model, Usage};

pub(crate) fn apply_openrouter_reported_cost(model: &Model, usage: &mut Usage, reported: &JsValue) {
    if model.provider != "openrouter" && !model.base_url.contains("openrouter.ai") {
        return;
    }

    let Some(billed_total) = get_billed_total(reported) else {
        return;
    };
    usage.cost.total = billed_total;
}

fn get_billed_total(reported: &JsValue) -> Option<f64> {
    let cost = valid_cost(reported.get("cost"))?;
    match reported.get("is_byok").and_then(JsValue::as_bool) {
        Some(false) => Some(cost),
        Some(true) => {
            let details = reported.get("cost_details")?;
            let upstream_cost = match details.get("upstream_inference_cost") {
                None => component_cost(details)?,
                Some(value) if value.is_null() => component_cost(details)?,
                Some(value) => valid_cost(Some(value))?,
            };
            Some(cost + upstream_cost)
        }
        _ => None,
    }
}

fn component_cost(details: &JsValue) -> Option<f64> {
    Some(
        valid_cost(details.get("upstream_inference_prompt_cost"))?
            + valid_cost(details.get("upstream_inference_completions_cost"))?,
    )
}

fn valid_cost(value: Option<&JsValue>) -> Option<f64> {
    value
        .and_then(JsValue::as_f64)
        .filter(|value| value.is_finite() && *value >= 0.0)
}
