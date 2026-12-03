//! LF frames for rpc-stream stdin and worker stdout. Only clean EOF ends a partial frame.
use pi_js_compat::{js_json::JsString, string::js_trim};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

pub(crate) struct RpcLines<R> {
    stream: BufReader<R>,
    bytes: Vec<u8>,
}

impl<R: AsyncRead + Unpin> RpcLines<R> {
    pub(crate) fn new(stream: R) -> Self {
        Self {
            stream: BufReader::new(stream),
            bytes: Vec::new(),
        }
    }

    pub(crate) async fn next(&mut self) -> Result<Option<JsString>, JsString> {
        loop {
            // Keep partial bytes across select! cancellation and split UTF-8 reads.
            self.stream
                .read_until(b'\n', &mut self.bytes)
                .await
                .map_err(|error| pi_js_compat::node_fs::node_stream_error_record(&error, "read").message)?;
            if self.bytes.is_empty() {
                return Ok(None);
            }
            let text = String::from_utf8_lossy(&self.bytes);
            let line = js_trim(&text);
            let record = (!line.is_empty()).then(|| JsString::from(line));
            self.bytes.clear();
            if record.is_some() {
                return Ok(record);
            }
        }
    }
}
