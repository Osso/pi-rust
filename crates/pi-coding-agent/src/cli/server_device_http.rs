//! Loopback HTTP transport for signed device requests: one frame per `POST /device`, answered with its response frame.

use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::Arc;

use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{ALLOW, CONTENT_TYPE, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use pi_js_compat::js_json::{JsObject, JsValue, stringify_lossless};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use super::server_command::{ServerClients, ServerState, SharedClient};
use super::server_command_handlers::dispatch_command;
use super::server_daemon::{create_client, release_protocol_client, wait_for_shutdown};
use super::server_device_frames::{MAX_FRAME_BYTES, verify_device_frame};
use super::server_devices::DeviceAction;

const DEVICE_PATH: &str = "/device";

type DeviceResponse = Response<Full<Bytes>>;

pub(super) async fn serve_devices(
    listener: TcpListener,
    state: Arc<ServerState>,
    clients: ServerClients,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut connections = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown) => break,
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = result {
                    eprintln!("pi server device connection: {error}");
                }
                continue;
            }
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((socket, peer)) => {
                let source_ip = peer.ip().to_canonical();
                connections.spawn(serve_connection(
                    socket,
                    source_ip,
                    Arc::clone(&state),
                    Arc::clone(&clients),
                ));
            }
            Err(error) => {
                eprintln!("pi server device listener: {error}");
                break;
            }
        }
    }
    drop(listener);
    // After an accept failure, open connections still finish their requests until daemon shutdown.
    tokio::select! {
        _ = wait_for_shutdown(&mut shutdown) => {}
        () = async { while connections.join_next().await.is_some() {} } => {}
    }
    connections.shutdown().await;
}

async fn serve_connection(socket: TcpStream, source_ip: IpAddr, state: Arc<ServerState>, clients: ServerClients) {
    let service = service_fn(move |request| {
        let state = Arc::clone(&state);
        let clients = Arc::clone(&clients);
        async move { Ok::<_, Infallible>(answer_request(request, source_ip, state, clients).await) }
    });
    if let Err(error) = http1::Builder::new()
        .serve_connection(TokioIo::new(socket), service)
        .await
    {
        eprintln!("pi server device connection: {error}");
    }
}

async fn answer_request(
    request: Request<Incoming>,
    source_ip: IpAddr,
    state: Arc<ServerState>,
    clients: ServerClients,
) -> DeviceResponse {
    if request.uri().path() != DEVICE_PATH {
        return empty_response(StatusCode::NOT_FOUND);
    }
    if request.method() != Method::POST {
        let mut response = empty_response(StatusCode::METHOD_NOT_ALLOWED);
        response.headers_mut().insert(ALLOW, HeaderValue::from_static("POST"));
        return response;
    }
    let body = match Limited::new(request.into_body(), MAX_FRAME_BYTES).collect().await {
        Ok(body) => body.to_bytes(),
        Err(error) if error.is::<LengthLimitError>() => return empty_response(StatusCode::PAYLOAD_TOO_LARGE),
        Err(error) => {
            eprintln!("pi server device request: {error}");
            return empty_response(StatusCode::BAD_REQUEST);
        }
    };
    let reply = answer_frame(&body, source_ip, &state, &clients).await;
    let mut response = Response::new(Full::new(Bytes::from(stringify_lossless(&reply))));
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

fn empty_response(status: StatusCode) -> DeviceResponse {
    let mut response = Response::new(Full::new(Bytes::new()));
    *response.status_mut() = status;
    response
}

/// Every protocol outcome, including verification and approval failures, is a response frame.
async fn answer_frame(body: &[u8], source_ip: IpAddr, state: &Arc<ServerState>, clients: &ServerClients) -> JsValue {
    let registry = state.devices.as_ref().expect("configured device registry");
    let action = match verify_device_frame(body, pi_js_compat::date::js_now_millis()) {
        Ok(frame) => registry.authorize(frame, source_ip),
        Err(reply) => DeviceAction::Reply(reply),
    };
    match action {
        DeviceAction::Reply(reply) => reply,
        DeviceAction::Dispatch(request) => dispatch_for_response(request, state, clients).await,
    }
}

/// Dispatches like a socket client and waits for the request's response frame.
async fn dispatch_for_response(request: JsObject, state: &Arc<ServerState>, clients: &ServerClients) -> JsValue {
    let (send, mut frames) = mpsc::unbounded_channel();
    let client = RequestClient::new(send, state, clients);
    dispatch_command(request, Arc::clone(&client.client), state);
    loop {
        let frame = frames.recv().await.expect("the request client holds the sender");
        if frame
            .get("type")
            .and_then(JsValue::as_string)
            .is_some_and(|kind| kind == "response")
        {
            return frame;
        }
    }
}

/// A protocol client that lives for one request, so a device never holds subscriptions.
struct RequestClient {
    client: SharedClient,
    state: Arc<ServerState>,
    clients: ServerClients,
}

impl RequestClient {
    fn new(frames: mpsc::UnboundedSender<JsValue>, state: &Arc<ServerState>, clients: &ServerClients) -> Self {
        let send = Arc::new(move |frame| {
            // The receiver only closes once the request is answered or abandoned.
            let _ = frames.send(frame);
        });
        Self {
            client: create_client(send, state, clients),
            state: Arc::clone(state),
            clients: Arc::clone(clients),
        }
    }
}

impl Drop for RequestClient {
    fn drop(&mut self) {
        release_protocol_client(&self.client, &self.state, &self.clients);
    }
}
