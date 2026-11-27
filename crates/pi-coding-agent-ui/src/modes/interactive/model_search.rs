//! Ported from `packages/coding-agent/src/modes/interactive/model-search.ts`.

use crate::core::model_registry::ModelRegistry;
use crate::core::model_resolver::ScopedModel;
use pi_ai::types::Model;
use pi_js_compat::{js_json::JsString, node_error::NativeNodeError};
use pi_tui::fuzzy::fuzzy_filter;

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
        .filter_map(|scoped| {
            let model = &scoped.model;
            let refreshed = model_registry.find(&model.provider, &model.id)?;
            if model_registry.is_model_disabled(&model.provider, &model.id) {
                return None;
            }
            Some(refreshed)
        })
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

/// Fuzzy-filters models and promotes an exact provider/id query ahead of fuzzy ties.
pub fn search_models<T: Clone>(
    items: &[T],
    query: &JsString,
    to_search_item: impl Fn(&T) -> ModelSearchItem,
) -> Vec<T> {
    let mut matches = fuzzy_filter(items, query, |item| get_model_search_candidates(&to_search_item(item)));
    let normalized_query = query.trim().to_lowercase();
    let exact_index = matches.iter().position(|item| {
        let item = to_search_item(item);
        JsString::from(format!("{}/{}", item.provider, item.id)).to_lowercase() == normalized_query
    });
    let Some(exact_index) = exact_index.filter(|index| *index > 0) else {
        return matches;
    };
    let exact = matches.remove(exact_index);
    matches.insert(0, exact);
    matches
}
