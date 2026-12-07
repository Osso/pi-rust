//! Frozen registry/result provenance; fake providers only, no network.
use pi_ai::{
    auth::{AuthError, OAuthCredential},
    oauth::*,
    request::BoxFuture,
};
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
struct Fake(Arc<AtomicUsize>);
impl OAuthProviderInterface for Fake {
    fn id(&self) -> &str {
        "phase1-fake"
    }
    fn name(&self) -> &str {
        "Synthetic"
    }
    fn login(
        &self,
        _callbacks: Arc<dyn OAuthLoginCallbacks>,
    ) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        Box::pin(async { Err(AuthError::failed("unused")) })
    }
    fn refresh_token(&self, c: OAuthCredential) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            assert_eq!(c.refresh.to_utf8().unwrap(), "A");
            let expires = pi_js_compat::date::js_now_millis() + 3_600_000.0;
            Ok(OAuthCredential::new("B", "new", expires))
        })
    }
    fn get_api_key(
        &self,
        c: &OAuthCredentials,
    ) -> Result<pi_js_compat::js_json::JsString, pi_ai::request::CallbackError> {
        Ok(c.access.clone())
    }
}
#[tokio::test]
async fn registry_helpers_preserve_result_provenance_and_builtin_order() {
    reset_oauth_providers();
    assert_eq!(
        get_oauth_providers()
            .iter()
            .map(|p| p.id().to_owned())
            .collect::<Vec<_>>(),
        ["anthropic", "openai-codex", "openai-codex-gc", "openai-codex-team"]
    );
    assert!(get_oauth_provider("github-copilot").is_none());
    let count = Arc::new(AtomicUsize::new(0));
    register_oauth_provider(Arc::new(Fake(count.clone())));
    assert!(
        get_oauth_api_key("phase1-fake", &HashMap::new())
            .await
            .unwrap()
            .is_none()
    );
    let creds = HashMap::from([("phase1-fake".to_owned(), OAuthCredential::new("A", "old", 0.0))]);
    let result = get_oauth_api_key("phase1-fake", &creds).await.unwrap().unwrap();
    assert_eq!(result.api_key.to_utf8().unwrap(), "new");
    assert_eq!(result.new_credentials.refresh.to_utf8().unwrap(), "B");
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let creds = HashMap::from([("phase1-fake".to_owned(), result.new_credentials)]);
    assert_eq!(
        get_oauth_api_key("phase1-fake", &creds)
            .await
            .unwrap()
            .unwrap()
            .api_key
            .to_utf8()
            .unwrap(),
        "new"
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
    unregister_oauth_provider("phase1-fake");
    assert!(get_oauth_provider("phase1-fake").is_none());
    assert!(
        refresh_oauth_token("phase1-fake", OAuthCredential::new("A", "old", 0.0))
            .await
            .unwrap_err()
            .to_string()
            .contains("Unknown OAuth provider: phase1-fake")
    );
}

#[path = "support/oauth.rs"]
mod support;
#[tokio::test]
async fn builtin_response_handoff_preserves_utf16_tokens() {
    use pi_ai::auth::{OAuthAuth, oauth::anthropic::AnthropicOAuth};
    use support::recording_fetch::{RecordingFetch, ScriptedResponse};
    let fetch = RecordingFetch::new(vec![ScriptedResponse::json(
        200,
        r#"{"access_token":"a\ud800","refresh_token":"r\udfff","expires_in":3600}"#,
    )]);
    let provider = AnthropicOAuth::with_runtime(support::runtime(fetch.clone(), 0.0));
    let credential = provider
        .refresh(OAuthCredential::new(
            pi_js_compat::js_json::JsString::from_utf16(vec![65, 0xdfff]),
            "old",
            0.0,
        ))
        .await
        .unwrap();
    assert_eq!(credential.refresh.units(), [114, 0xdfff]);
    assert_eq!(credential.access.units(), [97, 0xd800]);
    let requests = fetch.requests();
    let body = std::str::from_utf8(requests[0].body.as_ref().unwrap()).unwrap();
    let sent = pi_js_compat::js_json::parse_lossless(body).unwrap();
    assert_eq!(
        sent.get("refresh_token").unwrap().as_string().unwrap().units(),
        [65, 0xdfff]
    );
}

#[test]
fn outbound_json_form_and_header_keep_boundary_values_without_mutating_tokens() {
    use pi_ai::auth::oauth::support::{form_encode, json_request, to_form_usv_string};
    use pi_js_compat::js_json::{JsObject, JsString, JsValue};
    let cases = [
        (
            [65, 0xdfff],
            r#"{"refresh_token":"A\udfff"}"#,
            "refresh_token=A%EF%BF%BD",
            Some(
                "Cannot convert argument to a ByteString because the character at index 1 has a value of 57343 which is greater than 255.",
            ),
        ),
        ([65, 10], r#"{"refresh_token":"A\n"}"#, "refresh_token=A%0A", None),
        ([65, 255], r#"{"refresh_token":"Aÿ"}"#, "refresh_token=A%C3%BF", None),
        (
            [0xd83d, 0xde00],
            r#"{"refresh_token":"😀"}"#,
            "refresh_token=%F0%9F%98%80",
            Some(
                "Cannot convert argument to a ByteString because the character at index 0 has a value of 55357 which is greater than 255.",
            ),
        ),
    ];
    for (units, expected_json, expected_form, expected_header_error) in cases {
        let token = JsString::from_utf16(units.to_vec());
        let body = JsValue::Object(JsObject::from_iter([(
            "refresh_token".into(),
            JsValue::String(token.clone()),
        )]));
        let request = json_request("http://localhost.invalid", body, false);
        assert_eq!(String::from_utf8(request.body.unwrap()).unwrap(), expected_json);
        assert_eq!(
            form_encode(&[("refresh_token", &to_form_usv_string(&token))]),
            expected_form
        );
        let credential = OAuthCredential::new(token, "unused", 0.0);
        let header = pi_ai::request::header_value(&credential.refresh);
        if let Some(message) = expected_header_error {
            let error = header.unwrap_err();
            assert_eq!(error.name, "TypeError");
            assert_eq!(error.message, message);
            assert_eq!(error.code, None);
        } else {
            assert!(header.is_ok(), "{header:?}");
        }
        assert_eq!(credential.refresh.units(), units);
    }
}
