use pi_agent_core::agent::AgentMessage;
use pi_js_compat::{
    js_json::encode_node_utf8,
    number::{to_fixed, to_locale_string},
};
use std::collections::HashMap;

const OVERHEAD_FLOOR_MS: i64 = 500;

#[derive(Clone, Copy)]
pub(super) struct Span {
    pub start: i64,
    pub end: i64,
}

impl Span {
    fn duration(self) -> i64 {
        self.end - self.start
    }
}

#[derive(Default)]
pub(super) struct Request {
    pub start: i64,
    pub first_token: Option<i64>,
    pub tokens: f64,
}

#[derive(Default)]
pub(super) struct Loop {
    pub start: Option<i64>,
    pub pending: Option<Request>,
    requests: Vec<Span>,
    request_tokens: f64,
    first_token_delays: Vec<i64>,
    pub tool_starts: HashMap<String, i64>,
    pub tools: Vec<Span>,
}

impl Loop {
    pub fn started(start: i64) -> Self {
        Self {
            start: Some(start),
            ..Self::default()
        }
    }

    pub fn finish_request(&mut self, now: &super::Clock) {
        let Some(request) = self.pending.take() else { return };
        self.requests.push(Span {
            start: request.start,
            end: now(),
        });
        self.request_tokens += request.tokens;
        if let Some(first) = request.first_token {
            self.first_token_delays.push(first - request.start);
        }
    }

    fn throughput(&self) -> String {
        let duration: i64 = self.requests.iter().map(|span| span.duration()).sum();
        if duration <= 0 || self.request_tokens <= 0.0 {
            return "TPS n/a".into();
        }
        let rate = self.request_tokens / (duration as f64 / 1000.0);
        format!(
            "TPS {} tok/s ({} tok in {} of requests)",
            to_fixed(rate, 1),
            grouped(self.request_tokens),
            seconds(duration as f64)
        )
    }

    pub fn format_stats(&self, elapsed: i64, usage: &Totals) -> String {
        let tool_ms = union_ms(&self.tools, &[]);
        let other_ms = elapsed - union_ms(&self.requests, &self.tools);
        let mut parts = vec![self.throughput()];
        if let Some(ttft) = format_ttft(&self.first_token_delays) {
            parts.push(ttft);
        }
        if tool_ms > 0 {
            parts.push(format!("tools {}", seconds(tool_ms as f64)));
        }
        if other_ms >= OVERHEAD_FLOOR_MS {
            parts.push(format!("other {}", seconds(other_ms as f64)));
        }
        parts.push(format!("{} req", self.requests.len()));
        parts.push(format!(
            "out {}, in {}, total {}",
            grouped(usage.output),
            grouped(usage.input),
            grouped(usage.total)
        ));
        parts.push(format!("loop {}", seconds(elapsed as f64)));
        parts.join(" · ")
    }
}

fn union_ms(first: &[Span], second: &[Span]) -> i64 {
    let mut spans: Vec<_> = first
        .iter()
        .chain(second)
        .filter(|span| span.end > span.start)
        .collect();
    spans.sort_unstable_by_key(|span| span.start);
    let mut covered = 0;
    let mut end = i64::MIN;
    for span in spans {
        let uncovered_start = span.start.max(end);
        if span.end > uncovered_start {
            covered += span.end - uncovered_start;
        }
        end = end.max(span.end);
    }
    covered
}

fn format_ttft(delays: &[i64]) -> Option<String> {
    let mut sorted = delays.to_vec();
    sorted.sort_unstable();
    let max = *sorted.last()?;
    let mid = sorted.len() / 2;
    let median = if sorted.len().is_multiple_of(2) {
        (sorted[mid - 1] + sorted[mid]) as f64 / 2.0
    } else {
        sorted[mid] as f64
    };
    Some(format!("TTFT p50 {} max {}", seconds(median), seconds(max as f64)))
}

fn seconds(ms: f64) -> String {
    format!("{}s", to_fixed(ms / 1000.0, 1))
}
fn grouped(tokens: f64) -> String {
    encode_node_utf8(&to_locale_string(tokens))
}

// `usage.field || 0` also maps NaN to zero.
pub(super) fn token_count(value: f64) -> f64 {
    if value.is_nan() { 0.0 } else { value }
}

#[derive(Default)]
pub(super) struct Totals {
    input: f64,
    pub output: f64,
    total: f64,
}

impl Totals {
    pub fn from_messages(messages: &[AgentMessage]) -> Self {
        let mut sum = Self::default();
        for assistant in messages.iter().filter_map(AgentMessage::as_assistant) {
            sum.input += token_count(assistant.usage.input);
            sum.output += token_count(assistant.usage.output);
            sum.total += token_count(assistant.usage.total_tokens);
        }
        sum
    }
}
