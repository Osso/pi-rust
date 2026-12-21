use pi_ai::types::{Modality, Model, ModelCost, ModelThinkingLevel, ThinkingLevel, ThinkingLevelMap};
use pi_js_compat::js_json::JsValue;

const FAMILIES: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];
const MEASURED_ONE_M: [&str; 11] = [
    "claude-fable-5",
    "claude-fable-5-1",
    "claude-fable-5-2",
    "claude-opus-5-6",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-opus-4-8",
    "claude-opus-4-7",
    "claude-sonnet-5",
    "claude-sonnet-5-5",
    "claude-haiku-5-5",
];

fn version_rank(id: &str) -> (usize, u32, u32) {
    let parts: Vec<_> = id.split('-').collect();
    let family = parts
        .get(1)
        .and_then(|family| FAMILIES.iter().position(|item| item == family));
    let major = parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
    let minor = parts.get(3).and_then(|v| v.parse().ok()).unwrap_or(0);
    (family.unwrap_or(FAMILIES.len()), major, minor)
}

fn is_dated_alias(id: &str) -> bool {
    id.rsplit_once('-').is_some_and(|(_, suffix)| {
        suffix.len() == 8 && suffix.starts_with("20") && suffix.bytes().all(|c| c.is_ascii_digit())
    })
}

pub fn context_window(id: &str, settings: &JsValue) -> f64 {
    let forced = settings.get("forceTwoHundredK").and_then(JsValue::as_array);
    if forced.is_some_and(|ids| ids.iter().any(|v| v.as_string().is_some_and(|v| v == id))) {
        return 200_000.0;
    }
    let extra = settings.get("longContextExtraUsage").and_then(JsValue::as_bool) == Some(true);
    let max_plan = settings
        .get("plan")
        .and_then(JsValue::as_string)
        .is_some_and(|v| v == "max");
    let entitled = match id {
        "claude-opus-4-6" => max_plan || extra,
        "claude-sonnet-4-6" => extra,
        _ => MEASURED_ONE_M.contains(&id),
    };
    if entitled { 1_000_000.0 } else { 200_000.0 }
}

pub fn cli_model_id(id: &str, settings: &JsValue) -> String {
    if context_window(id, settings) > 200_000.0 {
        format!("{id}[1m]")
    } else {
        id.to_owned()
    }
}

fn catalog_addition() -> Model {
    Model {
        id: "claude-fable-5-2".into(),
        name: "Claude Fable 5.2".into(),
        api: "anthropic-messages".into(),
        provider: "anthropic".into(),
        base_url: "https://api.anthropic.com".into(),
        reasoning: true,
        thinking_level_map: Some(
            [(ModelThinkingLevel::Off, None)]
                .into_iter()
                .collect::<ThinkingLevelMap>(),
        ),
        input: vec![Modality::Text, Modality::Image],
        cost: ModelCost::default(),
        context_window: 1_000_000.0,
        auto_compaction_threshold: None,
        max_tokens: 128_000.0,
        headers: None,
        compat: None,
        properties: Default::default(),
    }
}

fn is_one_m_word(name: &pi_js_compat::js_json::JsString) -> bool {
    let units = name.units();
    let word = |unit: u16| u8::try_from(unit).is_ok_and(|unit| unit.is_ascii_alphanumeric()) || unit == b'_' as u16;
    units.windows(2).enumerate().any(|(index, pair)| {
        pair[0] == b'1' as u16
            && (pair[1] == b'm' as u16 || pair[1] == b'M' as u16)
            && units.get(index.wrapping_sub(1)).is_none_or(|previous| !word(*previous))
            && units.get(index + 2).is_none_or(|next| !word(*next))
    })
}

pub fn project_models(models: Vec<Model>, settings: &JsValue) -> Vec<Model> {
    let mut catalog = vec![catalog_addition()];
    for model in models {
        match catalog.iter().position(|existing| existing.id == model.id) {
            Some(index) => catalog[index] = model,
            None => catalog.push(model),
        }
    }
    let mut models: Vec<_> = catalog
        .into_iter()
        .filter(|m| m.id != "claude-haiku-4-5" && !is_dated_alias(&m.id))
        .collect();
    models.sort_by(|a, b| {
        let (fa, ma, na) = version_rank(&a.id);
        let (fb, mb, nb) = version_rank(&b.id);
        fa.cmp(&fb)
            .then(mb.cmp(&ma))
            .then(nb.cmp(&na))
            .then_with(|| pi_js_compat::collator::locale_compare(&a.id, &b.id))
    });
    for model in &mut models {
        model.context_window = context_window(&model.id, settings);
        if model.context_window > 200_000.0 && !is_one_m_word(&model.name) {
            model.name.push_str(" 1M");
        }
        model.cost = ModelCost::default();
    }
    models
}

/// Missing map entries use the bridge table; null/invalid entries suppress effort.
pub fn effort(model: &Model, reasoning: Option<ThinkingLevel>) -> Option<&'static str> {
    let (key, default) = match reasoning? {
        ThinkingLevel::Minimal => (ModelThinkingLevel::Minimal, Some("low")),
        ThinkingLevel::Low => (ModelThinkingLevel::Low, Some("low")),
        ThinkingLevel::Medium => (ModelThinkingLevel::Medium, Some("medium")),
        ThinkingLevel::High => (ModelThinkingLevel::High, Some("high")),
        ThinkingLevel::Xhigh => (ModelThinkingLevel::Xhigh, Some("max")),
        ThinkingLevel::Max => (ModelThinkingLevel::Max, None),
        ThinkingLevel::Ultra => (ModelThinkingLevel::Ultra, None),
    };
    match model.thinking_level_map.as_ref().and_then(|map| map.get(&key)) {
        None => default,
        Some(None) => None,
        Some(Some(mapped)) => ["low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .find(|value| mapped == *value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_js_compat::js_json;

    #[test]
    fn claude_bridge_catalog_adds_fable_5_2_and_keeps_upstream_metadata() {
        let settings = JsValue::Object(Default::default());
        let added = project_models(Vec::new(), &settings);
        assert_eq!(added.len(), 1);
        let model = &added[0];
        assert_eq!(model.id, "claude-fable-5-2");
        assert_eq!(model.context_window, 1_000_000.0);
        assert_eq!(model.name, "Claude Fable 5.2 1M");
        assert_eq!(model.max_tokens, 128_000.0);
        assert!(model.reasoning);
        assert_eq!(model.input, vec![Modality::Text, Modality::Image]);
        assert_eq!(cli_model_id(&model.id, &settings), "claude-fable-5-2[1m]");
        assert_eq!(
            model.thinking_level_map.as_ref().unwrap().get(&ModelThinkingLevel::Off),
            Some(&None)
        );

        let mut upstream = catalog_addition();
        upstream.name = "Upstream Fable metadata 1M".into();
        upstream.max_tokens = 64_000.0;
        let projected = project_models(vec![upstream], &settings);
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].name, "Upstream Fable metadata 1M");
        assert_eq!(projected[0].max_tokens, 64_000.0);
    }

    #[test]
    fn claude_bridge_catalog_preserves_existing_one_m_word_boundaries() {
        for name in ["1M Fable", "Fable 1M", "Fable (1m)", "Fable-1M-y"] {
            let mut model = catalog_addition();
            model.name = name.into();
            let projected = project_models(vec![model], &JsValue::Object(Default::default()));
            assert_eq!(projected[0].name, name);
        }
        for name in ["Fable x1M", "Fable_x1M-y", "Fable1M"] {
            let mut model = catalog_addition();
            model.name = name.into();
            let projected = project_models(vec![model], &JsValue::Object(Default::default()));
            assert_eq!(projected[0].name, pi_js_compat::js_format!("{} 1M", name));
        }
    }

    #[test]
    fn claude_bridge_catalog_has_user_models_measured_context_and_zero_cost() {
        let catalog = pi_ai::providers::models_data::provider_models("anthropic").unwrap();
        let models = project_models(catalog, &JsValue::Object(Default::default()));
        for id in ["claude-opus-5-6", "claude-opus-5-5", "claude-haiku-5-5"] {
            let model = models.iter().find(|m| m.id == id).expect("user-enabled bridge model");
            assert_eq!(model.context_window, 1_000_000.0);
            assert!(model.name.ends_with("1M"));
            assert_eq!(model.cost.rates.input, 0.0);
            assert_eq!(model.cost.rates.output, 0.0);
        }
        assert!(!models.iter().any(|m| m.id == "claude-haiku-4-5"));
        assert!(!models.iter().any(|m| m.id.ends_with("-20251101")));
    }

    #[test]
    fn claude_bridge_plan_gates_and_force_200k_match_source() {
        let catalog = pi_ai::providers::models_data::provider_models("anthropic").unwrap();
        let settings = js_json::parse_lossless(r#"{"plan":"max","forceTwoHundredK":["claude-opus-5-5"]}"#).unwrap();
        let models = project_models(catalog, &settings);
        assert_eq!(
            models
                .iter()
                .find(|m| m.id == "claude-opus-4-6")
                .unwrap()
                .context_window,
            1_000_000.0
        );
        assert_eq!(
            models
                .iter()
                .find(|m| m.id == "claude-sonnet-4-6")
                .unwrap()
                .context_window,
            200_000.0
        );
        assert_eq!(
            models
                .iter()
                .find(|m| m.id == "claude-opus-5-5")
                .unwrap()
                .context_window,
            200_000.0
        );
    }
}
