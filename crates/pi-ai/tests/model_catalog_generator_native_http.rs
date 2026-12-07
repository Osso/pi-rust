use pi_ai::model_catalog_generator::{Generator, fetch_native};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

// Frozen fetchOpenRouterModels reads JSON even when response.status is 503.
#[tokio::test]
async fn unsuccessful_status_reads_broken_body_and_catches_terminated_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 2048];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        socket
            .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 10\r\nConnection: close\r\n\r\nabc")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
    });
    let result = tokio::time::timeout(Duration::from_secs(4), fetch_native(&url))
        .await
        .unwrap();
    let error = result.as_ref().unwrap_err();
    assert_eq!(error.name, pi_js_compat::js_json::JsString::from("TypeError"));
    assert_eq!(error.message, pi_js_compat::js_json::JsString::from("terminated"));
    let mut fetch = |_: &str| result.clone();
    let mut generator = Generator::new(&mut fetch);
    assert!(
        generator
            .fetch_open_router_models()
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(generator.logs[1][2], error.thrown_value().value());
    server.await.unwrap();
}

// A refused connection is the shared `TypeError: fetch failed` value; both HTTP catalog fetchers log
// it under their own label and continue with an empty list.
#[tokio::test]
async fn send_failure_logs_fetch_failed_under_each_catalog_label() {
    // Port 1 (tcpmux) is privileged and unused, so the connection is refused without racing a
    // released ephemeral port that another process could take.
    let url = "http://127.0.0.1:1/".to_owned();
    let result = tokio::time::timeout(Duration::from_secs(4), fetch_native(&url))
        .await
        .unwrap();
    let error = result.as_ref().unwrap_err();
    assert_eq!(error.name, pi_js_compat::js_json::JsString::from("TypeError"));
    assert_eq!(error.message, pi_js_compat::js_json::JsString::from("fetch failed"));
    let mut fetch = |_: &str| result.clone();
    let mut generator = Generator::new(&mut fetch);
    let open_router = generator.fetch_open_router_models().unwrap();
    let gateway = generator.fetch_ai_gateway_models().unwrap();
    assert!(open_router.as_array().unwrap().is_empty());
    assert!(gateway.as_array().unwrap().is_empty());
    let thrown = error.thrown_value().value();
    let cause = thrown["cause"].as_string().expect("string cause").to_utf8_lossy();
    assert!(cause.contains("Connection refused"), "{cause}");
    assert!(
        !cause.contains(&url),
        "the cause must not repeat the request URL: {cause}"
    );
    assert_eq!(
        generator.logs,
        vec![
            pi_js_compat::js_json!(["log", "Fetching models from OpenRouter API..."]),
            pi_js_compat::js_json!(["error", "Failed to fetch OpenRouter models:", thrown.clone()]),
            pi_js_compat::js_json!(["log", "Fetching models from Vercel AI Gateway API..."]),
            pi_js_compat::js_json!(["error", "Failed to fetch Vercel AI Gateway models:", thrown]),
        ]
    );
}
