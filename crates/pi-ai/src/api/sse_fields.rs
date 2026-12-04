//! Field decoding for complete SSE lines. Each provider handles framing and UTF-8.

pub(super) struct SseEvent {
    pub(super) event: Option<String>,
    pub(super) data: String,
    pub(super) raw: Vec<String>,
}

#[derive(Default)]
pub(super) struct SseState {
    event: Option<String>,
    data: Option<String>,
    raw: Vec<String>,
}

impl SseState {
    pub(super) fn flush(&mut self) -> Option<SseEvent> {
        if self.event.as_deref().is_none_or(str::is_empty) && self.data.is_none() {
            return None;
        }
        Some(SseEvent {
            event: self.event.take(),
            data: self.data.take().unwrap_or_default(),
            raw: std::mem::take(&mut self.raw),
        })
    }

    pub(super) fn decode_line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            return self.flush();
        }
        self.raw.push(line.to_owned());
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => match &mut self.data {
                Some(data) => {
                    data.push('\n');
                    data.push_str(value);
                }
                None => self.data = Some(value.to_owned()),
            },
            _ => {}
        }
        None
    }
}
