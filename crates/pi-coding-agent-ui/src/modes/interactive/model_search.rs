//! Ported from `packages/coding-agent/src/modes/interactive/model-search.ts`.

use crate::core::model_registry::ModelRegistry;
use crate::core::model_resolver::ScopedModel;
use pi_ai::types::Model;
use pi_js_compat::{js_json::JsString, node_error::NativeNodeError};

/// Models available for interactive selection and slash-command matching.
pub fn list_selectable_models(
    model_registry: &ModelRegistry,
    scoped_models: &[ScopedModel],
) -> Result<Vec<Model>, NativeNodeError> {
    if scoped_models.is_empty() {
        return model_registry.get_available();
    }

    Ok(scoped_models
        .iter()
        .filter(|scoped| !model_registry.is_model_disabled(&scoped.model.provider, &scoped.model.id))
        .map(|scoped| scoped.model.clone())
        .collect())
}

/// Model fields used for fuzzy search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSearchItem {
    pub id: String,
    pub provider: String,
    pub name: Option<JsString>,
}

/// Candidate strings a model is fuzzy-matched against.
pub fn get_model_search_candidates(item: &ModelSearchItem) -> Vec<JsString> {
    let mut candidates = vec![
        item.id.clone().into(),
        format!("{}/{}", item.provider, item.id).into(),
        format!("{} {}", item.provider, item.id).into(),
    ];
    // The source's `if (name)` drops an empty display name.
    if let Some(name) = &item.name
        && !name.is_empty()
    {
        candidates.push(name.clone());
    }
    candidates
}
