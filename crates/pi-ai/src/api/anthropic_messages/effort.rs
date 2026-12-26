//! Effort changes within a conversation, sent as messages so that the cached prefix stays valid.

use super::*;

pub(super) const PER_MESSAGE_EFFORT_BETA: &str = "mid-conversation-output-config-2026-07-01";

/// Rebuilds the effort changes of a conversation from the effort that each reply recorded, so a
/// change keeps its position in every later request, also after a restart.
#[derive(Default)]
pub(super) struct EffortHistory {
    /// The top-level value of the request: the effort of the oldest reply in the context.
    pub(super) top_level: Option<AnthropicEffort>,
    in_effect: Option<AnthropicEffort>,
    /// Index of the first user input after the newest reply. A new effort starts only there.
    turn_start: Option<usize>,
}

impl EffortHistory {
    pub(super) fn note_user_input(&mut self, index: usize) {
        self.turn_start.get_or_insert(index);
    }

    /// Call before the reply is added to `params`.
    pub(super) fn note_reply(&mut self, params: &mut Vec<JsValue>, recorded: Option<&AnthropicEffort>) {
        if let Some(effort) = recorded {
            self.apply(params, effort);
        }
        self.turn_start = None;
    }

    /// Applies `effort` to the newest user input. Without new input the earlier effort stays.
    pub(super) fn apply(&mut self, params: &mut Vec<JsValue>, effort: &AnthropicEffort) {
        if self.in_effect.is_none() {
            self.top_level = Some(effort.clone());
            self.in_effect = Some(effort.clone());
        } else if self.in_effect.as_ref() != Some(effort)
            && let Some(index) = self.turn_start
        {
            params.insert(index, effort_message(effort));
            self.in_effect = Some(effort.clone());
        }
    }
}

fn effort_message(effort: &AnthropicEffort) -> JsValue {
    let mut message = JsObject::new();
    message.insert("role".into(), JsValue::String("system".into()));
    message.insert("content".into(), JsValue::Array(Vec::new()));
    message.insert("output_config".into(), output_config(effort));
    JsValue::Object(message)
}

pub(super) fn output_config(effort: &AnthropicEffort) -> JsValue {
    let mut config = JsObject::new();
    config.insert("effort".into(), JsValue::String(effort.clone()));
    JsValue::Object(config)
}

fn message_efforts(params: &JsValue) -> impl DoubleEndedIterator<Item = &AnthropicEffort> {
    let messages = params["messages"].as_array().map_or(&[][..], Vec::as_slice);
    messages
        .iter()
        .filter_map(|message| message["output_config"]["effort"].as_string())
}

pub(super) fn changes_effort(params: &JsValue) -> bool {
    message_efforts(params).next().is_some()
}

/// The effort that applies to the reply of a request.
pub(super) fn effort_in_effect(params: &JsValue) -> Option<AnthropicEffort> {
    message_efforts(params)
        .next_back()
        .or_else(|| params["output_config"]["effort"].as_string())
        .cloned()
}
