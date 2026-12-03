use super::Viewer;
use std::{collections::HashMap, net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::{sleep, timeout},
};

const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'self'; object-src 'none'; base-uri 'none'";
const DEADLINE: Duration = Duration::from_secs(3);

struct Response {
    status: u16,
    headers: HashMap<String, String>,
    body: BufReader<TcpStream>,
}

impl Response {
    async fn body_text(&mut self) -> String {
        let length: usize = self.headers["content-length"].parse().unwrap();
        let mut bytes = vec![0; length];
        timeout(DEADLINE, self.body.read_exact(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        String::from_utf8(bytes).unwrap()
    }

    async fn chunk(&mut self, deadline: Duration) -> Option<String> {
        timeout(deadline, async {
            let mut size = String::new();
            self.body.read_line(&mut size).await.unwrap();
            let size = usize::from_str_radix(size.trim_end(), 16).unwrap();
            let mut bytes = vec![0; size + 2];
            self.body.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes[size..], b"\r\n");
            (size > 0).then(|| String::from_utf8(bytes[..size].to_vec()).unwrap())
        })
        .await
        .unwrap()
    }
}

fn viewer_address(viewer: &Viewer) -> (SocketAddr, &str) {
    let (address, token) = viewer
        .url()
        .strip_prefix("http://")
        .unwrap()
        .split_once("/?token=")
        .unwrap();
    (address.parse().unwrap(), token)
}

async fn request(address: SocketAddr, path: &str) -> Response {
    timeout(DEADLINE, async {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(format!("GET {path} HTTP/1.1\r\nHost: {address}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut body = BufReader::new(stream);
        let mut line = String::new();
        body.read_line(&mut line).await.unwrap();
        let status = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        let mut headers = HashMap::new();
        loop {
            line.clear();
            assert!(body.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            let (key, value) = line.split_once(':').unwrap();
            headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
        }
        Response { status, headers, body }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn viewer_authenticates_every_route_and_serves_exact_html_policy() {
    let viewer = Viewer::start().await.unwrap();
    let (address, token) = viewer_address(&viewer);
    assert_eq!(address.ip().to_string(), "127.0.0.1");
    assert_ne!(address.port(), 0);
    assert_eq!(token.len(), 48);
    assert!(
        token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    let other = Viewer::start().await.unwrap();
    assert_ne!(token, viewer_address(&other).1);
    other.close().await;
    let wrong = if token.starts_with('0') {
        format!("1{}", &token[1..])
    } else {
        format!("0{}", &token[1..])
    };
    for path in [
        "/".to_owned(),
        "/events".to_owned(),
        format!("/events?token={wrong}"),
        format!("/unknown?token=bad&token={token}"),
    ] {
        let mut response = request(address, &path).await;
        assert_eq!(response.status, 403);
        assert_eq!(response.headers["content-type"], "text/plain");
        assert_eq!(response.body_text().await, "Forbidden");
    }
    assert!(!viewer.has_connected_client());
    let mut unknown = request(address, &format!("/missing?token={token}")).await;
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.body_text().await, "");
    let mut empty = request(address, &format!("/?token={token}")).await;
    assert_eq!(empty.status, 200);
    assert_eq!(empty.headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(empty.headers["cache-control"], "no-store");
    assert_eq!(empty.headers["content-security-policy"], CSP);
    assert_eq!(empty.body_text().await, "");
    viewer.publish("<body>é</body></body>");
    let snippet = format!(
        r#"<script>(function(){{var es=new EventSource("/events?token={token}");es.onmessage=function(e){{if(e.data==="reload")location.reload();}};}})();</script>"#
    );
    let encoded_token = format!("%{:02X}{}", token.as_bytes()[0], &token[1..]);
    let mut page = request(address, &format!("/?%74oken={encoded_token}&token=wrong")).await;
    assert_eq!(page.body_text().await, format!("<body>é{snippet}</body></body>"));
    viewer.publish("fragment");
    let mut page = request(address, &format!("/?token={token}")).await;
    assert_eq!(page.body_text().await, format!("fragment{snippet}"));
    viewer.close().await;
}

async fn connect_events(address: SocketAddr, token: &str) -> Response {
    let mut response = request(address, &format!("/events?token={token}")).await;
    assert_eq!(response.status, 200);
    assert_eq!(response.headers["content-type"], "text/event-stream");
    assert_eq!(response.headers["cache-control"], "no-store");
    assert_eq!(response.headers["connection"], "keep-alive");
    assert_eq!(response.headers["transfer-encoding"], "chunked");
    assert_eq!(response.chunk(DEADLINE).await.as_deref(), Some(": connected\n\n"));
    response
}

async fn wait_for_disconnect(viewer: &Viewer) {
    timeout(DEADLINE, async {
        while viewer.has_connected_client() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn viewer_reloads_all_clients_tracks_disconnects_and_closes_listener() {
    let viewer = Viewer::start().await.unwrap();
    let (address, token) = viewer_address(&viewer);
    let mut first = connect_events(address, token).await;
    let mut second = connect_events(address, token).await;
    assert!(viewer.has_connected_client());
    viewer.publish("first");
    viewer.publish("second");
    for client in [&mut first, &mut second] {
        for _ in 0..2 {
            assert_eq!(client.chunk(DEADLINE).await.as_deref(), Some("data: reload\n\n"));
        }
    }
    drop(first);
    assert!(viewer.has_connected_client());
    drop(second);
    wait_for_disconnect(&viewer).await;
    let mut last = connect_events(address, token).await;
    let mut partial = TcpStream::connect(address).await.unwrap();
    partial.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
    timeout(DEADLINE, viewer.close()).await.unwrap();
    assert_eq!(last.chunk(DEADLINE).await, None);
    let mut byte = [0];
    assert_eq!(timeout(DEADLINE, last.body.read(&mut byte)).await.unwrap().unwrap(), 0);
    // Closing a socket with unread partial request bytes can produce a TCP reset.
    let partial_end = timeout(DEADLINE, partial.read(&mut byte)).await.unwrap();
    match partial_end {
        Ok(0) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        unexpected => panic!("partial request socket did not close: {unexpected:?}"),
    }
    assert!(TcpStream::connect(address).await.is_err());
}

#[tokio::test]
async fn viewer_sends_heartbeat_and_drop_closes_listener() {
    let viewer = Viewer::start().await.unwrap();
    let (address, token) = viewer_address(&viewer);
    let mut client = connect_events(address, token).await;
    assert_eq!(
        client.chunk(Duration::from_secs(28)).await.as_deref(),
        Some(": keepalive\n\n")
    );
    drop(viewer);
    assert_eq!(client.chunk(DEADLINE).await, None);
    timeout(DEADLINE, async {
        while TcpStream::connect(address).await.is_ok() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}
