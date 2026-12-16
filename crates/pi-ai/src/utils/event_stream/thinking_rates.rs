//! One monotonic clock per thinking block in an assistant stream.

use std::collections::BTreeMap;
use tokio::time::Instant;

use crate::types::{AssistantContent, AssistantMessage, AssistantMessageEvent as Event};

#[derive(Default)]
pub(super) struct BlockTimes {
    starts: BTreeMap<usize, Instant>,
    seconds: BTreeMap<usize, f64>,
}

impl BlockTimes {
    pub(super) fn annotate(&mut self, event: &mut Event) {
        let message = match event {
            Event::ThinkingStart { content_index, partial } => {
                self.starts.insert(*content_index, Instant::now());
                partial
            }
            Event::ThinkingEnd {
                content_index, partial, ..
            } => {
                if let Some(start) = self.starts.remove(content_index) {
                    self.seconds.insert(*content_index, start.elapsed().as_secs_f64());
                }
                partial
            }
            Event::Start { partial }
            | Event::ThinkingDelta { partial, .. }
            | Event::TextStart { partial, .. }
            | Event::TextDelta { partial, .. }
            | Event::TextEnd { partial, .. }
            | Event::ToolCallStart { partial, .. }
            | Event::ToolCallDelta { partial, .. }
            | Event::ToolCallEnd { partial, .. } => partial,
            Event::Done { message, .. } => message,
            Event::Error { error, .. } => error,
        };
        self.apply(message);
    }

    pub(super) fn apply(&self, message: &mut AssistantMessage) {
        let Some(tokens) = message.usage.reasoning.filter(|value| *value > 0.0) else {
            return;
        };
        if self.seconds.is_empty() {
            return;
        }
        let lengths = message.content.iter().filter_map(|part| match part {
            AssistantContent::Thinking(block) => Some(block.thinking.len()),
            _ => None,
        });
        let estimated = lengths.clone().nth(1).is_some();
        let total: usize = lengths.sum();
        if estimated && total == 0 {
            return;
        }
        for (&index, &seconds) in &self.seconds {
            let Some(AssistantContent::Thinking(block)) = message.content.get_mut(index) else {
                continue;
            };
            if seconds == 0.0 {
                continue;
            }
            let share = if estimated {
                block.thinking.len() as f64 / total as f64
            } else {
                1.0
            };
            block.tokens_per_second = Some(tokens * share / seconds);
            block.tokens_per_second_estimated = Some(estimated);
        }
    }
}
