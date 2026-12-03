use std::{
    hint::black_box,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch},
    task::{JoinHandle, JoinSet},
    time::{Instant, interval_at, timeout},
};

const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'self'; object-src 'none'; base-uri 'none'";
const TOKEN_BYTES: usize = 24;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
const MAX_HEADER_BYTES: usize = 16 * 1024;
const CLOSE_DEADLINE: Duration = Duration::from_secs(1);
const SSE_HEADERS: &str = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-store\r\nconnection: keep-alive\r\ntransfer-encoding: chunked\r\n\r\n";

type ClientSender = mpsc::UnboundedSender<&'static str>;
type SharedPage = Arc<Mutex<Page>>;

#[derive(Default)]
struct Page {
    html: String,
    clients: Vec<ClientSender>,
}

impl Page {
    fn send_event(&mut self, event: &'static str) {
        self.clients.retain(|client| client.send(event).is_ok());
    }
}

pub(super) struct Viewer {
    url: String,
    token: Arc<str>,
    page: SharedPage,
    shutdown: watch::Sender<()>,
    server: JoinHandle<()>,
}

impl Viewer {
    pub(super) async fn start() -> io::Result<Self> {
        let token: Arc<str> = generate_token()?.into();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let url = format!("http://{}/?token={token}", listener.local_addr()?);
        let page = SharedPage::default();
        let (shutdown, closed) = watch::channel(());
        let server = tokio::spawn(serve(listener, page.clone(), token.clone(), closed));
        Ok(Self {
            url,
            token,
            page,
            shutdown,
            server,
        })
    }

    pub(super) fn url(&self) -> &str {
        &self.url
    }

    pub(super) fn has_connected_client(&self) -> bool {
        !self.page.lock().expect("viewer page lock").clients.is_empty()
    }

    pub(super) fn publish(&self, html: &str) {
        let html = inject_live_reload(html, &self.token);
        let mut page = self.page.lock().expect("viewer page lock");
        page.html = html;
        page.send_event("data: reload\n\n");
    }

    pub(super) async fn close(self) {
        // Dropping the sender also wakes all connections if the viewer is dropped
        // without an explicit close.
        drop(self.shutdown);
        let _ = self.server.await;
    }
}

fn generate_token() -> io::Result<String> {
    let mut random = [0; TOKEN_BYTES];
    getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn tokens_match(actual: &[u8], expected: &[u8]) -> bool {
    if actual.len() != expected.len() {
        return false;
    }
    // Compare every byte for matching lengths. The optimization barrier prevents
    // replacement of the accumulator with a short-circuiting byte comparison.
    let mut difference = 0;
    for (&actual, &expected) in actual.iter().zip(expected) {
        difference = black_box(difference | (actual ^ expected));
    }
    difference == 0
}

fn inject_live_reload(html: &str, token: &str) -> String {
    let snippet = format!(
        r#"<script>(function(){{var es=new EventSource("/events?token={token}");es.onmessage=function(e){{if(e.data==="reload")location.reload();}};}})();</script>"#
    );
    if html.contains("</body>") {
        html.replacen("</body>", &format!("{snippet}</body>"), 1)
    } else {
        format!("{html}{snippet}")
    }
}

async fn serve(listener: TcpListener, page: SharedPage, token: Arc<str>, mut closed: watch::Receiver<()>) {
    let mut connections = JoinSet::new();
    let mut heartbeat = interval_at(Instant::now() + HEARTBEAT_INTERVAL, HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = closed.changed() => break,
            _ = heartbeat.tick() => page.lock().expect("viewer page lock").send_event(": keepalive\n\n"),
            accepted = listener.accept() => {
                let Ok((socket, _)) = accepted else { break };
                connections.spawn(serve_connection(socket, page.clone(), token.clone(), closed.clone()));
            }
            _ = connections.join_next(), if !connections.is_empty() => {}
        }
    }
    drop(listener);
    while connections.join_next().await.is_some() {}
}

struct Request {
    target: String,
    head_only: bool,
}

async fn read_request(socket: &mut TcpStream) -> io::Result<Request> {
    let mut header = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let count = socket.read(&mut buffer).await?;
        if count == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        header.extend_from_slice(&buffer[..count]);
        if let Some(end) = header.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            return parse_request(&header[..end]);
        }
        if header.len() >= MAX_HEADER_BYTES {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
    }
}

fn parse_request(header: &[u8]) -> io::Result<Request> {
    let first_line = header.split(|byte| *byte == b'\r').next().unwrap_or_default();
    let line = std::str::from_utf8(first_line).map_err(io::Error::other)?;
    let mut fields = line.split_whitespace();
    let method = fields.next().ok_or(io::ErrorKind::InvalidData)?;
    let target = fields.next().ok_or(io::ErrorKind::InvalidData)?.to_owned();
    Ok(Request {
        target,
        head_only: method == "HEAD",
    })
}

fn split_fragment(target: &str) -> &str {
    target.split_once('#').map_or(target, |(path, _)| path)
}

fn query_token(query: &str) -> Option<Vec<u8>> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (decode_query_component(key) == b"token").then(|| decode_query_component(value))
    })
}

fn decode_query_component(component: &str) -> Vec<u8> {
    let mut decoded = Vec::new();
    let mut bytes = component.bytes().peekable();
    while let Some(byte) = bytes.next() {
        match byte {
            b'%' => {
                let mut lookahead = bytes.clone();
                if let Some(decoded_byte) = decode_hex_pair(lookahead.next(), lookahead.next()) {
                    bytes = lookahead;
                    decoded.push(decoded_byte);
                } else {
                    decoded.push(byte);
                }
            }
            b'+' => decoded.push(b' '),
            _ => decoded.push(byte),
        }
    }
    decoded
}

fn decode_hex_pair(high: Option<u8>, low: Option<u8>) -> Option<u8> {
    let high = char::from(high?).to_digit(16)? as u8;
    let low = char::from(low?).to_digit(16)? as u8;
    Some(high * 16 + low)
}

async fn serve_connection(mut socket: TcpStream, page: SharedPage, token: Arc<str>, mut closed: watch::Receiver<()>) {
    let request = tokio::select! {
        _ = closed.changed() => return,
        request = read_request(&mut socket) => match request {
            Ok(request) => request,
            Err(_) => return,
        }
    };
    let target = split_fragment(&request.target);
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let authorized = query_token(query).is_some_and(|actual| tokens_match(&actual, token.as_bytes()));
    if authorized && path == "/events" {
        let _ = stream_events(socket, page, closed).await;
        return;
    }
    let response = page_response(&page, path, authorized, request.head_only);
    tokio::select! {
        _ = closed.changed() => {},
        _ = socket.write_all(&response) => {},
    }
}

fn page_response(page: &SharedPage, path: &str, authorized: bool, head_only: bool) -> Vec<u8> {
    if !authorized {
        return http_response("403 Forbidden", "content-type: text/plain\r\n", "Forbidden", head_only);
    }
    if path != "/" {
        return http_response("404 Not Found", "", "", head_only);
    }
    let html = &page.lock().expect("viewer page lock").html;
    let headers = format!(
        "content-type: text/html; charset=utf-8\r\ncache-control: no-store\r\ncontent-security-policy: {CONTENT_SECURITY_POLICY}\r\n"
    );
    http_response("200 OK", &headers, html, head_only)
}

fn http_response(status: &str, headers: &str, body: &str, head_only: bool) -> Vec<u8> {
    let mut response = format!(
        "HTTP/1.1 {status}\r\n{headers}connection: close\r\ncontent-length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    if !head_only {
        response.extend_from_slice(body.as_bytes());
    }
    response
}

struct Subscription {
    page: SharedPage,
    client: ClientSender,
}

impl Subscription {
    fn register(page: SharedPage) -> (Self, mpsc::UnboundedReceiver<&'static str>) {
        let (client, events) = mpsc::unbounded_channel();
        page.lock().expect("viewer page lock").clients.push(client.clone());
        (Self { page, client }, events)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.page
            .lock()
            .expect("viewer page lock")
            .clients
            .retain(|client| !client.same_channel(&self.client));
    }
}

async fn stream_events(socket: TcpStream, page: SharedPage, mut closed: watch::Receiver<()>) -> io::Result<()> {
    let (_subscription, mut events) = Subscription::register(page);
    let (mut reader, mut writer) = socket.into_split();
    tokio::select! {
        _ = closed.changed() => return Ok(()),
        result = writer.write_all(SSE_HEADERS.as_bytes()) => result?,
    }
    tokio::select! {
        _ = closed.changed() => {},
        result = pump_events(&mut reader, &mut writer, &mut events) => return result,
    }
    // End the chunked body on normal shutdown, but do not hang on a dead client.
    let _ = timeout(CLOSE_DEADLINE, writer.write_all(b"0\r\n\r\n")).await;
    Ok(())
}

async fn pump_events(
    reader: &mut tokio::net::tcp::OwnedReadHalf,
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    events: &mut mpsc::UnboundedReceiver<&'static str>,
) -> io::Result<()> {
    write_chunk(writer, ": connected\n\n").await?;
    let mut buffer = [0; 1024];
    loop {
        tokio::select! {
            read = reader.read(&mut buffer) => {
                if read? == 0 { return Ok(()); }
            }
            event = events.recv() => {
                let Some(event) = event else { return Ok(()) };
                write_chunk(writer, event).await?;
            }
        }
    }
}

async fn write_chunk(writer: &mut (impl AsyncWrite + Unpin), message: &str) -> io::Result<()> {
    writer
        .write_all(format!("{:x}\r\n{message}\r\n", message.len()).as_bytes())
        .await
}

#[cfg(test)]
#[path = "viewer_tests.rs"]
mod tests;
