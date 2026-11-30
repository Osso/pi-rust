//! `process.env` reads observe runtime overlay mutations like Node.

use std::sync::{Arc, Mutex};

use pi_ai::request::{BoxFuture, CallbackError, Fetch, HttpRequest, HttpResponse};
use pi_js_compat::abort::AbortSignal;

use pi_ai::env_api_keys::get_env_api_key;
use pi_js_compat::process_env;

#[test]
fn provider_env_keys_observe_process_env_overlay() {
    process_env::set("ZAI_API_KEY", "overlay-key");
    let found = get_env_api_key("zai", None).unwrap();
    process_env::remove("ZAI_API_KEY");

    assert_eq!(
        found.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("overlay-key"))
    );
}

/// OpenAI SDK constructor defaults `organization`/`project` from `OPENAI_ORG_ID`/`OPENAI_PROJECT_ID`.
#[tokio::test]
async fn openai_sdk_requests_carry_organization_and_project_from_process_env() {
    process_env::set("OPENAI_ORG_ID", " org-example ");
    process_env::set("OPENAI_PROJECT_ID", "proj_example");
    let fetch = Arc::new(HeaderRecorder::default());
    let model: pi_ai::types::Model = serde_json::from_value(serde_json::json!({
        "id": "gpt-5.5", "name": "gpt-5.5", "api": "openai-responses", "provider": "openai",
        "baseUrl": "https://api.openai.com/v1", "reasoning": true, "input": ["text"],
        "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0},
        "contextWindow": 128000, "maxTokens": 4096
    }))
    .expect("model");
    let context = pi_ai::types::Context {
        system_prompt: None,
        messages: Vec::new(),
        tools: None,
    };
    let options = pi_ai::request::StreamOptions {
        request: pi_ai::request::ProviderRequestOptions {
            api_key: Some("test-key".into()),
            fetch: Some(fetch.clone() as Arc<dyn Fetch>),
            max_retries: Some(0.0),
            ..Default::default()
        },
        ..Default::default()
    };
    pi_ai::api::openai_responses::stream(model, context, options)
        .result()
        .await
        .expect("stream result");
    process_env::remove("OPENAI_ORG_ID");
    process_env::remove("OPENAI_PROJECT_ID");

    let requests = fetch.requests.lock().expect("requests lock");
    let request = &requests[0];
    let header = |name: &str| {
        request
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone())
    };
    assert_eq!(header("openai-organization").as_deref(), Some("org-example"));
    assert_eq!(header("openai-project").as_deref(), Some("proj_example"));
}

/// Records each request and fails it like an offline network.
#[derive(Default)]
struct HeaderRecorder {
    requests: Mutex<Vec<HttpRequest>>,
}

impl Fetch for HeaderRecorder {
    fn fetch(
        &self,
        request: HttpRequest,
        _signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        self.requests.lock().expect("requests lock").push(request);
        Box::pin(async { Err(CallbackError::new("offline")) })
    }
}
