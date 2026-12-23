//! Client side of the proxy protocol: sends one evaluation request, relays Pi bridge requests and progress, and reads replies until the final result.

use super::*;

impl PyrunSessionClient {
    /// `pi_session_id` is the session that evaluates: a sub-agent's own ID, not its parent's.
    pub fn new(socket_path: PathBuf, owner: ProcessIdentity, cwd: JsString, pi_session_id: JsString) -> Self {
        Self {
            cwd,
            owner,
            pi_session_id,
            socket_path,
        }
    }

    pub async fn evaluate(
        &self,
        params: CanonicalPyrunEvalParams,
        on_progress: Option<crate::bundled_extensions::pyrun::runner::PyrunProgressCallback>,
        signal: Option<AbortSignal>,
        on_pi_request: Option<PiRequestHandler>,
    ) -> Result<CanonicalPyrunEvalResult, JsString> {
        if signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Err("Pyrun evaluation aborted".into());
        }
        let socket_path = pi_js_compat::node_fs::decode_node_path(self.socket_path.as_os_str());
        let socket = tokio::net::UnixStream::connect(&self.socket_path)
            .await
            .map_err(|error| pi_js_compat::node_fs::node_unix_connect_error(&error, &socket_path))?;
        let (reader, mut writer) = socket.into_split();
        let request = json!({
            "cwd": self.cwd, "owner": self.owner, "piSessionId": self.pi_session_id, "params": params
        });
        write_pyrun_session_request(&mut writer, &request).await?;
        read_pyrun_session_replies(reader, writer, on_progress, signal, on_pi_request).await
    }
}

/// Tells the proxy that a Pi session ended: its idle Pythons stop, a busy one stops after its evaluation.
pub async fn release_pyrun_session(target: &PyrunSessionProxyTarget, pi_session_id: &JsString) -> Result<(), JsString> {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};
    let socket = match tokio::net::UnixStream::connect(session_socket_path(target)?).await {
        Ok(socket) => socket,
        // No proxy runs, so there is no Python to stop.
        Err(error) if matches!(error.kind(), NotFound | ConnectionRefused) => return Ok(()),
        Err(error) => return Err(error.to_string().into()),
    };
    let (_reader, mut writer) = socket.into_split();
    write_pyrun_session_request(&mut writer, &json!({RELEASE_FIELD: pi_session_id})).await
}

async fn write_pyrun_session_request(writer: &mut OwnedWriteHalf, request: &serde_json::Value) -> Result<(), JsString> {
    let request = js_json::to_value(request).map_err(|error| JsString::from(error.to_string()))?;
    writer
        .write_all(format!("{}\n", js_json::stringify_lossless(&request)).as_bytes())
        .await
        .map_err(|error| pi_js_compat::node_fs::node_pipe_write_error_record(&error).message)?;
    writer
        .flush()
        .await
        .map_err(|error| pi_js_compat::node_fs::node_pipe_write_error_record(&error).message)
}

pub(super) async fn read_pyrun_session_replies(
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    on_progress: Option<crate::bundled_extensions::pyrun::runner::PyrunProgressCallback>,
    signal: Option<AbortSignal>,
    on_pi_request: Option<PiRequestHandler>,
) -> Result<CanonicalPyrunEvalResult, JsString> {
    let writer = Arc::new(tokio::sync::Mutex::new(writer));
    let failure = Arc::new(Mutex::new(None));
    let read_replies =
        read_pyrun_session_until_final(reader, &writer, on_progress.as_ref(), on_pi_request.as_ref(), &failure);
    let result = if let Some(signal) = signal {
        tokio::select! {
            result = read_replies => result,
            _ = signal.wait() => Err("Pyrun evaluation aborted".into()),
        }
    } else {
        read_replies.await
    };
    if result.is_err() {
        // Pending Pi replies must not keep the socket open on failure, or the
        // proxy never sees the close that cancels the Python evaluation.
        let _closed = writer.lock().await.shutdown().await;
    }
    result
}

async fn read_pyrun_session_until_final(
    reader: OwnedReadHalf,
    writer: &SharedWriter,
    on_progress: Option<&crate::bundled_extensions::pyrun::runner::PyrunProgressCallback>,
    on_pi_request: Option<&PiRequestHandler>,
    failure: &Arc<Mutex<Option<JsString>>>,
) -> Result<CanonicalPyrunEvalResult, JsString> {
    let mut lines = BufReader::new(reader);
    loop {
        if let Some(error) = failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            return Err(error);
        }
        let line = read_pyrun_session_line(&mut lines)
            .await?
            .ok_or_else(|| JsString::from("Pyrun session proxy closed the connection"))?;
        let message: Value =
            js_json::parse_lossless(&line).map_err(pi_js_compat::js_json::JsonParseError::into_message)?;
        if is_final_result(&message) {
            if let Some(error) = failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                return Err(error);
            }
            return js_json::from_value(&message).map_err(|error| JsString::from(error.to_string()));
        }
        dispatch_pyrun_session_reply(message, writer, on_progress, on_pi_request, failure)?;
    }
}

fn dispatch_pyrun_session_reply(
    message: Value,
    writer: &SharedWriter,
    on_progress: Option<&crate::bundled_extensions::pyrun::runner::PyrunProgressCallback>,
    on_pi_request: Option<&PiRequestHandler>,
    failure: &Arc<Mutex<Option<JsString>>>,
) -> Result<(), JsString> {
    let message_type = message
        .get("type")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    if message_type == "proxy_error" {
        let error = message
            .get("error")
            .map(|value| js_json::to_js_string(value).map_err(JsString::from))
            .transpose()?
            .unwrap_or_else(|| "undefined".into());
        return Err(error);
    }
    if message_type == "pi_request" {
        start_pyrun_session_pi_reply(&message, writer, on_pi_request, failure);
        return Ok(());
    }
    if let Some(callback) = on_progress {
        callback(CanonicalPyrunProgressUpdate { raw: message }).map_err(|error| error.message().clone())?;
    }
    Ok(())
}

fn start_pyrun_session_pi_reply(
    message: &Value,
    writer: &SharedWriter,
    on_pi_request: Option<&PiRequestHandler>,
    failure: &Arc<Mutex<Option<JsString>>>,
) {
    let method = message
        .get("method")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let response: crate::core::extensions::types::BoxFuture<'static, Result<Option<Value>, HandlerError>> =
        match on_pi_request {
            Some(handler) => handler(PiRequest { method, params }),
            None => Box::pin(async { Ok(None) }),
        };
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let writer = Arc::clone(writer);
    let failure = Arc::clone(failure);
    tokio::spawn(async move {
        let value = pyrun_pi_response_value(id, response.await);
        if let Err(error) = write_json_line(&writer, &value).await {
            let mut failure = failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            failure.get_or_insert(error);
        }
    });
}

impl crate::bundled_extensions::pyrun::runner::PyrunEvaluationTarget for PyrunSessionClient {
    fn evaluate<'a>(
        &'a self,
        params: CanonicalPyrunEvalParams,
        on_progress: Option<crate::bundled_extensions::pyrun::runner::PyrunProgressCallback>,
        signal: Option<AbortSignal>,
        on_pi_request: Option<PiRequestHandler>,
    ) -> crate::core::extensions::types::BoxFuture<'a, Result<CanonicalPyrunEvalResult, JsString>> {
        Box::pin(PyrunSessionClient::evaluate(
            self,
            params,
            on_progress,
            signal,
            on_pi_request,
        ))
    }
}
