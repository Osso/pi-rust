//! Port of `packages/ai/src/image-models.ts`.

use crate::image_models_generated::image_model_groups;
use crate::types::ImagesModel;

/// `getImageModel(provider, modelId)`.
///
/// The TypeScript signature claims a model but returns `undefined` for unknown
/// provider/model pairs; Rust makes that case explicit with `Option`. Each hit
/// is an owned copy, matching the pinned `structuredClone`.
pub fn get_image_model(provider: &str, model_id: &str) -> Option<ImagesModel> {
    image_model_groups()
        .iter()
        .find(|(name, _)| name == provider)
        .and_then(|(_, models)| models.iter().find(|model| model.id == model_id))
        .cloned()
}

/// `getImageProviders()`.
pub fn get_image_providers() -> Vec<&'static str> {
    image_model_groups()
        .iter()
        .map(|(provider, _)| provider.as_str())
        .collect()
}

/// `getImageModels(provider)`; unknown providers yield an empty vector.
/// Every call returns independent model copies.
pub fn get_image_models(provider: &str) -> Vec<ImagesModel> {
    image_model_groups()
        .iter()
        .find(|(name, _)| name == provider)
        .map_or_else(Vec::new, |(_, models)| models.clone())
}
