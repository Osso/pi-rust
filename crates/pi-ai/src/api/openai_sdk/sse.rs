//! SSE decoding for SDK responses: line framing, event parsing, parse diagnostics and the JSON event stream.

use super::*;

/// Decoded SSE events plus the SDK error mapping.
pub struct SseJsonStream {
    body: Option<Box<dyn HttpBody>>,
    buffer: Vec<u8>,
    frame_start: usize,
    eof: bool,
    finished: bool,
    saw_done_marker: bool,
    signal: Option<AbortSignal>,
    headers: BTreeMap<String, String>,
    pending: VecDeque<SseEvent>,
    decoder: SdkLineDecoder,
}

impl SseJsonStream {
    pub(super) fn new(
        body: Option<Box<dyn HttpBody>>,
        signal: Option<AbortSignal>,
        headers: Vec<(String, String)>,
    ) -> Self {
        Self {
            body,
            buffer: Vec::new(),
            frame_start: 0,
            eof: false,
            finished: false,
            saw_done_marker: false,
            signal,
            headers: headers.into_iter().collect(),
            pending: VecDeque::new(),
            decoder: SdkLineDecoder::default(),
        }
    }

    pub async fn next_event(&mut self) -> Result<Option<JsValue>, SdkError> {
        if self.finished {
            return Ok(None);
        }
        let result = self.read_event().await;
        if !matches!(result, Ok(Some(_))) {
            self.finished = true;
            self.body = None;
        }
        result
    }

    async fn read_event(&mut self) -> Result<Option<JsValue>, SdkError> {
        loop {
            if self.pending.is_empty() {
                self.fill_events().await?;
            }
            let Some(event) = self.pending.pop_front() else {
                return Ok(None);
            };
            if self.saw_done_marker || event.data.starts_with("[DONE]") {
                self.saw_done_marker = true;
                continue;
            }
            return self.parse_event(event).map(Some);
        }
    }

    fn parse_event(&self, event: SseEvent) -> Result<JsValue, SdkError> {
        let value = match pi_js_compat::js_json::parse_lossless(&event.data) {
            Ok(value) => value,
            Err(error) => {
                write_sse_parse_diagnostics(&event)?;
                return Err(SdkError::Message(error.into_message()));
            }
        };
        if let Some(event) = event.event.filter(|event| event.starts_with("thread.")) {
            return Ok(pi_js_compat::js_json!({"event":event,"data":value}));
        }
        if let Some(error) = value.get("error").filter(|error| is_truthy_ingress(error)) {
            let message = make_api_error_message(None, Some(error), None);
            let mut headers = ProviderErrorHeaders::new();
            for (name, value) in &self.headers {
                headers.insert(name, value);
            }
            return Err(SdkError::Provider(Box::new(ProviderError {
                message,
                status: None,
                headers,
                body: is_plain_non_empty_object(error).then(|| pi_js_compat::js_json::stringify_lossless(error).into()),
                inner_error: Some(Box::new(error.clone())),
            })));
        }
        Ok(value)
    }

    async fn fill_events(&mut self) -> Result<(), SdkError> {
        if self.body.is_none() {
            return Err(missing_body_error());
        }
        let mut search_from = self.frame_start;
        loop {
            if self.decode_next_frame(&mut search_from) {
                if !self.pending.is_empty() {
                    return Ok(());
                }
                continue;
            }
            // Only move the partial frame once all complete segments in this read are consumed.
            self.buffer.drain(..self.frame_start);
            self.frame_start = 0;
            if self.eof {
                self.decoder.decode_segment(&self.buffer, true, &mut self.pending);
                self.buffer.clear();
                return Ok(());
            }
            // A split CRLF CRLF can begin up to three bytes before the next read.
            search_from = self.buffer.len().saturating_sub(3);
            if self.signal.as_ref().is_some_and(AbortSignal::aborted) {
                self.eof = true;
                continue;
            }
            if self.read_chunk().await? {
                return Ok(());
            }
        }
    }

    /// Decodes the next complete frame at or after `search_from`; false when none is buffered.
    fn decode_next_frame(&mut self, search_from: &mut usize) -> bool {
        let Some(separator) = find_sse_separator(&self.buffer[*search_from..]) else {
            return false;
        };
        let end = *search_from + separator.end;
        self.decoder
            .decode_segment(&self.buffer[self.frame_start..end], false, &mut self.pending);
        self.frame_start = end;
        *search_from = end;
        true
    }

    /// Appends the next body chunk; true when an abort ended the stream and reading must stop.
    async fn read_chunk(&mut self) -> Result<bool, SdkError> {
        let Some(body) = self.body.as_mut() else {
            return Err(missing_body_error());
        };
        match body.next_chunk().await {
            Some(Ok(chunk)) => self.buffer.extend_from_slice(&chunk),
            Some(Err(error))
                if stainless_fetch::is_stream_abort(&error)
                    || self.signal.as_ref().is_some_and(AbortSignal::aborted) =>
            {
                self.buffer.clear();
                self.decoder.pending_cr = false;
                self.eof = true;
                return Ok(true);
            }
            Some(Err(error)) => return Err(SdkError::Message(error.message)),
            None => self.eof = true,
        }
        Ok(false)
    }
}

#[derive(Default)]
struct SdkLineDecoder {
    fields: SseState,
    pending_cr: bool,
}

impl SdkLineDecoder {
    fn decode_segment(&mut self, mut bytes: &[u8], at_eof: bool, events: &mut VecDeque<SseEvent>) {
        if self.pending_cr {
            events.extend(self.fields.decode_line(""));
            bytes = bytes.strip_prefix(b"\n").unwrap_or(bytes);
        }
        // A non-final segment ends in a complete separator. For CR CR, the
        // second CR is a blank line whose possible LF lies in the next segment.
        self.pending_cr = !at_eof && bytes.ends_with(b"\r\r");
        if self.pending_cr {
            bytes = &bytes[..bytes.len() - 1];
        }
        while !bytes.is_empty() {
            let (line, rest) = split_sse_line(bytes);
            let line = String::from_utf8_lossy(line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line));
            events.extend(self.fields.decode_line(&line));
            bytes = rest;
        }
    }
}

fn split_sse_line(bytes: &[u8]) -> (&[u8], &[u8]) {
    let Some(end) = bytes.iter().position(|byte| matches!(byte, b'\r' | b'\n')) else {
        return (bytes, &[]);
    };
    let (line, ending) = bytes.split_at(end);
    let delimiter_len = if ending.starts_with(b"\r\n") { 2 } else { 1 };
    (line, &ending[delimiter_len..])
}

fn write_sse_parse_diagnostics(event: &SseEvent) -> Result<(), SdkError> {
    use std::io::Write;
    let raw = pi_js_compat::js_json!(event.raw);
    let raw = pi_js_compat::node_fs::inspect_console_value(&raw);
    let message = pi_js_compat::js_format!(
        "Could not parse message into JSON: {}\nFrom chunk: {}\n",
        event.data,
        raw
    );
    std::io::stderr()
        .lock()
        .write_all(&pi_js_compat::js_json::encode_node_utf8(&message).into_bytes())
        .map_err(|error| SdkError::Message(error.to_string().into()))
}

fn missing_body_error() -> SdkError {
    SdkError::Message("Attempted to iterate over a response with no body".into())
}
