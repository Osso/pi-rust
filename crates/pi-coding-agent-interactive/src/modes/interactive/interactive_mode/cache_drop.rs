//! Prompt-cache drop warning derived from adjacent assistant turns.

use super::*;

const MIN_PARTIAL_DROP: f64 = 4096.0;

/// Tracks the previous successful assistant turn and compaction boundary for cache-drop warnings.
#[derive(Default)]
pub(super) struct CacheDropTracker {
    previous: Option<AssistantMessage>,
    compaction_timestamp_ms: Option<f64>,
}

impl CacheDropTracker {
    pub(super) fn begin_compaction(&mut self, timestamp_ms: Option<f64>) {
        self.previous = None;
        self.compaction_timestamp_ms = timestamp_ms;
    }

    /// Return the warning for the current assistant turn and advance the previous-turn anchor.
    pub(super) fn observe(&mut self, assistant: &AssistantMessage) -> Option<JsString> {
        if let Some(compaction_ms) = self.compaction_timestamp_ms
            && assistant.timestamp <= compaction_ms
        {
            return None;
        }
        let warning = self
            .previous
            .as_ref()
            .and_then(|previous| cache_drop_warning(previous, assistant));
        if is_successful_assistant(assistant) {
            self.previous = Some(assistant.clone());
        }
        warning
    }

    pub(super) fn observe_entries(&mut self, entries: &[SessionEntry]) {
        for entry in entries {
            if matches!(entry.known().as_deref(), Some(KnownSessionEntry::Compaction(_))) {
                self.begin_compaction(session_entry_timestamp_ms(entry));
                continue;
            }
            for message in crate::core::session_manager::session_entry_to_context_messages(entry) {
                if let AgentMessage::Assistant(assistant) = message {
                    let _ = self.observe(&assistant);
                }
            }
        }
    }
}

pub(super) fn session_entry_timestamp_ms(entry: &SessionEntry) -> Option<f64> {
    let timestamp = entry.timestamp()?.to_utf8().ok()?;
    pi_js_compat::date::date_parse_millis(&timestamp).map(|millis| millis as f64)
}

fn is_successful_assistant(assistant: &AssistantMessage) -> bool {
    !matches!(
        assistant.stop_reason,
        pi_ai::types::StopReason::Aborted | pi_ai::types::StopReason::Error
    )
}

fn cache_drop_warning(previous: &AssistantMessage, current: &AssistantMessage) -> Option<JsString> {
    if !is_successful_assistant(current) {
        return None;
    }
    let previous_read = previous.usage.cache_read;
    let current_read = current.usage.cache_read;
    if previous_read <= 0.0 || current_read >= previous_read {
        return None;
    }
    let drop = previous_read - current_read;
    let large_partial_drop = drop >= MIN_PARTIAL_DROP && current_read <= previous_read / 2.0;
    if current_read != 0.0 && !large_partial_drop {
        return None;
    }
    let reason = match (
        previous.upstream_provider.as_deref(),
        current.upstream_provider.as_deref(),
    ) {
        (Some(previous_host), Some(current_host))
            if !previous_host.is_empty() && !current_host.is_empty() && previous_host != current_host =>
        {
            Some(format!("host changed: {previous_host} → {current_host}"))
        }
        _ => None,
    };
    let reason_suffix = reason.map_or_else(String::new, |reason| format!(" ({reason})"));
    Some(
        format!(
            "Warning: Prompt cache reuse dropped from {} to {} tokens{reason_suffix}.",
            format_token_count(previous_read),
            format_token_count(current_read)
        )
        .into(),
    )
}

fn format_token_count(tokens: f64) -> String {
    if tokens < 1000.0 {
        return pi_js_compat::number::js_number_to_string(tokens);
    }
    let thousands = tokens / 1000.0;
    if thousands.fract() == 0.0 {
        format!("{}k", pi_js_compat::number::js_number_to_string(thousands))
    } else {
        format!("{}k", pi_js_compat::number::to_fixed(thousands, 1))
    }
}
