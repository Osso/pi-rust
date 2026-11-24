#[path = "support/oracle.rs"]
pub mod shared_oracle;

use crate::shared_oracle as oracle;

use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::types::{Modality, Model, ModelCost};
use pi_coding_agent::{
    core::model_resolver::ScopedModel,
    modes::interactive::scoped_model_patterns::{create_scoped_model_pattern_mapper, scoped_model_id},
};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};

fn model(provider: &str, id: &str) -> Model {
    Model {
        properties: Default::default(),
        id: id.into(),
        name: id.into(),
        provider: provider.into(),
        api: "openai-completions".into(),
        base_url: JsString::default(),
        reasoning: true,
        thinking_level_map: None,
        input: vec![Modality::Text],
        cost: ModelCost::default(),
        context_window: 128_000.0,
        auto_compaction_threshold: None,
        max_tokens: 4096.0,
        headers: None,
        compat: None,
    }
}

fn source_scope(scope: &[ScopedModel]) -> Vec<Value> {
    scope
        .iter()
        .map(|scoped| {
            let mut value = json!({
                "provider": scoped.model.provider.clone(),
                "id": scoped.model.id.clone(),
            });
            if let Some(level) = scoped.thinking_level {
                value["thinkingLevel"] = json!(level.as_str());
            }
            value
        })
        .collect()
}

#[test]
fn scoped_model_pattern_helpers_match_frozen_source() {
    let scope = vec![
        ScopedModel {
            model: model("provider", "high-model"),
            thinking_level: Some(ThinkingLevel::High),
        },
        ScopedModel {
            model: model("provider", "low-model"),
            thinking_level: Some(ThinkingLevel::Low),
        },
        ScopedModel {
            model: model("provider", "off-model"),
            thinking_level: Some(ThinkingLevel::Off),
        },
        ScopedModel {
            model: model("provider", "no-level-model"),
            thinking_level: None,
        },
    ];
    let high_id = scoped_model_id(&scope[0]);
    let low_id = scoped_model_id(&scope[1]);
    let off_id = scoped_model_id(&scope[2]);
    let no_level_id = scoped_model_id(&scope[3]);
    let request = json!({
        "cases": [
            {
                "scope": null,
                "idLists": [null, [], [high_id.clone()]],
            },
            {
                "scope": source_scope(&scope),
                "idLists": [
                    null,
                    [],
                    [off_id.clone(), low_id.clone(), high_id.clone(), no_level_id.clone(), "other/model"],
                ],
            },
        ],
    });
    let mut source = oracle::TsOracle::spawn("scoped-model-patterns-oracle.mts", "packages/coding-agent/src");
    let expected = source.request(&request);
    assert_eq!(expected["ok"], true, "source: {expected}");

    let no_scope_inputs = vec![None, Some(Vec::new()), Some(vec![high_id.clone()])];
    let no_scope_mapper = create_scoped_model_pattern_mapper(None);
    let no_scope_output = no_scope_inputs
        .into_iter()
        .map(|ids| no_scope_mapper(ids))
        .collect::<Vec<_>>();
    let scoped_inputs = vec![
        None,
        Some(Vec::new()),
        Some(vec![
            off_id,
            low_id,
            high_id,
            no_level_id,
            JsString::from("other/model"),
        ]),
    ];
    let scoped_mapper = create_scoped_model_pattern_mapper(Some(&scope));
    let scoped_output = scoped_inputs
        .into_iter()
        .map(|ids| scoped_mapper(ids))
        .collect::<Vec<_>>();
    let actual = json!([
        {"scopedIds": null, "mapped": no_scope_output},
        {
            "scopedIds": scope.iter().map(scoped_model_id).collect::<Vec<_>>(),
            "mapped": scoped_output,
        },
    ]);
    assert_eq!(actual, expected["output"]);
}
