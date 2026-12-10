use super::*;

/// Agent slot selection keybindings (`AGENT_SLOT_KEYBINDINGS`).
pub(super) const AGENT_SLOT_KEYBINDINGS: [(&str, i64); 9] = [
    ("app.agent.slot1", 0),
    ("app.agent.slot2", 1),
    ("app.agent.slot3", 2),
    ("app.agent.slot4", 3),
    ("app.agent.slot5", 4),
    ("app.agent.slot6", 5),
    ("app.agent.slot7", 6),
    ("app.agent.slot8", 7),
    ("app.agent.slot9", 8),
];

/// Maximum number of child transcript reload retries after a partial write.
pub(super) const MAX_CHILD_TRANSCRIPT_RELOAD_RETRIES: u32 = 3;
/// Maximum agent log bytes rendered in the live placeholder.
pub(super) const MAX_AGENT_LOG_VIEW_BYTES: usize = 64 * 1024;

/// `findReadableAgentFilePath`.
pub(super) fn find_readable_agent_file_path(agent: &AgentSnapshot, label: &JsString) -> Option<JsString> {
    agent
        .result
        .as_ref()
        .and_then(|result| result.file_refs.as_ref())
        .and_then(|file_refs| {
            file_refs
                .iter()
                .find(|file_ref| file_ref.label.as_ref() == Some(label) && exists_sync(&file_ref.path))
                .map(|file_ref| file_ref.path.clone())
        })
}

/// `isCompleteJsonlFile`: an empty file or one ending in a newline.
pub(super) fn is_complete_jsonl_file(path: &JsString) -> std::io::Result<bool> {
    let metadata = std::fs::metadata(encode_node_utf8(path))?;
    let size = metadata.len();
    if size == 0 {
        return Ok(true);
    }
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(encode_node_utf8(path))?;
    file.seek(SeekFrom::Start(size - 1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    Ok(last[0] == b'\n')
}

/// Reads a child agent transcript for the selected-agent view.
pub fn read_child_transcript(path: &JsString, session_dir: &JsString) -> Option<Vec<AgentMessage>> {
    let path = read_session_transcript_path(path);
    if !exists_sync(&path) {
        return None;
    }
    let manager = SessionManager::open_read_only(&path, Some(session_dir)).ok()?;
    Some(manager.build_session_context().messages)
}

pub(super) fn is_steerable_agent(agent: &AgentSnapshot) -> bool {
    let has_parent = agent.parent_id.as_ref() == Some(&JsString::from("main"));
    let has_transcript = agent
        .transcript
        .as_ref()
        .is_some_and(|transcript| !transcript.session_id.is_empty());
    has_parent
        && has_transcript
        && matches!(
            agent.lifecycle,
            AgentLifecycle::Running | AgentLifecycle::WaitingForInput | AgentLifecycle::SteeringPending
        )
}

pub(super) fn is_interruptible_lifecycle(lifecycle: AgentLifecycle) -> bool {
    matches!(
        lifecycle,
        AgentLifecycle::Running | AgentLifecycle::SteeringPending | AgentLifecycle::Cancelling
    )
}
