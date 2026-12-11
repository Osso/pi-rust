//! Tree navigation away from an unanswered coordination notice (QA r139 F1).
//!
//! A notice (job or mailbox message) starts its own turn. When the user navigates the tree while
//! that turn runs, the caller aborts it, and the notice stays only on the abandoned branch. The
//! navigation then delivers the same notice again as a new turn on the new leaf.
use super::*;

impl AgentSession {
    /// The notice whose turn ended at `leaf_id` with an aborted, empty reply.
    pub(super) fn find_unanswered_notice(&self, leaf_id: Option<&JsString>) -> Option<(JsString, UserMessage)> {
        let branch = lock(&self.inner.session_manager).get_branch(Some(leaf_id?));
        let mut messages = branch.iter().rev().filter_map(SessionEntry::as_message);
        let reply = messages.next()?;
        if !matches!(reply.message.as_ref(), AgentMessage::Assistant(reply) if is_empty_abort(reply)) {
            return None;
        }
        let notice = messages.next()?;
        let AgentMessage::User(user) = notice.message.as_ref() else {
            return None;
        };
        crate::core::coordination_visibility::is_coordination_message(&notice.message)
            .then(|| (notice.id.clone(), user.clone()))
    }

    /// Starts a turn for `notice` on the current leaf unless the leaf's path already holds it.
    pub(super) fn redeliver_notice(&self, notice_id: &JsString, notice: UserMessage) {
        let on_new_path = lock(&self.inner.session_manager)
            .get_branch(None)
            .iter()
            .any(|entry| entry.id() == Some(notice_id));
        if on_new_path {
            return;
        }
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let images = notice_images(&notice.content);
            let options = PromptOptions {
                expand_prompt_templates: Some(false),
                source: notice.input_source,
                images: (!images.is_empty()).then_some(images),
                streaming_behavior: Some(StreamingBehavior::FollowUp),
                ..Default::default()
            };
            let text = user_message_text(&notice.content);
            if let Err(error) = (AgentSession { inner }).prompt(text, options).await {
                eprintln!("Failed to deliver the coordination notice after tree navigation: {error}");
            }
        });
    }
}

/// The model produced nothing before the abort.
fn is_empty_abort(reply: &AssistantMessage) -> bool {
    reply.stop_reason == StopReason::Aborted
        && reply
            .content
            .iter()
            .all(|block| matches!(block, AssistantContent::Text(text) if text.text.trim().is_empty()))
}

fn notice_images(content: &UserContent) -> Vec<ImageContent> {
    match content {
        UserContent::Text(_) => Vec::new(),
        UserContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                TextOrImageContent::Image(image) => Some(image.clone()),
                TextOrImageContent::Text(_) => None,
            })
            .collect(),
    }
}
