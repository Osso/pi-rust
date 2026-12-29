use super::*;

fn serialize_entries(entries: &[FileEntry]) -> Result<Vec<u8>, SessionManagerError> {
    let mut content = Vec::new();
    for entry in entries {
        let line = serialize_session_entry_for_persistence(entry)?;
        writeln!(content, "{line}").map_err(|error| SessionManagerError::new(error.to_string()))?;
    }
    Ok(content)
}

fn links_to_recovered_entry(entry: &SessionEntry) -> bool {
    if entry.parent_id().is_some_and(is_legacy_alias) {
        return true;
    }
    match entry {
        SessionEntry::Known(KnownSessionEntry::Compaction(record)) => is_legacy_alias(&record.first_kept_entry_id),
        SessionEntry::Known(KnownSessionEntry::BranchSummary(record)) => is_legacy_alias(&record.from_id),
        SessionEntry::Known(KnownSessionEntry::Label(record)) => is_legacy_alias(&record.target_id),
        _ => false,
    }
}

// Appending a link to an in-memory alias alone would leave a dangling reference on disk.
// Unlike the tolerant history reader, a rewrite must not discard an unreadable line.
fn read_history_for_rewrite(path: &JsString) -> Result<Vec<FileEntry>, SessionManagerError> {
    let file = File::open(encode_node_utf8(path)).map_err(|cause| filesystem_error(&cause, "open", path))?;
    let mut entries = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|cause| filesystem_error(&cause, "read", path))?;
        if !line.trim().is_empty() {
            entries.push(parse_session_file_entry(line)?);
        }
    }
    if !entries.first().is_some_and(is_valid_session_header) {
        return Err(error(JsString::from("Invalid session header in ") + path));
    }
    normalize_entry_ids(&mut entries, false);
    Ok(entries)
}

impl SessionManager {
    pub(super) fn set_label(&mut self, target_id: &JsString, label: &JsString, timestamp: &JsString) {
        if let Some(existing) = self.labels_by_id.iter_mut().find(|(id, _)| id == target_id) {
            existing.1 = label.to_owned();
        } else {
            self.labels_by_id.push((target_id.to_owned(), label.to_owned()));
        }
        if let Some(existing) = self.label_timestamps_by_id.iter_mut().find(|(id, _)| id == target_id) {
            existing.1 = timestamp.to_owned();
        } else {
            self.label_timestamps_by_id
                .push((target_id.to_owned(), timestamp.to_owned()));
        }
    }

    pub(super) fn remove_label(&mut self, target_id: &JsString) {
        self.labels_by_id.retain(|(id, _)| id != target_id);
        self.label_timestamps_by_id.retain(|(id, _)| id != target_id);
    }

    pub(super) fn label(&self, target_id: &JsString) -> Option<&JsString> {
        self.labels_by_id
            .iter()
            .find(|(id, _)| id == target_id)
            .map(|(_, label)| label)
    }

    pub(super) fn rewrite_file(&self) -> Result<(), SessionManagerError> {
        self.rewrite_file_with_entries(&self.file_entries)
    }

    pub(super) fn rewrite_file_with_entries(&self, entries: &[FileEntry]) -> Result<(), SessionManagerError> {
        if !self.persist {
            return Ok(());
        }
        let Some(session_file) = self.session_file.as_ref() else {
            return Ok(());
        };
        let content = serialize_entries(entries)?;
        // A full disk or a kill during the write must not cost the saved history.
        let path = encode_node_utf8(session_file);
        crate::utils::atomic_file::replace_file_atomically(std::path::Path::new(&path), &content, None)
            .map_err(|cause| filesystem_error(&cause, "open", session_file))
    }

    pub(super) fn write_new_file(file_path: &JsString, entries: &[FileEntry]) -> Result<(), SessionManagerError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(encode_node_utf8(file_path))
            .map_err(|cause| filesystem_error(&cause, "open", file_path))?;
        file.write_all(&serialize_entries(entries)?)
            .map_err(|cause| filesystem_error(&cause, "write", file_path))
    }

    pub(super) fn has_conversation(&self) -> bool {
        self.file_entries.iter().any(|entry| match entry {
            FileEntry::Header(_) | FileEntry::Json(_) => false,
            FileEntry::Entry(entry) => entry.message().is_some_and(|message| {
                let role = message.role();
                role == "user" || role == "assistant"
            }),
        })
    }

    pub(super) fn append_to_file(
        &mut self,
        session_file: &JsString,
        entry: &SessionEntry,
    ) -> Result<(), SessionManagerError> {
        if self.unterminated_session_file.as_ref() == Some(session_file) {
            terminate_trailing_line(session_file)?;
            self.unterminated_session_file = None;
        }
        let line = serialize_session_entry_for_persistence(&FileEntry::Entry(entry.clone()))?;
        // No `create`: a transcript removed under this process (archive, delete) must fail the
        // append instead of being recreated without its header.
        let mut file = OpenOptions::new()
            .append(true)
            .open(encode_node_utf8(session_file))
            .map_err(|cause| filesystem_error(&cause, "open", session_file))?;
        writeln!(file, "{line}").map_err(|cause| filesystem_error(&cause, "write", session_file))?;
        Ok(())
    }

    pub(super) fn persist_entry(&mut self, entry: &SessionEntry) -> Result<(), SessionManagerError> {
        if !self.persist {
            return Ok(());
        }
        let Some(session_file) = self.session_file.clone() else {
            return Ok(());
        };
        if self.flushed && links_to_recovered_entry(entry) {
            let mut history = read_history_for_rewrite(&session_file)?;
            history.push(FileEntry::Entry(entry.clone()));
            self.rewrite_file_with_entries(&history)?;
        } else if self.flushed {
            self.append_to_file(&session_file, entry)?;
        } else if self.has_conversation() {
            Self::write_new_file(&session_file, &self.file_entries)?;
            self.flushed = true;
        }
        Ok(())
    }

    pub(super) fn append_entry(&mut self, entry: &SessionEntry) -> Result<JsString, SessionManagerError> {
        let affects_info = affects_session_info(entry);
        if affects_info {
            self.initialize_session_info_accumulator()?;
        }
        let id = entry.id().unwrap_or_else(|| empty_js_string()).to_owned();
        if entry.entry_type() == "message" {
            self.message_identities.insert(id.clone(), AgentMessageIdentity::new());
        }
        let previous_leaf = self.leaf_id.clone();
        self.file_entries.push(FileEntry::Entry(entry.clone()));
        let position = self.file_entries.len() - 1;
        self.by_id.insert(id.clone(), position);
        self.leaf_id = Some(id.clone());
        if let Err(error) = self.persist_entry(entry) {
            self.file_entries.pop();
            self.by_id.remove(&id);
            if entry.entry_type() == "message" {
                self.message_identities.remove(&id);
            }
            self.leaf_id = previous_leaf;
            return Err(error);
        }
        if affects_info {
            if let Some(accumulator) = &mut self.session_info_accumulator {
                apply_session_info_entry(accumulator, entry);
            }
            self.write_metadata_snapshot()?;
        }
        Ok(id)
    }

    pub(super) fn rewrite_updated_compaction_entry(
        &self,
        entry_id: &JsString,
        summary: JsString,
    ) -> Result<(), SessionManagerError> {
        if !self.persist || !self.flushed {
            return self.rewrite_file();
        }
        let Some(session_file) = self.session_file.as_ref() else {
            return self.rewrite_file();
        };
        let mut entries = read_history_for_rewrite(session_file)?;
        // Only the full record has resolved links into the omitted prefix.
        let record = entries.iter_mut().find_map(|record| match record {
            FileEntry::Entry(entry) if entry.id() == Some(entry_id) && entry.entry_type() == "compaction" => {
                Some(entry)
            }
            _ => None,
        });
        let record = record.ok_or_else(|| error(JsString::from("Missing persisted compaction ") + entry_id))?;
        appending::replace_compaction_summary(record.object_mut(), summary);
        self.rewrite_file_with_entries(&entries)
    }
}
