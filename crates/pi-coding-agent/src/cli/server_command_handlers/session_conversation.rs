//! `get_session_conversation`: a read-only, paged public transcript of a listed session.

use pi_agent_core::agent::types::AgentMessage;
use pi_ai::types::{AssistantContent, AssistantMessage, InputSource};

use super::session_branch::fork_entry_text;
use super::*;
use crate::core::parse_skill_block;
use crate::core::session_manager::{SessionEntry, SessionManager};

const PAGE_SIZE: usize = 50;

/// One public message; `entry_id` is the paging cursor.
struct ConversationMessage {
    entry_id: JsString,
    role: &'static str,
    text: JsString,
}

pub(super) fn handle_get_session_conversation(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some((session_id, before)) = read_conversation_request(context) else {
        return Ok(());
    };
    let sessions = session_summaries(&worker_snapshot(context.state)).map_err(|error| error.message().clone())?;
    let session = find_summary(&sessions, &JsValue::String(session_id));
    let Some((path, project)) = session.as_ref().and_then(|session| {
        let path = session.get("sessionPath").and_then(JsValue::as_string)?;
        Some((path, session.get("projectId").and_then(JsValue::as_string)))
    }) else {
        context.fail("not_found", "Session is not in the session directory");
        return Ok(());
    };
    // A managed project records its in-sandbox path; read the host file under the project root.
    let path = match project {
        Some(project) => crate::cli::server_worker::host_project_file(&project.to_utf8_lossy(), path)?,
        None => path.clone(),
    };
    let manager = SessionManager::open_read_only(&path, None).map_err(|error| JsString::from(error.to_string()))?;
    let messages = manager
        .branch_from_leaf(None)
        .filter_map(public_message)
        .collect::<Vec<_>>();
    match conversation_page(messages, before.as_ref()) {
        Some(page) => context.respond(page),
        None => context.fail("invalid_request", "before is not a cursor of this conversation"),
    }
    Ok(())
}

/// `sessionId` and the optional `before` cursor; answers `invalid_request` when malformed.
fn read_conversation_request(context: &CommandContext<'_>) -> Option<(JsString, Option<JsString>)> {
    let session_id = context
        .frame
        .get("sessionId")
        .and_then(JsValue::as_string)
        .filter(|id| !id.is_empty());
    let before = match context.frame.get("before") {
        None | Some(JsValue::Null) => Ok(None),
        Some(JsValue::String(cursor)) => Ok(Some(cursor.clone())),
        Some(_) => Err(()),
    };
    match (session_id, before) {
        (Some(session_id), Ok(before)) => Some((session_id.clone(), before)),
        _ => {
            context.fail(
                "invalid_request",
                "get_session_conversation needs sessionId and a string before",
            );
            None
        }
    }
}

/// `messages` runs newest first; the page is returned oldest first.
fn conversation_page(messages: Vec<ConversationMessage>, before: Option<&JsString>) -> Option<JsValue> {
    let older = match before {
        None => 0,
        Some(cursor) => messages.iter().position(|message| &message.entry_id == cursor)? + 1,
    };
    let mut page = messages.into_iter().skip(older).take(PAGE_SIZE + 1).collect::<Vec<_>>();
    let more = page.len() > PAGE_SIZE;
    page.truncate(PAGE_SIZE);
    let next_before = match page.last() {
        Some(oldest) if more => JsValue::String(oldest.entry_id.clone()),
        _ => JsValue::Null,
    };
    let messages = page.into_iter().rev().map(|message| {
        JsValue::object([
            ("role", JsValue::String(message.role.into())),
            ("text", JsValue::String(message.text)),
        ])
    });
    Some(JsValue::object([
        ("messages", JsValue::Array(messages.collect())),
        ("nextBefore", next_before),
    ]))
}

fn public_message(entry: &SessionEntry) -> Option<ConversationMessage> {
    let message_entry = entry.as_message()?;
    if message_entry.mailbox_store_refs.is_some() {
        return None;
    }
    let (role, text) = match message_entry.message.as_ref() {
        AgentMessage::User(user) if user.input_source != Some(InputSource::Extension) => ("user", user_prompt(entry)?),
        AgentMessage::Assistant(assistant) => ("assistant", public_text(assistant)?),
        _ => return None,
    };
    Some(ConversationMessage {
        entry_id: message_entry.id.clone(),
        role,
        text,
    })
}

/// The typed prompt, without an expanded skill block.
fn user_prompt(entry: &SessionEntry) -> Option<JsString> {
    let text = fork_entry_text(entry)?;
    let text = match parse_skill_block(text.clone()) {
        Some(skill) => skill.user_message?,
        None => text,
    };
    (!text.is_empty()).then_some(text)
}

fn public_text(message: &AssistantMessage) -> Option<JsString> {
    let blocks = message
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantContent::Text(text) if !text.text.is_empty() => Some(&text.text),
            _ => None,
        })
        .collect::<Vec<_>>();
    (!blocks.is_empty()).then(|| JsString::join(blocks, "\n\n"))
}
