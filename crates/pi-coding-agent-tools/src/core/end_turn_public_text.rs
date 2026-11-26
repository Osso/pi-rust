//! Current-turn public assistant text checks from `core/end-turn-public-text.ts`.

use pi_agent_core::AgentMessage;

use crate::core::assistant_narration::get_assistant_content_text;
use crate::core::session_manager::{KnownSessionEntry, SessionEntry};

/// Return messages after the latest user-role prompt, or `None` when no prompt exists.
pub fn find_messages_after_latest_user_prompt(branch: &[SessionEntry]) -> Option<Vec<AgentMessage>> {
    let prompt_index = branch.iter().rposition(|entry| {
        matches!(entry.known().as_deref(), Some(KnownSessionEntry::Message(message)) if message.message.role() == "user")
    })?;
    Some(
        branch[prompt_index + 1..]
            .iter()
            .filter_map(|entry| match entry.known().as_deref() {
                Some(KnownSessionEntry::Message(message)) => Some(message.message.as_ref().clone()),
                _ => None,
            })
            .collect(),
    )
}

/// Check whether the ordered messages contain nonblank public assistant text.
pub fn has_public_assistant_text<'a>(messages: impl IntoIterator<Item = &'a AgentMessage>) -> bool {
    messages.into_iter().any(|message| {
        let AgentMessage::Assistant(assistant) = message else {
            return false;
        };
        assistant
            .content
            .iter()
            .filter_map(get_assistant_content_text)
            .any(|text| !text.trim().is_empty())
    })
}
