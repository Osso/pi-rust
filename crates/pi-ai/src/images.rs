//! Port of `packages/ai/src/images.ts`.

use crate::images_api_registry::get_images_api_provider;
use crate::request::{BoxFuture, CallbackError, ImagesOptions};
use crate::types::{AssistantImages, ImagesContext, ImagesModel};

/// `generateImages(model, context, options?)`.
///
/// The registry starts with the bundled image APIs (the TypeScript import side effect);
/// throws-equivalent `Err` when no API provider is registered for `model.api`.
pub fn generate_images(
    model: ImagesModel,
    context: ImagesContext,
    options: ImagesOptions,
) -> BoxFuture<'static, Result<AssistantImages, CallbackError>> {
    let provider = get_images_api_provider(&model.api);
    let api = model.api.clone();
    Box::pin(async move {
        let Some(provider) = provider else {
            return Err(CallbackError::new(format!("No API provider registered for api: {api}")));
        };
        provider.generate_images(model, context, options).await
    })
}
