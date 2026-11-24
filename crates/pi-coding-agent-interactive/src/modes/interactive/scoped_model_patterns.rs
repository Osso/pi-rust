use std::collections::HashMap;

use pi_js_compat::{js_format, js_json::JsString};

use crate::core::model_resolver::ScopedModel;
use crate::modes::interactive::components::scoped_models_selector::EnabledIds;

pub fn scoped_model_id(scoped: &ScopedModel) -> JsString {
    js_format!("{}/{}", scoped.model.provider, scoped.model.id)
}

/// Restores the initial scope's reasoning suffixes after the selector returns bare IDs.
pub fn create_scoped_model_pattern_mapper(
    scope: Option<&[ScopedModel]>,
) -> impl Fn(EnabledIds) -> EnabledIds + 'static {
    let levels = scope
        .unwrap_or(&[])
        .iter()
        .filter_map(|scoped| scoped.thinking_level.map(|level| (scoped_model_id(scoped), level)))
        .collect::<HashMap<_, _>>();

    move |enabled_ids| {
        enabled_ids.map(|ids| {
            ids.into_iter()
                .map(|id| match levels.get(&id) {
                    Some(level) => js_format!("{}:{}", id, level.as_str()),
                    None => id,
                })
                .collect()
        })
    }
}
