//! Client side of the proxy protocol: sends one evaluation request, relays Pi bridge requests and progress, and reads replies until the final result.

use super::*;

impl PyrunSessionClient {
    pub fn new(socket_path: PathBuf, owner: ProcessIdentity, cwd: JsString) -> Self {
        Self {
            cwd,
            owner,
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
        write_pyrun_session_request(&mut writer, &self.cwd, &self.owner, &params).await?;
        read_pyrun_session_replies(reader, writer, on_progress, signal, on_pi_request).await
    }
}

async fn write_pyrun_session_request(
    writer: &mut OwnedWriteHalf,
    cwd: &JsString,
    owner: &ProcessIdentity,
    params: &CanonicalPyrunEvalParams,
) -> Result<(), JsString> {
    let request = js_json::to_value(&json!({"cwd": cwd, "owner": owner, "params": params}))
        .map_err(|error| JsString::from(error.to_string()))?;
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
    let writer = Arc::clone(writer);
    let failure = Arc::clone(failure);
    tokio::spawn(async move {
        let value: Value = match response.await {
            Ok(Some(result)) => json!({"result": result}).into(),
            Ok(None) => Value::Object(Default::default()),
            Err(error) => json!({"error": error.message}).into(),
        };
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
