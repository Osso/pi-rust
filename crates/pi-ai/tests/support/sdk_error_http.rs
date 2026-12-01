use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub(crate) async fn serve_error_once(status: &str, headers: &[(&str, &str)], body: &str) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind error server");
    let base_url = format!("http://{}", listener.local_addr().expect("error server address"));
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        response.push_str(&format!("{name}: {value}\r\n"));
    }
    response.push_str("\r\n");
    response.push_str(body);
    let server = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(5), reply_once(listener, response))
            .await
            .expect("provider error request timed out");
    });
    (base_url, server)
}

async fn reply_once(listener: TcpListener, response: String) {
    let (socket, _) = listener.accept().await.expect("accept error request");
    let mut request = BufReader::new(socket);
    let mut line = String::new();
    request.read_line(&mut line).await.expect("read request line");
    assert!(line.starts_with("POST "), "expected provider POST, got {line:?}");
    let mut content_length = None;
    loop {
        line.clear();
        request.read_line(&mut line).await.expect("read request header");
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').expect("HTTP request header");
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(value.trim().parse().expect("request content length"));
        }
    }
    let mut body = vec![0; content_length.expect("request Content-Length")];
    request.read_exact(&mut body).await.expect("read request body");
    request
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .expect("send error response");
}
