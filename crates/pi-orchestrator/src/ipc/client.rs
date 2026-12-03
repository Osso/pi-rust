//! One request per Unix socket, returning the first newline-delimited response.
use super::protocol::{encode_message, parse_response_line};
use pi_js_compat::{
    js_format,
    js_json::{JsString, JsValue as Value, encode_node_utf8},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

pub async fn send_ipc_request(path: &JsString, request: &Value) -> Result<Value, JsString> {
    let mut socket = UnixStream::connect(encode_node_utf8(path))
        .await
        .map_err(|error| pi_js_compat::node_fs::node_unix_connect_error(&error, path))?;
    socket
        .write_all(encode_node_utf8(&encode_message(request)).as_bytes())
        .await
        .map_err(|error| pi_js_compat::node_fs::node_pipe_write_error_record(&error).message)?;
    let read_error = |error| pi_js_compat::node_fs::node_stream_error_record(&error, "read").message;
    let mut reader = BufReader::new(socket);
    let mut buffer = Vec::new();
    reader.read_until(b'\n', &mut buffer).await.map_err(read_error)?;
    if buffer.ends_with(b"\n") {
        let decoded = String::from_utf8_lossy(&buffer);
        let line = pi_js_compat::string::js_trim(&decoded);
        if !line.is_empty() {
            return parse_response_line(&JsString::from(line));
        }
        // The frozen client never advances past a blank first line. Discard later data until EOF or error.
        tokio::io::copy(&mut reader, &mut tokio::io::sink())
            .await
            .map_err(read_error)?;
    }
    Err(js_format!(
        "Orchestrator socket closed before a response was received: {}",
        path
    ))
}
