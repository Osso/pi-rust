//! The synthetic model that represents a pool of member models.

use pi_ai::types::{Model, ModelCost, ModelThinkingLevel, ThinkingLevelMap};
use pi_js_compat::js_json::JsString;

/// Property order of the serialized pool model.
const POOL_MODEL_KEY_ORDER: [&str; 11] = [
    "provider",
    "id",
    "name",
    "api",
    "baseUrl",
    "contextWindow",
    "maxTokens",
    "input",
    "reasoning",
    "thinkingLevelMap",
    "cost",
];

const THINKING_LEVEL_NAMES: [(ModelThinkingLevel, &str); 8] = [
    (ModelThinkingLevel::Off, "off"),
    (ModelThinkingLevel::Minimal, "minimal"),
    (ModelThinkingLevel::Low, "low"),
    (ModelThinkingLevel::Medium, "medium"),
    (ModelThinkingLevel::High, "high"),
    (ModelThinkingLevel::Xhigh, "xhigh"),
    (ModelThinkingLevel::Max, "max"),
    (ModelThinkingLevel::Ultra, "ultra"),
];

/// A pool exposes the members' common capabilities and their smallest limits.
pub(super) fn create_pool_model(name: &str, members: &[Model]) -> Model {
    let first = &members[0];
    Model {
        id: name.to_owned(),
        name: format!("Pool {name}").into(),
        api: "pool".to_owned(),
        provider: "pool".to_owned(),
        base_url: "".into(),
        reasoning: members.iter().all(|member| member.reasoning),
        thinking_level_map: Some(shared_thinking_level_map(members)),
        input: shared_input_modalities(members),
        cost: ModelCost {
            rates: first.cost.rates.clone(),
            properties: first.cost.properties.clone(),
        },
        context_window: smallest_member_limit(members, |member| member.context_window),
        auto_compaction_threshold: None,
        max_tokens: smallest_member_limit(members, |member| member.max_tokens),
        headers: None,
        compat: None,
        properties: pi_ai::types::ModelProperties::with_key_order(&POOL_MODEL_KEY_ORDER),
    }
}

/// Names each thinking level every member supports; other levels map to `None`.
fn shared_thinking_level_map(members: &[Model]) -> ThinkingLevelMap {
    let member_levels: Vec<_> = members
        .iter()
        .map(pi_ai::models::get_supported_thinking_levels)
        .collect();
    let mut thinking_level_map = ThinkingLevelMap::new();
    for (level, name) in THINKING_LEVEL_NAMES {
        let value = member_levels
            .iter()
            .all(|supported| supported.contains(&level))
            .then(|| JsString::from(name));
        thinking_level_map.insert(level, value);
    }
    thinking_level_map
}

/// The first member's input modalities that every member accepts.
fn shared_input_modalities(members: &[Model]) -> Vec<pi_ai::types::Modality> {
    members[0]
        .input
        .iter()
        .copied()
        .filter(|modality| members.iter().all(|member| member.input.contains(modality)))
        .collect()
}

fn smallest_member_limit(members: &[Model], limit: impl Fn(&Model) -> f64) -> f64 {
    members.iter().map(limit).fold(f64::INFINITY, f64::min)
}
