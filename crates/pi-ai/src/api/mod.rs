pub mod anthropic_messages;
pub mod anthropic_messages_lazy;
pub mod anthropic_sdk;
pub mod azure_openai_responses;
pub mod bedrock_converse_stream;
pub mod bedrock_credentials;
pub mod bedrock_eventstream;
pub mod bedrock_sigv4;
pub mod cloudflare;
pub mod github_copilot_headers;
pub mod google_client;
pub mod google_generative_ai;
pub mod google_shared;
pub mod google_vertex;
pub mod lazy;
pub mod mistral_conversations;
pub(crate) mod openai_codex_diagnostics;
pub mod openai_codex_responses;
pub mod openai_completions;
pub mod openai_prompt_cache;
pub mod openai_responses;
pub mod openai_responses_shared;
pub mod openai_sdk;
pub mod openrouter_images;
pub mod openrouter_images_lazy;
pub mod simple_options;
mod sse_fields;
mod stainless_fetch;
pub mod transform_messages;

use std::ops::Range;

use crate::types::{DoneReason, StopReason};

fn find_sse_separator(buffer: &[u8]) -> Option<Range<usize>> {
    for start in 0..buffer.len().saturating_sub(1) {
        let length = match &buffer[start..] {
            [b'\n', b'\n', ..] | [b'\r', b'\r', ..] => 2,
            [b'\r', b'\n', b'\r', b'\n', ..] => 4,
            _ => continue,
        };
        return Some(start..start + length);
    }
    None
}

/// `done` reason for a successful stop; `error`/`aborted` end through the error path.
pub(crate) fn success_done_reason(stop_reason: StopReason) -> Option<DoneReason> {
    match stop_reason {
        StopReason::Stop => Some(DoneReason::Stop),
        StopReason::Length => Some(DoneReason::Length),
        StopReason::ToolUse => Some(DoneReason::ToolUse),
        StopReason::Error | StopReason::Aborted => None,
    }
}
