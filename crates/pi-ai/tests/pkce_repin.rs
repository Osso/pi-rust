use pi_ai::auth::oauth::pkce::generate_pkce_with;
use pi_js_compat::js_json::{JsString, JsValue};

struct RejectedRandom(pi_ai::request::CallbackError);
impl pi_ai::auth::oauth::support::RandomSource for RejectedRandom {
    fn fill(&self, _: &mut [u8]) -> Result<(), pi_ai::request::CallbackError> {
        Err(self.0.clone())
    }
    fn uuid(&self) -> Result<String, pi_ai::request::CallbackError> {
        pi_ai::auth::oauth::support::uuid_v4(self)
    }
}

#[test]
fn random_source_rejection_preserves_original_callback_error() {
    for reason in [
        pi_js_compat::abort::AbortReason::Value(JsValue::String(JsString::from_utf16(vec![0xd800]))),
        pi_js_compat::node_error::NativeNodeError::new("Error", "Deriving bits failed")
            .with_property("code", JsValue::String("ERR_CRYPTO_OPERATION_FAILED".into()))
            .into(),
    ] {
        let expected = pi_ai::request::CallbackError::from_rejection(reason);
        let random = RejectedRandom(expected.clone());
        for actual in [
            generate_pkce_with(|_| Err(expected.clone())).unwrap_err(),
            pi_ai::auth::oauth::support::random_hex(&random, 16).unwrap_err(),
            pi_ai::auth::oauth::support::uuid_v4(&random).unwrap_err(),
        ] {
            assert_eq!(actual.thrown_value(), expected.thrown_value());
        }
    }
}
