use super::*;

pub(super) fn get_message_from_entry_for_compaction(entry: &Entry) -> Option<AgentMessage> {
    if entry.kind() == "compaction" {
        None
    } else {
        get_message_from_entry(entry)
    }
}
pub(super) fn is_turn_start_entry(entry: &Entry) -> bool {
    entry.kind() == "branch_summary"
        || entry.kind() == "custom_message"
        || entry.message().is_some_and(|message| {
            ["user", "bashExecution", "custom"]
                .iter()
                .any(|role| message.has_role(role))
        })
}

pub(super) fn is_hidden_bash_execution(message: &AgentMessage) -> bool {
    let AgentMessage::Custom(object) = message else {
        return false;
    };
    object
        .get("role")
        .and_then(Value::as_string)
        .is_some_and(|role| role == "bashExecution")
        && object.get("excludeFromContext").is_some_and(is_truthy)
}

pub(super) fn entry_at_numeric_index(entries: &[Entry], index: f64) -> Result<&Entry, NativeNodeError> {
    let is_array_index = index >= 0.0 && index.fract() == 0.0 && index < entries.len() as f64;
    if is_array_index {
        return Ok(&entries[index as usize]);
    }
    Err(NativeNodeError::from_constructor(
        NativeErrorClass::Error,
        format!(
            "Missing session entry at index {}",
            pi_js_compat::number::js_number_to_string(index)
        ),
    ))
}

pub(super) fn find_protected_suffix_start_index(
    entries: &[Entry],
    start_index: f64,
    end_index: f64,
) -> Result<f64, NativeNodeError> {
    let mut index = end_index - 1.0;
    while index >= start_index {
        if entry_at_numeric_index(entries, index)?.kind() == "compaction" {
            return Ok(index + 1.0);
        }
        index -= 1.0;
    }
    Ok(start_index)
}

pub(super) fn find_valid_cut_points(
    entries: &[Entry],
    start_index: f64,
    end_index: f64,
) -> Result<Vec<f64>, NativeNodeError> {
    let mut cut_points = Vec::new();
    let mut index = start_index;
    while index < end_index {
        let entry = entry_at_numeric_index(entries, index)?;
        let is_message = entry.message().is_some_and(|message| {
            [
                "bashExecution",
                "custom",
                "branchSummary",
                "compactionSummary",
                "user",
                "assistant",
            ]
            .iter()
            .any(|role| message.has_role(role))
        });
        if is_message || entry.kind() == "branch_summary" || entry.kind() == "custom_message" {
            cut_points.push(index);
        }
        index += 1.0;
    }
    Ok(cut_points)
}

pub(super) fn find_recent_messages_start_index(
    entries: &[Entry],
    start_index: f64,
    end_index: f64,
    keep_recent_messages: f64,
) -> Result<f64, NativeNodeError> {
    let mut message_count = 0.0;
    let mut index = end_index - 1.0;
    while index >= start_index {
        let entry = entry_at_numeric_index(entries, index)?;
        if let Some(message) = get_message_from_entry(entry)
            && !is_hidden_bash_execution(&message)
        {
            message_count += 1.0;
            if message_count >= keep_recent_messages {
                return Ok(index);
            }
        }
        index -= 1.0;
    }
    Ok(start_index)
}

pub(super) fn find_cut_point_at_or_before(cut_points: &[f64], index: f64) -> Result<f64, NativeNodeError> {
    let Some(&first_cut_point) = cut_points.first() else {
        return Err(NativeNodeError::from_constructor(
            NativeErrorClass::Error,
            "No cut points available",
        ));
    };
    let mut result = first_cut_point;
    for &cut_point in cut_points {
        if cut_point > index {
            break;
        }
        result = cut_point;
    }
    Ok(result)
}

/// Find the user-visible message that starts the turn containing an entry.
pub fn find_turn_start_index(entries: &[Entry], entry_index: f64, start_index: f64) -> Result<f64, NativeNodeError> {
    let mut index = entry_index;
    while index >= start_index {
        if is_turn_start_entry(entry_at_numeric_index(entries, index)?) {
            return Ok(index);
        }
        index -= 1.0;
    }
    Ok(-1.0)
}

/// Find the compaction cut point that retains the requested newest context messages.
pub fn find_cut_point(
    entries: &[Entry],
    start_index: f64,
    end_index: f64,
    keep_recent_messages: f64,
) -> Result<CutPointResult, NativeNodeError> {
    let protected_start = find_protected_suffix_start_index(entries, start_index, end_index)?;
    let cut_points = find_valid_cut_points(entries, protected_start, end_index)?;
    if cut_points.is_empty() {
        return Ok(CutPointResult {
            first_kept_entry_index: start_index,
            turn_start_index: -1.0,
            is_split_turn: false,
        });
    }

    let recent_start = find_recent_messages_start_index(entries, protected_start, end_index, keep_recent_messages)?;
    let mut cut_index = find_cut_point_at_or_before(&cut_points, recent_start)?;
    let is_turn_start = is_turn_start_entry(entry_at_numeric_index(entries, cut_index)?);
    while cut_index > start_index {
        let previous = entry_at_numeric_index(entries, cut_index - 1.0)?;
        if ["compaction", "message", "branch_summary", "custom_message"]
            .iter()
            .any(|kind| previous.kind() == *kind)
        {
            break;
        }
        cut_index -= 1.0;
    }
    let turn_start_index = if is_turn_start {
        -1.0
    } else {
        find_turn_start_index(entries, cut_index, start_index)?
    };
    Ok(CutPointResult {
        first_kept_entry_index: cut_index,
        turn_start_index,
        is_split_turn: !is_turn_start && turn_start_index != -1.0,
    })
}

#[derive(Debug, Clone)]
pub struct CompactionPreparation {
    pub first_kept_entry_id: JsString,
    pub messages_to_summarize: Vec<AgentMessage>,
    pub turn_prefix_messages: Vec<AgentMessage>,
    pub is_split_turn: bool,
    pub tokens_before: f64,
    pub previous_summary: Option<JsString>,
    pub file_ops: FileOperations,
    pub settings: CompactionSettings,
}

pub(super) fn summary_file_operation_error(error: NativeNodeError) -> CompactionError {
    CompactionError::new(
        CompactionErrorCode::Unknown,
        error.message.clone(),
        Some(Box::new(error)),
    )
}

pub(super) fn extract_file_operations(
    messages: &[AgentMessage],
    entries: &[Entry],
    previous: Option<usize>,
) -> Result<FileOperations, CompactionError> {
    let mut file_ops = create_file_ops();
    if let Some(index) = previous
        && let Some(KnownSessionEntry::Compaction { details, from_hook, .. }) = entries[index].known()
    {
        add_summary_file_ops(*from_hook, details.as_ref(), &mut file_ops).map_err(summary_file_operation_error)?;
    }
    for message in messages {
        extract_file_ops_from_message(message, &mut file_ops);
    }
    Ok(file_ops)
}
/// The previous compaction's summary and boundary, or no summary and the path start.
fn history_boundary(
    path_entries: &[Entry],
    previous: Option<usize>,
) -> Result<(Option<JsString>, usize), CompactionError> {
    match previous {
        Some(index) => previous_compaction_boundary(path_entries, index),
        None => Ok((None, 0)),
    }
}

/// The cut point after `boundary_start` and the id of the first kept entry.
fn compaction_cut(
    path_entries: &[Entry],
    boundary_start: usize,
    settings: &CompactionSettings,
) -> Result<(CutPointResult, JsString), CompactionError> {
    let cut = find_cut_point(
        path_entries,
        boundary_start as f64,
        path_entries.len() as f64,
        settings.keep_recent_messages,
    )
    .expect("compaction bounds are derived from the entry slice");
    let first_kept_entry_id = path_entries
        .get(cut.first_kept_entry_index as usize)
        .map(Entry::id)
        .filter(|id| !id.is_empty())
        .cloned()
        .ok_or_else(missing_kept_entry)?;
    Ok((cut, first_kept_entry_id))
}

/// Messages to summarize before the kept entries and, for a split turn, the kept turn's prefix.
fn split_compaction_messages(
    entries_before_kept: &[Entry],
    boundary_start: usize,
    split_turn_start: Option<usize>,
) -> (Vec<AgentMessage>, Vec<AgentMessage>) {
    let history_end = split_turn_start.unwrap_or(entries_before_kept.len());
    let messages_to_summarize = collect_compaction_messages(&entries_before_kept[boundary_start..history_end]);
    let turn_prefix_messages = if split_turn_start.is_some() {
        collect_compaction_messages(&entries_before_kept[history_end..])
    } else {
        Vec::new()
    };
    (messages_to_summarize, turn_prefix_messages)
}

/// File operations from the summarized messages, the previous compaction, branch summaries in
/// `summarized_range` and the split turn's prefix.
fn compaction_file_ops(
    path_entries: &[Entry],
    previous: Option<usize>,
    summarized_range: std::ops::Range<usize>,
    messages_to_summarize: &[AgentMessage],
    turn_prefix_messages: &[AgentMessage],
) -> Result<FileOperations, CompactionError> {
    let mut file_ops = extract_file_operations(messages_to_summarize, path_entries, previous)?;
    add_branch_summary_file_ops(&path_entries[summarized_range], &mut file_ops)?;
    for message in turn_prefix_messages {
        extract_file_ops_from_message(message, &mut file_ops);
    }
    Ok(file_ops)
}

pub fn prepare_compaction(
    path_entries: &[Entry],
    settings: &CompactionSettings,
) -> Result<Option<CompactionPreparation>, CompactionError> {
    if path_entries.is_empty() || path_entries.last().is_some_and(|entry| entry.kind() == "compaction") {
        return Ok(None);
    }
    let previous = path_entries.iter().rposition(|entry| entry.kind() == "compaction");
    let (previous_summary, boundary_start) = history_boundary(path_entries, previous)?;
    let tokens_before = context_tokens_before_compaction(path_entries, previous)?;
    let (cut, first_kept_entry_id) = compaction_cut(path_entries, boundary_start, settings)?;
    let kept_index = cut.first_kept_entry_index as usize;
    let split_turn_start = cut.is_split_turn.then_some(cut.turn_start_index as usize);
    let (messages_to_summarize, turn_prefix_messages) =
        split_compaction_messages(&path_entries[..kept_index], boundary_start, split_turn_start);
    if messages_to_summarize.is_empty() && turn_prefix_messages.is_empty() {
        return Ok(None);
    }
    let file_ops = compaction_file_ops(
        path_entries,
        previous,
        boundary_start..kept_index,
        &messages_to_summarize,
        &turn_prefix_messages,
    )?;
    Ok(Some(CompactionPreparation {
        first_kept_entry_id,
        messages_to_summarize,
        turn_prefix_messages,
        is_split_turn: cut.is_split_turn,
        tokens_before,
        previous_summary,
        file_ops,
        settings: *settings,
    }))
}
pub(super) fn collect_compaction_messages(entries: &[Entry]) -> Vec<AgentMessage> {
    entries
        .iter()
        .filter_map(get_message_from_entry_for_compaction)
        .collect()
}

pub(super) fn add_branch_summary_file_ops(
    entries: &[Entry],
    file_ops: &mut FileOperations,
) -> Result<(), CompactionError> {
    for entry in entries {
        if let Some(KnownSessionEntry::BranchSummary { details, from_hook, .. }) = entry.known() {
            add_summary_file_ops(*from_hook, details.as_ref(), file_ops).map_err(summary_file_operation_error)?;
        }
    }
    Ok(())
}

/// The summary of the compaction entry at `index` and the index where history after it starts:
/// its first kept entry, or the entry right after it when that id is not on the path.
pub(super) fn previous_compaction_boundary(
    path_entries: &[Entry],
    index: usize,
) -> Result<(Option<JsString>, usize), CompactionError> {
    let Some(KnownSessionEntry::Compaction {
        summary,
        first_kept_entry_id,
        ..
    }) = path_entries[index].known()
    else {
        return Err(CompactionError::new(
            CompactionErrorCode::InvalidSession,
            "Invalid compaction entry payload",
            None,
        ));
    };
    let boundary_start = path_entries
        .iter()
        .position(|entry| entry.id() == first_kept_entry_id)
        .unwrap_or(index + 1);
    Ok((Some(summary.clone()), boundary_start))
}

/// Context size before compaction. Uses the last assistant usage when one exists after the
/// previous compaction; otherwise every message is estimated, because older usage counted the
/// pre-compaction context.
pub(super) fn context_tokens_before_compaction(
    path_entries: &[Entry],
    previous: Option<usize>,
) -> Result<f64, CompactionError> {
    let context = build_session_context(path_entries).map_err(|error| {
        CompactionError::new(
            CompactionErrorCode::InvalidSession,
            error.message.clone(),
            Some(Box::new(error)),
        )
    })?;
    let has_fresh_usage = previous.is_none_or(|index| get_last_assistant_usage(&path_entries[index + 1..]).is_some());
    Ok(if has_fresh_usage {
        estimate_context_tokens(&context.messages).tokens
    } else {
        context.messages.iter().map(estimate_tokens).sum()
    })
}

pub(super) fn missing_kept_entry() -> CompactionError {
    CompactionError::new(
        CompactionErrorCode::InvalidSession,
        "First kept entry has no UUID - session may need migration",
        None,
    )
}
