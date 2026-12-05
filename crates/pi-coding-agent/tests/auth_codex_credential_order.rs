#[path = "../../pi-ai/tests/support/oauth.rs"]
mod oauth_support;

use oauth_support::recording_fetch::{RecordingFetch, ScriptedResponse};
use pi_ai::auth::OAuthAuth;
use pi_ai::auth::oauth::openai_codex::OpenAICodexOAuth;
use pi_ai::oauth::OAuthCredentials;
use pi_js_compat::js_json::{self, JsString, JsValue};
use serde_json::json;

const NOW: f64 = 1_750_000_000_000.0;

fn jwt(payload: &str) -> String {
    format!(
        "e30=.{}.signature",
        pi_js_compat::base64::buffer_to_base64(payload.as_bytes())
    )
}

#[tokio::test]
async fn codex_token_email_claim_is_not_dropped() {
    let access = jwt(r#"{"https://api.openai.com/auth":{"chatgpt_account_id":"account-123"}}"#);
    let token = json!({"access_token":access,"refresh_token":"rotated","expires_in":3600,
        "id_token":jwt(r#"{"email":"person@example.test"}"#)});
    let fetch = RecordingFetch::new(vec![ScriptedResponse::json(200, &token.to_string())]);
    let provider = OpenAICodexOAuth::with_runtime(oauth_support::runtime(fetch, NOW));
    let credential = provider
        .refresh(OAuthCredentials::new("old-refresh", "old", 0.0))
        .await
        .unwrap();
    assert_eq!(
        credential.extra.get(&JsString::from("email")),
        Some(&JsValue::String("person@example.test".into()))
    );
}

#[test]
fn typed_oauth_credential_roundtrip_keeps_interleaved_known_and_extra_keys() {
    let raw = js_json::parse_lossless(
        r#"{"type":"oauth","access":"a","tenant":"t","refresh":"r","expires":123,"email":"e"}"#,
    )
    .unwrap();
    let value = OAuthCredentials::from_js_value(&raw).unwrap();
    assert_eq!(
        js_json::stringify_lossless(&value.to_js_value()),
        js_json::stringify_lossless(&raw)
    );
    assert_eq!(
        value.extra.get(&JsString::from("tenant")),
        Some(&JsValue::String("t".into()))
    );
}
