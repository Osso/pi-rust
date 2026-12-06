use super::*;

pub(super) fn fork_path_requires_full_history(entries: &[FileEntry], selected_id: &JsString) -> bool {
    let session_entries: Vec<&SessionEntry> = entries.iter().filter_map(FileEntry::entry).collect();
    let index = build_entry_index(session_entries.iter().copied());
    let selected_entry = index
        .get(selected_id)
        .copied()
        .or_else(|| session_entries.last().copied());
    let selected_path = build_session_path_from_index(selected_entry, &index);
    let selected_entry_found = selected_path.last().and_then(|entry| entry.id()) == Some(selected_id);
    let path_starts_at_root = selected_path.first().is_some_and(|entry| {
        entry
            .object()
            .get("parentId")
            .is_some_and(|parent_id| matches!(parent_id, JsValue::Null))
    });
    let path_has_compaction = selected_path.iter().any(|entry| entry.entry_type() == "compaction");
    !selected_entry_found || !(path_starts_at_root || path_has_compaction)
}

pub(super) fn validate_fork_source_entries(
    entries: &[FileEntry],
    source_path: &JsString,
) -> Result<(), SessionManagerError> {
    if entries.is_empty() {
        return Err(error(
            JsString::from("Cannot fork: source session file is empty or invalid: ") + source_path,
        ));
    }
    if !entries.iter().any(|entry| matches!(entry, FileEntry::Header(_))) {
        return Err(error(
            JsString::from("Cannot fork: source session has no header: ") + source_path,
        ));
    }
    Ok(())
}

pub(super) fn load_fork_source_entries(
    source_path: &JsString,
    selection: Option<&ForkEntrySelection>,
) -> Result<Vec<FileEntry>, SessionManagerError> {
    let mut entries = load_session_file_entries(source_path, false)?.file_entries;
    let selected_id = selection.and_then(|selection| match selection {
        ForkEntrySelection::From(entry_id) if !entry_id.is_empty() => Some(entry_id),
        ForkEntrySelection::All | ForkEntrySelection::None | ForkEntrySelection::From(_) => None,
    });
    if selected_id.is_some_and(|entry_id| fork_path_requires_full_history(&entries, entry_id)) {
        entries = load_entries_from_file(source_path)?;
    }
    validate_fork_source_entries(&entries, source_path)?;
    migrate_to_current_version(&mut entries)?;
    Ok(entries)
}

pub(super) fn fork_session_file_path(dir: &JsString, timestamp: &JsString, session_id: &JsString) -> JsString {
    let filename = timestamp.replace(":", "-").replace(".", "-") + "_" + session_id + ".jsonl";
    node_join(dir, filename)
}

pub(super) fn write_new_session_header(path: &JsString, header: &SessionHeader) -> Result<(), SessionManagerError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(encode_node_utf8(path))
        .map_err(|cause| filesystem_error(&cause, "open", path))?;
    let line = serde_json::to_string(header).map_err(|error| SessionManagerError::new(error.to_string()))?;
    writeln!(file, "{line}").map_err(|error| SessionManagerError::new(error.to_string()))
}

pub(super) fn write_fork_entries(
    path: &JsString,
    source_entries: Vec<FileEntry>,
    selection: Option<ForkEntrySelection>,
) -> Result<(), SessionManagerError> {
    let session_entries: Vec<SessionEntry> = source_entries
        .into_iter()
        .filter_map(|entry| match entry {
            FileEntry::Header(_) | FileEntry::Json(_) => None,
            FileEntry::Entry(entry) => Some(entry),
        })
        .collect();
    let entries_to_copy = select_fork_entries(session_entries, selection);
    let mut file = OpenOptions::new()
        .append(true)
        .open(encode_node_utf8(path))
        .map_err(|error| SessionManagerError::new(error.to_string()))?;
    for (index, entry) in entries_to_copy.into_iter().enumerate() {
        let mut entry = entry;
        if index == 0 {
            entry.set_parent_id(None);
        }
        let line = serialize_session_entry_for_persistence(&FileEntry::Entry(entry))?;
        writeln!(file, "{line}").map_err(|error| SessionManagerError::new(error.to_string()))?;
    }
    Ok(())
}

pub(super) fn select_fork_entries(
    entries: Vec<SessionEntry>,
    selection: Option<ForkEntrySelection>,
) -> Vec<SessionEntry> {
    match selection {
        Some(ForkEntrySelection::None) => Vec::new(),
        Some(ForkEntrySelection::From(id)) if !id.is_empty() => build_session_path(&entries, LeafSelection::Id(&id))
            .into_iter()
            .cloned()
            .collect(),
        Some(ForkEntrySelection::From(_) | ForkEntrySelection::All) | None => entries,
    }
}

pub(super) fn build_session_tree(
    entries: &[SessionEntry],
    labels: &[(JsString, JsString)],
    label_timestamps: &[(JsString, JsString)],
) -> Vec<SessionTreeNode> {
    let mut nodes: Vec<Option<SessionTreeNode>> = entries
        .iter()
        .map(|entry| {
            let id = entry.id().unwrap_or_else(|| empty_js_string());
            Some(SessionTreeNode {
                entry: entry.clone(),
                children: Vec::new(),
                label: lookup_label(labels, id).cloned(),
                label_timestamp: lookup_label(label_timestamps, id).cloned(),
            })
        })
        .collect();
    let (child_positions, root_positions) = link_tree_positions(entries);
    attach_children_in_bottom_up_order(&mut nodes, &child_positions, &root_positions);

    root_positions
        .into_iter()
        .filter_map(|position| nodes[position].take())
        .collect()
}

pub(super) fn lookup_label<'a>(labels: &'a [(JsString, JsString)], id: &JsString) -> Option<&'a JsString> {
    labels.iter().find(|(target, _)| target == id).map(|(_, value)| value)
}

pub(super) fn link_tree_positions(entries: &[SessionEntry]) -> (Vec<Vec<usize>>, Vec<usize>) {
    let index: HashMap<&JsString, usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(position, entry)| entry.id().map(|id| (id, position)))
        .collect();
    let mut child_positions: Vec<Vec<usize>> = vec![Vec::new(); entries.len()];
    let mut root_positions = Vec::new();
    for (position, entry) in entries.iter().enumerate() {
        match entry.parent_id() {
            None => root_positions.push(position),
            Some(parent_id) if Some(parent_id) == entry.id() => root_positions.push(position),
            Some(parent_id) => match index.get(parent_id) {
                Some(parent_position) => child_positions[*parent_position].push(position),
                None => root_positions.push(position),
            },
        }
    }
    (child_positions, root_positions)
}

pub(super) fn attach_children_in_bottom_up_order(
    nodes: &mut [Option<SessionTreeNode>],
    child_positions: &[Vec<usize>],
    root_positions: &[usize],
) {
    let mut order = root_positions.to_vec();
    let mut cursor = 0;
    while cursor < order.len() {
        let position = order[cursor];
        order.extend(child_positions[position].iter().copied());
        cursor += 1;
    }
    for position in order.iter().rev() {
        let mut children: Vec<SessionTreeNode> = child_positions[*position]
            .iter()
            .filter_map(|child| nodes[*child].take())
            .collect();
        children.sort_by(|left, right| {
            let left = left.entry.timestamp().and_then(record_timestamp_millis);
            let right = right.entry.timestamp().and_then(record_timestamp_millis);
            match (left, right) {
                (Some(left), Some(right)) => left.cmp(&right),
                // JS sort treats a NaN comparator result as equality, not epoch zero.
                _ => std::cmp::Ordering::Equal,
            }
        });
        if let Some(mut node) = nodes[*position].take() {
            node.children = children;
            nodes[*position] = Some(node);
        }
    }
}

pub(super) fn remap_removed_label_boundary(entry: &mut SessionEntry, replacement_ids: &HashMap<JsString, JsString>) {
    if entry.entry_type() != "compaction" {
        return;
    }
    let Some(first_kept_id) = entry
        .as_compaction()
        .map(|compaction| compaction.first_kept_entry_id.clone())
    else {
        return;
    };
    let Some(replacement_id) = replacement_ids.get(&first_kept_id) else {
        return;
    };
    entry
        .object_mut()
        .insert("firstKeptEntryId".into(), JsValue::String(replacement_id.clone()));
}

pub(super) fn rechain_path_without_labels(path: &[SessionEntry]) -> Vec<SessionEntry> {
    let mut rechain = Vec::new();
    let mut parent_id = None;
    let mut labels_to_next_entry = Vec::new();
    let mut replacement_ids = HashMap::new();
    for source_entry in path {
        if source_entry.as_label().is_some() {
            if let Some(label_id) = source_entry.id() {
                labels_to_next_entry.push(label_id.clone());
            }
            continue;
        }

        let entry_id = source_entry.id().unwrap_or_else(|| empty_js_string()).to_owned();
        for label_id in labels_to_next_entry.drain(..) {
            replacement_ids.insert(label_id, entry_id.clone());
        }
        let mut entry = source_entry.clone();
        remap_removed_label_boundary(&mut entry, &replacement_ids);
        entry.set_id_parent(entry_id.clone(), parent_id.clone());
        parent_id = Some(entry_id);
        rechain.push(entry);
    }
    rechain
}

pub(super) fn entry_id_set(entries: &[SessionEntry]) -> HashMap<JsString, ()> {
    entries
        .iter()
        .filter_map(|entry| entry.id().map(|id| (id.to_owned(), ())))
        .collect()
}

pub(super) fn build_branch_label_entries(
    labels: &[(JsString, JsString)],
    label_timestamps: &[(JsString, JsString)],
    path_without_labels: &[SessionEntry],
    path_entry_ids: &mut HashMap<JsString, ()>,
) -> Result<Vec<SessionEntry>, SessionManagerError> {
    let labels_to_write: Vec<(JsString, JsString, JsString)> = labels
        .iter()
        .filter(|(target_id, _)| path_entry_ids.contains_key(target_id))
        .map(|(target_id, label)| {
            (
                target_id.clone(),
                label.clone(),
                lookup_label(label_timestamps, target_id).cloned().unwrap_or_default(),
            )
        })
        .collect();

    let mut parent_id = path_without_labels.last().and_then(|entry| entry.id().cloned());
    let mut label_entries = Vec::new();
    for (target_id, label, label_timestamp) in labels_to_write {
        let label_entry = SessionEntry::Known(KnownSessionEntry::Label(LabelEntry {
            id: generate_id_for_ids(path_entry_ids)?,
            parent_id: parent_id.clone(),
            timestamp: label_timestamp,
            target_id,
            label: Some(label),
        }));
        if let Some(id) = label_entry.id() {
            path_entry_ids.insert(id.to_owned(), ());
        }
        parent_id = label_entry.id().cloned();
        label_entries.push(label_entry);
    }
    Ok(label_entries)
}

// =============================================================================
// SessionManager
// =============================================================================
