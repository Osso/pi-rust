use super::*;
use std::io;

fn serialize_entries(entries: &[FileEntry]) -> Result<Vec<u8>, SessionManagerError> {
    let mut content = Vec::new();
    for entry in entries {
        let line = serialize_session_entry_for_persistence(entry)?;
        writeln!(content, "{line}").map_err(|error| SessionManagerError::new(error.to_string()))?;
    }
    Ok(content)
}

fn open_append_file(path: &JsString) -> io::Result<File> {
    // No `create`: an archived or deleted transcript must not be recreated without its header.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        // Windows append-only handles cannot truncate. Exclude other writers before seeking.
        const FILE_SHARE_READ: u32 = 0x1;
        const FILE_SHARE_DELETE: u32 = 0x4;
        let mut file = OpenOptions::new()
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(encode_node_utf8(path))?;
        file.seek(SeekFrom::End(0))?;
        Ok(file)
    }
    #[cfg(not(windows))]
    OpenOptions::new().append(true).open(encode_node_utf8(path))
}

fn rollback_append(file: &File, original_len: u64, written: usize) -> io::Result<()> {
    if file.metadata()?.len() != original_len + written as u64 {
        return Err(io::Error::other("transcript length changed during append"));
    }
    file.set_len(original_len)
}

fn write_appended_line(file: &mut File, line: &[u8]) -> Result<(), (io::Error, Option<io::Error>)> {
    let mut written = 0;
    let mut original_len = None;
    let cause = loop {
        let remaining = &line[written..];
        match file.write(remaining) {
            Ok(count) if count == remaining.len() => return Ok(()),
            Ok(0) => break io::ErrorKind::WriteZero.into(),
            Ok(count) => {
                // The first short append leaves the cursor immediately after its bytes.
                if written == 0 {
                    original_len = Some(file.stream_position().map(|end| end - count as u64));
                }
                written += count;
            }
            Err(cause) if cause.kind() == io::ErrorKind::Interrupted => continue,
            Err(cause) => break cause,
        }
    };
    let rollback = match original_len {
        Some(len) => len.and_then(|len| rollback_append(file, len, written)),
        None => Ok(()),
    };
    Err((cause, rollback.err()))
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
        let encoded = encode_node_utf8(session_file);
        let path = std::path::Path::new(&encoded);
        let _copy = crate::core::session_history::lock_and_remove_search_copy(path)
            .map_err(|cause| filesystem_error(&cause, "unlink", session_file))?;
        crate::utils::atomic_file::replace_file_atomically(path, &content, None)
            .map_err(|cause| filesystem_error(&cause, "open", session_file))
    }

    pub(super) fn write_new_file(file_path: &JsString, entries: &[FileEntry]) -> Result<(), SessionManagerError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(encode_node_utf8(file_path))
            .map_err(|cause| filesystem_error(&cause, "open", file_path))?;
        file.write_all(&serialize_entries(entries)?).map_err(|cause| {
            // `create_new` would refuse the next attempt. The file is ours and incomplete.
            let _ = std::fs::remove_file(encode_node_utf8(file_path));
            filesystem_error(&cause, "write", file_path)
        })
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
        entries: &[SessionEntry],
    ) -> Result<(), SessionManagerError> {
        if entries.iter().any(links_to_recovered_entry) {
            let mut history = read_history_for_rewrite(session_file)?;
            history.extend(entries.iter().cloned().map(FileEntry::Entry));
            return self.rewrite_file_with_entries(&history);
        }
        if self.unterminated_session_file.as_ref() == Some(session_file) {
            terminate_trailing_line(session_file)?;
            self.unterminated_session_file = None;
        }
        let mut lines = String::new();
        for entry in entries {
            lines.push_str(&serialize_session_entry_for_persistence(&FileEntry::Entry(
                entry.clone(),
            ))?);
            lines.push('\n');
        }
        let mut file =
            open_append_file(session_file).map_err(|cause| filesystem_error(&cause, "open", session_file))?;
        let Err((cause, rollback_error)) = write_appended_line(&mut file, lines.as_bytes()) else {
            return Ok(());
        };
        let write_error = filesystem_error(&cause, "write", session_file);
        if let Some(cause) = rollback_error {
            self.unterminated_session_file = Some(session_file.clone());
            return Err(error(pi_js_compat::js_format!(
                "{}; append rollback failed: {}",
                write_error.message(),
                cause.to_string()
            )));
        }
        Err(write_error)
    }

    /// Runs `append` so that an entry whose write fails stays in memory and is written, in order,
    /// by the next write that works. Without this, a failed write removes the entry again.
    pub fn keeping_unsaved_entries<T>(&mut self, append: impl FnOnce(&mut Self) -> T) -> T {
        let previous = std::mem::replace(&mut self.keep_unsaved_entries, true);
        let result = append(self);
        self.keep_unsaved_entries = previous;
        result
    }

    /// Entries that are in memory only because their write failed.
    pub fn has_unsaved_entries(&self) -> bool {
        !self.unsaved_entries.is_empty()
    }

    /// Writes the entries that earlier writes left in memory.
    pub fn save_unsaved_entries(&mut self) -> Result<(), SessionManagerError> {
        match self.session_file.clone() {
            Some(session_file) if self.has_unsaved_entries() && self.flushed => {
                self.write_unsaved_entries(&session_file)
            }
            Some(session_file) if self.has_unsaved_entries() => self.write_new_session_file(&session_file),
            _ => Ok(()),
        }
    }

    /// Creates the file with every entry of the session.
    pub(super) fn write_new_session_file(&mut self, session_file: &JsString) -> Result<(), SessionManagerError> {
        Self::write_new_file(session_file, &self.file_entries)?;
        self.flushed = true;
        self.unsaved_entries.clear();
        Ok(())
    }

    pub(super) fn write_unsaved_entries(&mut self, session_file: &JsString) -> Result<(), SessionManagerError> {
        if self.unsaved_entries.is_empty() {
            return Ok(());
        }
        let unsaved = self.unsaved_entries.clone();
        self.append_to_file(session_file, &unsaved)?;
        self.unsaved_entries.clear();
        Ok(())
    }

    pub(super) fn persist_entry(&mut self, entry: &SessionEntry) -> Result<(), SessionManagerError> {
        if !self.persist {
            return Ok(());
        }
        let Some(session_file) = self.session_file.clone() else {
            return Ok(());
        };
        if self.flushed {
            self.write_unsaved_entries(&session_file)?;
            self.append_to_file(&session_file, std::slice::from_ref(entry))?;
        } else if self.has_conversation() {
            self.write_new_session_file(&session_file)?;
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
            if self.keep_unsaved_entries {
                self.keep_unsaved_entry(entry, &error);
                return Ok(id);
            }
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
            // The entry is saved; the next snapshot repeats all of this metadata.
            if let Err(error) = self.write_metadata_snapshot() {
                eprintln!(
                    "Session metadata was not updated: {}",
                    encode_node_utf8(error.message())
                );
            }
        }
        Ok(id)
    }

    fn keep_unsaved_entry(&mut self, entry: &SessionEntry, error: &SessionManagerError) {
        eprintln!(
            "Session entry is kept in memory until the session file can be written: {}",
            encode_node_utf8(error.message())
        );
        self.unsaved_entries.push(entry.clone());
        if let Some(accumulator) = &mut self.session_info_accumulator
            && affects_session_info(entry)
        {
            apply_session_info_entry(accumulator, entry);
        }
    }

    pub(super) fn rewrite_updated_compaction_entry(
        &mut self,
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
        entries.extend(self.unsaved_entries.iter().cloned().map(FileEntry::Entry));
        // Only the full record has resolved links into the omitted prefix.
        let record = entries.iter_mut().find_map(|record| match record {
            FileEntry::Entry(entry) if entry.id() == Some(entry_id) && entry.entry_type() == "compaction" => {
                Some(entry)
            }
            _ => None,
        });
        let record = record.ok_or_else(|| error(JsString::from("Missing persisted compaction ") + entry_id))?;
        appending::replace_compaction_summary(record.object_mut(), summary);
        self.rewrite_file_with_entries(&entries)?;
        self.unsaved_entries.clear();
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    use std::process::Command;

    #[test]
    fn failed_session_append_rolls_back_partial_record() {
        const CHILD: &str = "PI_TEST_SESSION_APPEND_FSIZE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            check_append_under_file_size_limit();
            return;
        }

        // SIG_IGN survives exec. Only this child ignores SIGXFSZ and sets RLIMIT_FSIZE.
        let output = Command::new("python3")
            .arg("-c")
            .arg("import os, signal, sys; signal.signal(signal.SIGXFSZ, signal.SIG_IGN); os.execv(sys.argv[1], sys.argv[1:])")
            .arg(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "file-size-limited child exited with {}:\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn check_append_under_file_size_limit() {
        const BLOCK_BOUNDARY: usize = 4096;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let session_file = JsString::from(path.to_str().unwrap());
        fs::write(
            &path,
            b"{\"type\":\"session\",\"version\":3,\"id\":\"fsize\",\"cwd\":\"/\",\"timestamp\":\"2025-01-01T00:00:00Z\"}\n",
        )
        .unwrap();
        let mut session = SessionManager::open(&session_file, None, None).unwrap();
        let original_leaf = session.append_thinking_level_change(&"low".into()).unwrap();
        let original = fs::read(&path).unwrap();
        let entry = SessionEntry::Known(KnownSessionEntry::Custom(CustomEntry {
            id: "rejected".into(),
            parent_id: Some(original_leaf.clone()),
            timestamp: "2025-01-01T00:00:01Z".into(),
            custom_type: "file-size-limit".into(),
            data: Some(JsValue::String("x".repeat(BLOCK_BOUNDARY).into())),
        }));
        let json = serialize_session_entry_for_persistence(&FileEntry::Entry(entry.clone())).unwrap();
        let limit = getrlimit(Resource::Fsize);
        for (case, max_size) in [
            ("inside JSON at the block boundary", BLOCK_BOUNDARY),
            ("immediately before the newline", original.len() + json.len()),
            ("before any bytes", original.len()),
        ] {
            setrlimit(
                Resource::Fsize,
                Rlimit {
                    current: Some(max_size as u64),
                    maximum: limit.maximum,
                },
            )
            .unwrap();
            let result = session.append_entry(&entry);
            setrlimit(Resource::Fsize, limit).unwrap();

            let error = result.unwrap_err();
            assert!(error.to_string().contains("EFBIG"), "{case}: {error}");
            assert_eq!(fs::read(&path).unwrap(), original, "{case}");
            assert_eq!(session.get_leaf_id(), Some(&original_leaf), "{case}");
        }

        let retry = session.append_custom_entry(&"after-error".into(), None).unwrap();
        let reopened = SessionManager::open(&session_file, None, None).unwrap();
        assert_eq!(reopened.get_entries().len(), 2);
        assert_eq!(reopened.get_leaf_id(), Some(&retry));
        assert_eq!(reopened.get_leaf_entry().unwrap().parent_id(), Some(&original_leaf));

        let saved = fs::read(&path).unwrap();
        setrlimit(
            Resource::Fsize,
            Rlimit {
                current: Some(saved.len() as u64),
                maximum: limit.maximum,
            },
        )
        .unwrap();
        let unsaved = session.keeping_unsaved_entries(|session| {
            ["first", "second"].map(|name| session.append_custom_entry(&name.into(), None).unwrap())
        });
        let synced = session.fsync();
        let retried = session.save_unsaved_entries();
        setrlimit(Resource::Fsize, limit).unwrap();

        assert!(synced.is_err() && retried.is_err() && session.has_unsaved_entries());
        assert_eq!(fs::read(&path).unwrap(), saved);
        let last = session.append_custom_entry(&"third".into(), None).unwrap();
        assert!(!session.has_unsaved_entries());
        let reopened = SessionManager::open(&session_file, None, None).unwrap();
        let ids: Vec<_> = reopened
            .get_entries()
            .iter()
            .filter_map(|entry| entry.id().cloned())
            .collect();
        assert_eq!(ids, [vec![original_leaf, retry], unsaved.to_vec(), vec![last]].concat());
    }
}
