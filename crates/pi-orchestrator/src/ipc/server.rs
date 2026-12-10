//! Unix JSONL server with the approved post-pin coalesced-frame drain fix.
use super::protocol::{encode_message_utf8, error_response, parse_request_line, parse_rpc_client_message};
use pi_ai::request::BoxFuture;
use pi_js_compat::js_json as json;
use pi_js_compat::node_fs::exists_sync;
use pi_js_compat::{
    js_format,
    js_json::{JsString, JsValue as Value, encode_node_utf8},
};
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{mpsc, oneshot},
    task::{JoinHandle, JoinSet},
};

pub type OnMessage = Arc<dyn Fn(Value) + Send + Sync>;
pub trait RpcStream: Send + Sync {
    fn handle_request(&self, request: Value) -> BoxFuture<'_, Result<(), JsString>>;
    fn close(&self);
}
pub trait IpcRequestHandler: Send + Sync {
    fn handle(&self, request: Value) -> BoxFuture<'_, Result<Value, JsString>>;
    fn open_rpc_stream(&self, instance_id: &JsString, on_message: OnMessage) -> Option<Arc<dyn RpcStream>>;
}

pub struct IpcServer {
    task: JoinHandle<()>,
    stop: Option<oneshot::Sender<()>>,
}
impl IpcServer {
    pub async fn close(mut self) {
        self.stop_accepting();
        if let Err(error) = (&mut self.task).await {
            eprintln!("IPC server close: {error}");
        }
    }
    fn stop_accepting(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}
impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop_accepting();
    }
}

pub async fn start_ipc_server(path: &JsString, handler: Arc<dyn IpcRequestHandler>) -> Result<IpcServer, JsString> {
    remove_stale_socket(path).await?;
    let listener = UnixListener::bind(encode_node_utf8(path))
        .map_err(|error| pi_js_compat::node_fs::node_unix_listen_error(&error, path))?;
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(accept_connections(listener, handler, stopped, path.to_owned()));
    Ok(IpcServer { task, stop: Some(stop) })
}

/// Serves clients until stopped or accept fails, then removes the socket file.
async fn accept_connections(
    listener: UnixListener,
    handler: Arc<dyn IpcRequestHandler>,
    mut stopped: oneshot::Receiver<()>,
    path: JsString,
) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => break,
            result = listener.accept() => match result {
                Ok((socket, _)) => spawn_client_connection(&mut clients, socket, handler.clone()),
                Err(error) => { eprintln!("IPC accept: {error}"); break; }
            },
            _ = clients.join_next(), if !clients.is_empty() => {}
        }
    }
    drop(listener);
    if let Err(error) = crate::storage::remove_if_exists(&path) {
        eprintln!("IPC socket close: {}", encode_node_utf8(&error));
    }
    // Node Server.close stops accepts but leaves established streams alive.
    clients.detach_all();
}

fn spawn_client_connection(clients: &mut JoinSet<()>, socket: UnixStream, handler: Arc<dyn IpcRequestHandler>) {
    clients.spawn(async move {
        if let Err(error) = serve_connection(socket, handler).await {
            eprintln!("IPC connection: {}", encode_node_utf8(&error));
        }
    });
}

async fn remove_stale_socket(path: &JsString) -> Result<(), JsString> {
    if !exists_sync(path) {
        return Ok(());
    }
    match UnixStream::connect(encode_node_utf8(path)).await {
        Ok(_) => Err(js_format!("orchestrator is already running: {}", path)),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionReset
            ) =>
        {
            std::fs::remove_file(encode_node_utf8(path))
                .map_err(|error| pi_js_compat::node_fs::node_fs_error(&error, "unlink", path))
        }
        Err(error) => Err(pi_js_compat::node_fs::node_unix_connect_error(&error, path)),
    }
}

#[derive(Default)]
struct RequestFrames {
    bytes: Vec<u8>,
    start: usize,
    scanned: usize,
}

impl RequestFrames {
    fn append(&mut self, chunk: &[u8]) {
        if self.start != 0 {
            self.bytes.drain(..self.start);
            self.scanned -= self.start;
            self.start = 0;
        }
        self.bytes.extend_from_slice(chunk);
    }

    fn next(&mut self) -> Option<JsString> {
        while let Some(offset) = self.bytes[self.scanned..].iter().position(|&byte| byte == b'\n') {
            let end = self.scanned + offset;
            let decoded = String::from_utf8_lossy(&self.bytes[self.start..end]);
            let line = pi_js_compat::string::js_trim(&decoded);
            self.start = end + 1;
            self.scanned = self.start;
            if !line.is_empty() {
                return Some(JsString::from(line));
            }
        }
        self.scanned = self.bytes.len();
        None
    }
}

async fn serve_connection(mut socket: UnixStream, handler: Arc<dyn IpcRequestHandler>) -> Result<(), JsString> {
    let mut buffer = RequestFrames::default();
    let mut chunk = [0; 8192];
    loop {
        let count = socket
            .read(&mut chunk)
            .await
            .map_err(|e| JsString::from(e.to_string()))?;
        if count == 0 {
            return Ok(());
        }
        buffer.append(&chunk[..count]);
        let Some(line) = buffer.next() else {
            continue;
        };
        let request = match parse_request_line(&line) {
            Ok(request) => request,
            Err(error) => return send_and_end(socket, error_response(error)).await,
        };
        let response = handler.handle(request.clone()).await.unwrap_or_else(error_response);
        if request["type"] != json!("rpc_stream")
            || response["ok"] != json!(true)
            || response["type"] != json!("rpc_ready")
            || !response["instance"].is_object()
        {
            return send_and_end(socket, response).await;
        }
        return serve_rpc_stream(socket, handler, request, response, buffer).await;
    }
}

async fn write_message(socket: &mut UnixStream, message: &Value) -> Result<(), JsString> {
    socket
        .write_all(encode_message_utf8(message).as_bytes())
        .await
        .map_err(|error| JsString::from(error.to_string()))
}

async fn send_and_end(mut socket: UnixStream, response: Value) -> Result<(), JsString> {
    write_message(&mut socket, &response).await?;
    socket
        .shutdown()
        .await
        .map_err(|error| JsString::from(error.to_string()))
}

struct CloseStream(Arc<dyn RpcStream>);
impl Drop for CloseStream {
    fn drop(&mut self) {
        self.0.close();
    }
}

async fn serve_rpc_stream(
    mut socket: UnixStream,
    handler: Arc<dyn IpcRequestHandler>,
    request: Value,
    response: Value,
    mut buffer: RequestFrames,
) -> Result<(), JsString> {
    let (responses, mut receiver) = mpsc::unbounded_channel();
    let responses_for_requests = responses.clone();
    let on_message = Arc::new(move |message| {
        let _ = responses.send(message);
    });
    let id = request["instanceId"]
        .as_string()
        .ok_or("rpc_stream instanceId missing")?;
    let Some(stream) = handler.open_rpc_stream(id, on_message) else {
        return send_and_end(socket, error_response(js_format!("Unknown instance: {}", id))).await;
    };
    let _close = CloseStream(stream.clone());
    let (requests, queued) = mpsc::unbounded_channel();
    write_message(&mut socket, &response).await?;
    // The accepted request queue outlives the socket.
    queue_stream_requests(stream.clone(), queued, responses_for_requests.clone());
    route_complete_requests(&mut socket, &mut buffer, &requests, &stream, &responses_for_requests).await?;
    pump_stream_socket(
        &mut socket,
        &mut buffer,
        &requests,
        &stream,
        &responses_for_requests,
        &mut receiver,
    )
    .await
}

fn queue_stream_requests(
    stream: Arc<dyn RpcStream>,
    mut queued: mpsc::UnboundedReceiver<Value>,
    responses: mpsc::UnboundedSender<Value>,
) {
    tokio::spawn(async move {
        while let Some(request) = queued.recv().await {
            if let Err(error) = stream.handle_request(request).await {
                let _ = responses.send(error_response(error));
            }
        }
    });
}

fn spawn_ui_response(stream: Arc<dyn RpcStream>, request: Value, responses: mpsc::UnboundedSender<Value>) {
    tokio::spawn(async move {
        if let Err(error) = stream.handle_request(request).await {
            let _ = responses.send(error_response(error));
        }
    });
}

async fn route_complete_requests(
    socket: &mut UnixStream,
    buffer: &mut RequestFrames,
    requests: &mpsc::UnboundedSender<Value>,
    stream: &Arc<dyn RpcStream>,
    responses: &mpsc::UnboundedSender<Value>,
) -> Result<(), JsString> {
    while let Some(line) = buffer.next() {
        let request = match parse_rpc_client_message(&line) {
            Ok(request) => request,
            Err(error) => {
                write_message(socket, &error_response(error)).await?;
                continue;
            }
        };
        if request["type"] == json!("extension_ui_response") {
            spawn_ui_response(stream.clone(), request, responses.clone());
        } else {
            requests
                .send(request)
                .map_err(|error| JsString::from(error.to_string()))?;
        }
    }
    Ok(())
}

async fn pump_stream_socket(
    socket: &mut UnixStream,
    buffer: &mut RequestFrames,
    requests: &mpsc::UnboundedSender<Value>,
    stream: &Arc<dyn RpcStream>,
    responses: &mpsc::UnboundedSender<Value>,
    receiver: &mut mpsc::UnboundedReceiver<Value>,
) -> Result<(), JsString> {
    let mut chunk = [0; 8192];
    loop {
        tokio::select! {
            Some(message) = receiver.recv() => {
                write_message(socket, &message).await?;
            },
            result = socket.read(&mut chunk) => {
                let count = result.map_err(|e| JsString::from(e.to_string()))?;
                if count == 0 { return Ok(()); }
                buffer.append(&chunk[..count]);
                route_complete_requests(socket, buffer, requests, stream, responses).await?;
            }
        }
    }
}
