use super::*;
use pi_ai::request::{BoxFuture, CallbackError, Fetch, HttpBody, HttpRequest, HttpResponse};
use pi_coding_agent::core::exa_search::ExaSearch;
use pi_coding_agent::core::extensions::types::WorkerTransport;
use pi_js_compat::js_json::JsValue;
use tokio::sync::mpsc::UnboundedReceiver;

struct OneChunk(Option<Vec<u8>>);

impl HttpBody for OneChunk {
    fn next_chunk(&mut self) -> BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        let chunk = self.0.take().map(Ok);
        Box::pin(async move { chunk })
    }
}

#[derive(Default)]
struct FakeExa(Mutex<Vec<HttpRequest>>);

impl Fetch for FakeExa {
    fn fetch(
        &self,
        request: HttpRequest,
        _signal: Option<AbortSignal>,
    ) -> BoxFuture<'_, Result<HttpResponse, CallbackError>> {
        self.0.lock().unwrap().push(request);
        let body = r#"{"results":[{"title":"Lamp","url":"https://example.org/lamp","highlights":["Brass."]}]}"#;
        Box::pin(async move {
            Ok(HttpResponse {
                status: 200,
                status_text: String::new(),
                headers: Vec::new(),
                body: Box::new(OneChunk(Some(body.as_bytes().to_vec()))),
            })
        })
    }
}

/// A daemon that finds only "lamp", and never answers for "slow".
#[derive(Default)]
struct FakeDaemon(Mutex<Vec<(String, JsValue)>>);

impl WorkerTransport for FakeDaemon {
    fn request<'a>(&'a self, method: &'a str, payload: JsValue) -> BoxFuture<'a, Result<JsValue, JsString>> {
        self.0.lock().unwrap().push((method.to_owned(), payload.clone()));
        Box::pin(async move {
            match payload["query"].as_string().unwrap().to_utf8_lossy().as_str() {
                "lamp" => Ok(json!("found by the daemon")),
                "slow" => std::future::pending().await,
                _ => Err("web_search failed: the Exa credit is used up".into()),
            }
        })
    }

    fn subscribe(&self, _: JsString) -> UnboundedReceiver<JsValue> {
        panic!("unexpected subscription")
    }

    fn unregister(&self, _: &JsString) {}
}

struct SearchSession {
    harness: Harness,
    extension: Extension,
    exa: Arc<FakeExa>,
    _home: tempfile::TempDir,
}

impl SearchSession {
    async fn start(model: pi_ai::types::Model) -> Self {
        let home = tempfile::tempdir().unwrap();
        let key_file = home.path().join("exa.key");
        std::fs::write(&key_file, "test-key").unwrap();
        let exa = Arc::new(FakeExa::default());
        let client = Arc::new(ExaSearch::new(exa.clone(), "https://exa.test".to_owned(), key_file));
        let runtime = create_extension_runtime();
        let extension = support::extension(&runtime, "/repo", "<first-party:web-search>", move |pi| {
            pi_coding_agent::bundled_extensions::web_search::web_search_extension(pi, client).expect("web search")
        })
        .await;
        let mut options = HarnessOptions::new("/repo");
        options.model = Some(model);
        let harness = Harness::new(vec![extension.clone()], runtime, options).await;
        Self {
            harness,
            extension,
            exa,
            _home: home,
        }
    }

    async fn search(&self, query: &str, signal: Option<AbortSignal>) -> Result<String, String> {
        let execute = self.extension.read().tools["web_search"].definition.execute.clone();
        let context = Some(self.harness.context());
        execute("call-1".to_owned(), json!({"query": query}), signal, None, context)
            .await
            .map(|result| text_of(&result).to_utf8().unwrap())
            .map_err(|error| error.message.to_utf8().unwrap())
    }
}

#[tokio::test]
async fn every_model_api_searches_with_exa_and_keeps_its_request_payload() {
    for (api, provider) in [
        ("anthropic-messages", "anthropic"),
        ("openai-responses", "openai"),
        ("openai-codex-responses", "openai-codex"),
        ("openai-completions", "proxy"),
    ] {
        let session = SearchSession::start(model_with(api, provider)).await;
        let text = session.search("  brass lamp  ", None).await.unwrap();
        assert!(
            text.contains("https://example.org/lamp") && text.contains("> Brass."),
            "{text}"
        );
        let request = session.exa.0.lock().unwrap().pop().unwrap();
        let body: serde_json::Value = serde_json::from_slice(&request.body.unwrap()).unwrap();
        assert_eq!(body["query"], "brass lamp");

        let payload = json!({"tools": [{"type": "function", "name": "web_search"}]});
        let sent = session
            .harness
            .runner
            .emit_before_provider_request(payload.clone(), model_with(api, provider))
            .await;
        assert_eq!(sent, payload, "{api}");
    }
}

#[tokio::test]
async fn a_server_worker_searches_through_its_daemon_only() {
    let mut session = SearchSession::start(model_with("anthropic-messages", "anthropic")).await;
    let daemon = Arc::new(FakeDaemon::default());
    session.harness.runner.set_worker_rpc(Some(daemon.clone()));
    assert_eq!(session.search("lamp", None).await.unwrap(), "found by the daemon");
    assert_eq!(
        *daemon.0.lock().unwrap(),
        [("web_search".to_owned(), json!({"query": "lamp"}))]
    );
    assert_eq!(
        session.search("sofa", None).await.unwrap_err(),
        "web_search failed: the Exa credit is used up"
    );
    assert!(session.exa.0.lock().unwrap().is_empty(), "no direct search");
}

#[tokio::test]
async fn a_search_ends_when_the_caller_aborts_and_needs_a_query() {
    let mut session = SearchSession::start(model_with("anthropic-messages", "anthropic")).await;
    session
        .harness
        .runner
        .set_worker_rpc(Some(Arc::new(FakeDaemon::default())));
    let controller = pi_js_compat::abort::AbortController::new();
    let signal = controller.signal();
    let (found, ()) = tokio::join!(session.search("slow", Some(signal)), async { controller.abort(None) });
    assert_eq!(found.unwrap_err(), "This operation was aborted");
    assert_eq!(
        session.search("  ", None).await.unwrap_err(),
        "web_search query is required"
    );
}
