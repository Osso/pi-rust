use pi_js_compat::js_json::JsString;
use std::sync::Arc;

use pi_ai::auth::{ApiKeyAuth, ApiKeyResolveInput, AuthError, AuthResult, ProviderAuth};
use pi_ai::images_models::{
    CreateImagesProviderOptions, ImagesModels, MutableImagesModels, create_images_models, create_images_provider,
};
use pi_ai::request::{BoxFuture, CallbackError, ImagesOptions, ProviderImages};
use pi_ai::types::{AssistantImages, ImagesContext, ImagesModel};

struct StaticAuth {
    result: Option<AuthResult>,
}

impl ApiKeyAuth for StaticAuth {
    fn name(&self) -> JsString {
        "Test key".into()
    }

    fn resolve(&self, _input: ApiKeyResolveInput) -> BoxFuture<'static, Result<Option<AuthResult>, AuthError>> {
        let result = self.result.clone();
        Box::pin(async move { Ok(result) })
    }
}

#[tokio::test]
async fn image_refresh_preserves_an_existing_models_error() {
    use pi_ai::auth::resolve::{ModelsError, ModelsErrorCode};
    let models = create_images_models(Default::default());
    let original = ModelsError::with_cause(
        ModelsErrorCode::Auth,
        "catalog permission denied",
        Some(Box::new(pi_js_compat::abort::AbortReason::Value(
            pi_js_compat::js_json::JsValue::String("cause".into()),
        ))),
    );
    let failure = original.clone();
    models.set_provider(create_images_provider(CreateImagesProviderOptions {
        id: "p1".into(),
        name: None,
        auth: ProviderAuth::api_key(Arc::new(StaticAuth { result: None })),
        models: vec![],
        refresh_models: Some(Arc::new(move || {
            let failure = failure.clone();
            Box::pin(async move { Err(failure.into_callback()) })
        })),
        api: Arc::new(RejectingApi),
    }));
    assert_eq!(models.refresh(Some("p1")).await.unwrap_err(), original);
}

struct RejectingApi;

impl ProviderImages for RejectingApi {
    fn generate_images(
        &self,
        _model: ImagesModel,
        _context: ImagesContext,
        _options: ImagesOptions,
    ) -> BoxFuture<'_, Result<AssistantImages, CallbackError>> {
        Box::pin(async {
            Err(pi_js_compat::node_error::NativeNodeError::new("TypeError", "image request failed").into())
        })
    }
}
