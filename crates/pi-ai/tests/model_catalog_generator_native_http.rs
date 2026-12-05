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
