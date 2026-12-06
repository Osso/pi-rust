use pi_ai::auth::{AuthError, OAuthCredential};
use pi_ai::oauth::{
    OAuthCredentials, OAuthLoginCallbacks, OAuthProviderInterface, get_oauth_api_key, register_oauth_provider,
    unregister_oauth_provider,
};
use pi_ai::request::{BoxFuture, CallbackError};
use pi_js_compat::abort::{AbortController, AbortReason, AbortSignal};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use std::collections::HashMap;
use std::sync::Arc;
struct Cancelled(AbortSignal);
impl OAuthProviderInterface for Cancelled {
    fn id(&self) -> &str {
        "abort-fixture"
    }
    fn name(&self) -> &str {
        "Fixture"
    }
    fn login(&self, _: Arc<dyn OAuthLoginCallbacks>) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        Box::pin(async { Err(AuthError::failed("must not login")) })
    }
    fn refresh_token(&self, _: OAuthCredentials) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        let signal = self.0.clone();
        Box::pin(async move { Err(AuthError::from_abort_reason(signal.wait().await)) })
    }
    fn get_api_key(&self, _: &OAuthCredentials) -> Result<JsString, CallbackError> {
        Ok("unused".into())
    }
}
#[tokio::test]
async fn legacy_refresh_wrapper_preserves_abort_causes_and_string_conversion() {
    let message = JsString::from_utf16(vec![78, 0xd800]);
    let native = NativeNodeError::from_constructor(NativeErrorClass::TypeError, message.clone())
        .with_cause(AbortReason::Value(JsValue::Bool(false)))
        .with_property("code", JsValue::String("E_CANCEL".into()));
    let prefix = "Failed to refresh OAuth token for abort-fixture: ";
    let raw_message = pi_js_compat::js_format!("{}{}", prefix, message);
    let cases = [
        (
            None,
            json!({"name":"Error","message":format!("{prefix}This operation was aborted"),"cause":{"name":"AbortError","message":"This operation was aborted","code":20}}),
        ),
        (
            Some(AbortReason::Value(JsValue::Bool(false))),
            json!({"name":"Error","message":format!("{prefix}false"),"cause":false}),
        ),
        (
            Some(AbortReason::Value(JsValue::String(message.clone()))),
            json!({"name":"Error","message":raw_message,"cause":message}),
        ),
        (
            Some(AbortReason::Value(json!({"toString":0}))),
            json!({"name":"TypeError","message":"Cannot convert object to primitive value"}),
        ),
        (
            Some(native.into()),
            json!({"name":"Error","message":raw_message,"cause":{"name":"TypeError","message":message,"code":"E_CANCEL","cause":false}}),
        ),
    ];
    for (reason, expected) in cases {
        let controller = AbortController::new();
        controller.abort(reason);
        register_oauth_provider(Arc::new(Cancelled(controller.signal())));
        let error = get_oauth_api_key(
            "abort-fixture",
            &HashMap::from([("abort-fixture".into(), OAuthCredential::new("r", "old", 0.0))]),
        )
        .await
        .unwrap_err();
        unregister_oauth_provider("abort-fixture");
        assert_eq!(error.into_callback().thrown_value().value(), expected);
    }
}
