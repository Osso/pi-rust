use super::*;

/// Drops the worker of an active agent, which ended with the previous session process. A detached
/// job keeps it: its own runner process outlives the session, and `close_agent` must recognize it.
pub(super) fn restore_agent_snapshot(agent: &AgentNode) -> AgentNode {
    let restored = copy_agent(agent);
    if !is_active_lifecycle(restored.lifecycle) || is_detached_runtime_agent(&restored) {
        return restored;
    }
    AgentNode {
        worker: None,
        ..restored
    }
}

pub fn copy_agent(agent: &AgentNode) -> AgentNode {
    let mut copied = agent.clone();
    copied.transcript = agent
        .transcript
        .as_ref()
        .map(AgentTranscriptMetadata::copy_for_snapshot);
    normalize_snapshot_key_order(agent, &mut copied);
    append_missing_snapshot_fields(&mut copied);
    copied
}

fn normalize_snapshot_key_order(agent: &AgentNode, copied: &mut AgentNode) {
    copied.key_order.retain(|(path, _)| {
        let Some(field) = path.first() else {
            return true;
        };
        if field == "account" {
            return path.len() > 1;
        }
        !["result", "worker", "transcript", "eventStream"]
            .iter()
            .any(|name| field == *name)
    });
    if !copied.key_order.iter().any(|(path, _)| path.is_empty()) {
        let value = agent_node_json(agent);
        copied.key_order.push((
            Vec::new(),
            value.as_object().expect("agent object").keys().cloned().collect(),
        ));
    }
}

/// Optional snapshot fields appended (in this order) to the root key order when absent.
const OPTIONAL_SNAPSHOT_FIELDS: [&str; 11] = [
    "account",
    "error",
    "currentActivity",
    "lastActivity",
    "model",
    "permission",
    "result",
    "slot",
    "eventStream",
    "transcript",
    "worker",
];

fn append_missing_snapshot_fields(copied: &mut AgentNode) {
    let (_, root) = copied
        .key_order
        .iter_mut()
        .find(|(path, _)| path.is_empty())
        .expect("root order");
    let present: std::collections::HashSet<JsString> = root.iter().cloned().collect();
    let missing = OPTIONAL_SNAPSHOT_FIELDS
        .into_iter()
        .map(JsString::from)
        .filter(|field| !present.contains(field));
    root.extend(missing);
}

pub fn copy_message(message: &AgentMailboxMessage) -> Result<AgentMailboxMessage, MultiAgentStoreError> {
    let mut copied = message.clone();
    copied.extra.clear();
    copied.file_refs = validate_mailbox_file_refs(message.file_refs.as_ref(), "file_reference_copy")?;
    Ok(copied)
}

pub(super) fn copy_transcript(
    transcript: Option<&AgentTranscriptMetadata>,
) -> Result<Option<AgentTranscriptMetadata>, MultiAgentStoreError> {
    let Some(transcript) = transcript else {
        return Ok(None);
    };
    validate_optional_path(transcript.path.as_ref(), "agent_transcript.path")?;
    Ok(Some(transcript.copy_for_snapshot()))
}

fn validate_absolute_path(path: &JsString, context: &str) -> Result<(), MultiAgentStoreError> {
    if !node_is_absolute(path) {
        return Err(MultiAgentStoreError::new(js_format!(
            "Invalid path at {}: expected an absolute path, received {}",
            context,
            path
        )));
    }
    Ok(())
}

pub(super) fn validate_optional_path(path: Option<&JsString>, context: &str) -> Result<(), MultiAgentStoreError> {
    match path {
        Some(path) => validate_absolute_path(path, context),
        None => Ok(()),
    }
}

pub(super) fn validate_mailbox_file_refs(
    refs: Option<&JsValue>,
    context: &str,
) -> Result<Option<JsValue>, MultiAgentStoreError> {
    let Some(refs) = refs else {
        return Ok(None);
    };
    let references: Vec<AgentFileReference> =
        js_json::from_value(refs).map_err(|error| MultiAgentStoreError::new(error.to_string()))?;
    validate_file_refs(Some(&references), context)?
        .as_ref()
        .map(js_json::to_value)
        .transpose()
        .map_err(|error| MultiAgentStoreError::new(error.to_string()))
}

pub fn validate_file_refs(
    refs: Option<&[AgentFileReference]>,
    context: &str,
) -> Result<Option<Vec<AgentFileReference>>, MultiAgentStoreError> {
    let Some(refs) = refs else {
        return Ok(None);
    };
    let mut validated = Vec::with_capacity(refs.len());
    for (index, reference) in refs.iter().enumerate() {
        if !crate::utils::paths::node_is_absolute(&reference.path) {
            return Err(MultiAgentStoreError::new(js_format!(
                "Invalid file reference at {}[{}]: path must be absolute, received {}",
                context,
                index.to_string(),
                reference.path
            )));
        }
        validated.push(reference.clone());
    }
    Ok(Some(validated))
}

/// Validate copied fields in evaluation order before storing an owned snapshot.
pub fn validate_agent_paths(agent: &AgentNode) -> Result<(), MultiAgentStoreError> {
    if let Some(result) = &agent.result {
        validate_file_refs(result.file_refs.as_deref(), "agent_result")?;
    }
    if let Some(event_stream) = &agent.event_stream {
        validate_absolute_path(&event_stream.path, "agent_event_stream.path")?;
    }
    if let Some(transcript) = &agent.transcript {
        validate_optional_path(transcript.path.as_ref(), "agent_transcript.path")?;
    }
    if let Some(worker) = &agent.worker {
        validate_optional_path(worker.cwd.as_ref(), "agent_worker.cwd")?;
    }
    Ok(())
}

/// Builds a JSON object for an agent using the store's canonical copy shape.
pub fn agent_to_value(agent: &AgentNode) -> Result<JsValue, MultiAgentStoreError> {
    validate_agent_paths(agent)?;
    js_json::to_value(agent).map_err(|error| MultiAgentStoreError::new(error.to_string()))
}
