use super::*;

#[derive(Clone, Default)]
pub(super) struct SessionInfoAccumulator {
    pub(super) message_count: usize,
    pub(super) first_message: JsString,
    pub(super) last_activity_time: Option<f64>,
}

pub(super) fn message_input_source(message: &AgentMessage) -> Option<JsString> {
    match message {
        AgentMessage::User(user) => user.input_source.map(|source| match source {
            pi_ai::types::InputSource::Interactive => JsString::from("interactive"),
            pi_ai::types::InputSource::Rpc => JsString::from("rpc"),
            pi_ai::types::InputSource::Extension => JsString::from("extension"),
        }),
        AgentMessage::Custom(object) => object.get("inputSource").and_then(JsValue::as_string).cloned(),
        _ => None,
    }
}

pub(super) fn extract_text_content(message: &AgentMessage) -> JsString {
    match message {
        AgentMessage::User(user) => match &user.content {
            UserContent::Text(text) => text.clone(),
            UserContent::Blocks(blocks) => text_blocks_joined(blocks),
        },
        AgentMessage::Assistant(assistant) => JsString::join(
            assistant.content.iter().filter_map(|block| match block {
                pi_ai::types::AssistantContent::Text(text) => Some(&text.text),
                _ => None,
            }),
            " ",
        ),
        AgentMessage::ToolResult(result) => text_blocks_joined(&result.content),
        AgentMessage::Custom(object) => match object.get("content") {
            Some(JsValue::String(text)) => text.clone(),
            Some(JsValue::Array(items)) => JsString::join(
                items.iter().filter_map(|item| {
                    let object = item.as_object()?;
                    if object.get("type").and_then(JsValue::as_string) != Some(&JsString::from("text")) {
                        return None;
                    }
                    object.get("text").and_then(JsValue::as_string)
                }),
                " ",
            ),
            _ => JsString::default(),
        },
    }
}

pub(super) fn text_blocks_joined(blocks: &[TextOrImageContent]) -> JsString {
    JsString::join(
        blocks.iter().filter_map(|block| match block {
            TextOrImageContent::Text(text) => Some(&text.text),
            TextOrImageContent::Image(_) => None,
        }),
        " ",
    )
}

pub(super) fn message_has_content(message: &AgentMessage) -> bool {
    match message {
        AgentMessage::User(_) | AgentMessage::Assistant(_) | AgentMessage::ToolResult(_) => true,
        AgentMessage::Custom(object) => object.contains_key("content"),
    }
}

pub(super) fn message_activity_time(entry: &SessionMessageEntry) -> Option<f64> {
    if !message_has_content(&entry.message) {
        return None;
    }
    let role = entry.message.role();
    if role != "user" && role != "assistant" {
        return None;
    }
    if let Some(timestamp) = entry.message.timestamp() {
        return Some(timestamp);
    }
    if let AgentMessage::Custom(object) = entry.message.as_ref()
        && let Some(timestamp) = object.get("timestamp").and_then(JsValue::as_f64)
    {
        return Some(timestamp);
    }
    record_timestamp_millis(&entry.timestamp).map(|millis| millis as f64)
}

/// `affectsSessionInfo`: entries whose append refreshes control-db metadata.
pub(super) fn affects_session_info(entry: &SessionEntry) -> bool {
    entry.entry_type() == "message"
}

pub(super) fn apply_session_info_entry(accumulator: &mut SessionInfoAccumulator, entry: &SessionEntry) {
    let Some(message_entry) = entry.as_message() else {
        return;
    };
    accumulator.message_count += 1;

    if let Some(activity_time) = message_activity_time(&message_entry) {
        let previous = accumulator.last_activity_time.unwrap_or(0.0);
        accumulator.last_activity_time = Some(if previous.is_nan() || activity_time.is_nan() {
            f64::NAN
        } else {
            previous.max(activity_time)
        });
    }

    let role = message_entry.message.role();
    if role != "user"
        || message_input_source(&message_entry.message) == Some(JsString::from("extension"))
        || !accumulator.first_message.is_empty()
    {
        return;
    }
    let text = extract_text_content(&message_entry.message);
    if text.is_empty() {
        return;
    }
    accumulator.first_message = text;
}

pub(super) fn new_date_value(value: Option<&JsValue>) -> Result<f64, SessionManagerError> {
    match value {
        None => Ok(f64::NAN),
        Some(JsValue::Null) => Ok(0.0),
        Some(JsValue::Bool(value)) => Ok(if *value { 1.0 } else { 0.0 }),
        Some(JsValue::Number(value)) => Ok(pi_js_compat::date::time_clip(*value)),
        Some(value) => {
            let text = pi_js_compat::js_json::to_js_string(value).map_err(|message| SessionManagerError {
                name: "TypeError",
                message: message.into(),
                config: None,
                control_db: None,
                native: None,
                callback: None,
            })?;
            Ok(pi_js_compat::date::date_parse_utf16(text.units()))
        }
    }
}

pub(super) fn system_time_date(value: std::time::SystemTime) -> f64 {
    let millis = match value.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => duration.as_secs_f64() * 1000.0,
        Err(error) => -error.duration().as_secs_f64() * 1000.0,
    };
    // Node fs Stats rounds mtimeMs before constructing its Date property.
    pi_js_compat::date::time_clip((millis + 0.5).floor())
}

pub(super) fn finish_session_info(
    file_path: &JsString,
    header: &SessionHeader,
    accumulator: SessionInfoAccumulator,
    fallback_modified: f64,
) -> Result<SessionInfo, SessionManagerError> {
    let cwd = header.cwd().cloned().unwrap_or_default();
    let header_time = record_timestamp_millis(header.timestamp());
    let modified = match accumulator.last_activity_time {
        Some(time) if time > 0.0 => pi_js_compat::date::time_clip(time),
        _ => header_time.map_or(fallback_modified, |time| time as f64),
    };
    Ok(SessionInfo {
        path: file_path.to_owned(),
        id: header.id().clone(),
        cwd,
        name: None,
        is_archived: None,
        parent_session_path: header.parent_session().cloned(),
        created: new_date_value(header.fields.get("timestamp"))?,
        modified,
        message_count: accumulator.message_count,
        first_message: if accumulator.first_message.is_empty() {
            "(no messages)".into()
        } else {
            accumulator.first_message
        },
    })
}

pub fn build_session_info(file_path: &JsString) -> Option<SessionInfo> {
    let metadata = fs::metadata(encode_node_utf8(file_path)).ok()?;
    let fallback_modified = system_time_date(metadata.modified().ok()?);
    let content = BufReader::new(create_session_transcript_read_stream(file_path).ok()?);
    let mut header: Option<SessionHeader> = None;
    let mut accumulator = SessionInfoAccumulator::default();
    for line in content.split(b'\n') {
        let line = decode_utf8_lossy(&line.ok()?);
        let line = line.strip_suffix('\r').unwrap_or(&line);
        let Some(entry) = parse_session_entry_line(line) else {
            continue;
        };
        match entry {
            FileEntry::Json(_) => {}
            FileEntry::Header(found) => {
                if header.is_none() {
                    found.fields.get("id").and_then(JsValue::as_string)?;
                    header = Some(found);
                    continue;
                }
                // A later `session` line is not a SessionEntry in the source.
            }
            FileEntry::Entry(entry) => {
                header.as_ref()?;
                apply_session_info_entry(&mut accumulator, &entry);
            }
        }
    }
    let header = header?;
    finish_session_info(file_path, &header, accumulator, fallback_modified).ok()
}

pub(super) fn list_sessions_from_dir(
    dir: &JsString,
    progress: Option<&mut dyn FnMut(usize, usize)>,
    indexed_paths: Option<&BTreeSet<JsString>>,
) -> Result<Vec<SessionInfo>, SessionManagerError> {
    let Ok(entries) = fs::read_dir(encode_node_utf8(dir)) else {
        return Ok(Vec::new());
    };
    let mut names: Vec<_> = entries
        .flatten()
        .map(|entry| entry.file_name())
        .filter(|name| name.as_encoded_bytes().ends_with(b".jsonl"))
        .collect();
    names.sort_unstable();
    let files = names
        .into_iter()
        .map(|name| node_join(dir, name.to_string_lossy().as_ref()));
    scan_session_files(files, progress, indexed_paths)
}

pub(super) fn scan_session_files(
    files: impl ExactSizeIterator<Item = JsString>,
    mut progress: Option<&mut dyn FnMut(usize, usize)>,
    indexed_paths: Option<&BTreeSet<JsString>>,
) -> Result<Vec<SessionInfo>, SessionManagerError> {
    let total = files.len();
    let mut sessions = Vec::new();
    for (index, file) in files.enumerate() {
        if let Some(progress) = progress.as_deref_mut() {
            progress(index + 1, total);
        }
        if let Some(info) = read_unindexed_session_info(&file, indexed_paths)? {
            sessions.push(info);
        }
    }
    Ok(sessions)
}

pub(super) fn read_unindexed_session_info(
    path: &JsString,
    indexed_paths: Option<&BTreeSet<JsString>>,
) -> Result<Option<SessionInfo>, SessionManagerError> {
    if let Some(indexed_paths) = indexed_paths
        && indexed_paths.contains(&normalize(path)?)
    {
        return Ok(None);
    }
    Ok(build_session_info(path))
}

pub(super) fn sort_session_infos(sessions: &mut [SessionInfo]) {
    pi_js_compat::array_sort::js_array_sort(sessions, |left, right| right.modified - left.modified);
}

pub(super) fn list_default_session_root(
    progress: Option<&mut dyn FnMut(usize, usize)>,
    indexed_paths: Option<&BTreeSet<JsString>>,
) -> Result<Vec<SessionInfo>, SessionManagerError> {
    let sessions_dir = get_sessions_dir()?;
    let Ok(entries) = fs::read_dir(encode_node_utf8(&sessions_dir)) else {
        return Ok(Vec::new());
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir() || kind.is_symlink()) {
            continue;
        }
        let Ok(dir_entries) = fs::read_dir(entry.path()) else {
            continue;
        };
        for file in dir_entries.flatten() {
            if file.file_name().to_string_lossy().ends_with(".jsonl") {
                files.push(file.path());
            }
        }
    }
    // PathBuf compares components: directory name first, then filename, as in nested readdir.
    files.sort();
    let files = files
        .into_iter()
        .map(|path| JsString::from(path.to_string_lossy().as_ref()));
    let mut sessions = scan_session_files(files, progress, indexed_paths)?;
    sort_session_infos(&mut sessions);
    Ok(sessions)
}
