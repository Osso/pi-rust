use super::*;

impl SessionManager {
    /// Create a persisted session, creating the session directory when needed.
    pub fn create(
        cwd: &JsString,
        session_dir: Option<&JsString>,
        options: Option<NewSessionOptions>,
    ) -> Result<Self, SessionManagerError> {
        let dir = match session_dir.filter(|dir| !dir.is_empty()) {
            Some(dir) => resolve(dir)?,
            None => get_default_session_dir(cwd, None)?,
        };
        Self::new(cwd, &dir, None, true, options, None)
    }

    /// Open a specific session file.
    pub fn open(
        path: &JsString,
        session_dir: Option<&JsString>,
        cwd_override: Option<&JsString>,
    ) -> Result<Self, SessionManagerError> {
        Self::open_with_control_db(path, session_dir, cwd_override, None)
    }

    /// Open with an explicit metadata database, restoring its state before applying the cwd override.
    pub fn open_with_control_db(
        path: &JsString,
        session_dir: Option<&JsString>,
        cwd_override: Option<&JsString>,
        control_db_path: Option<&JsString>,
    ) -> Result<Self, SessionManagerError> {
        let resolved_path = read_session_transcript_path(&resolve(path)?);
        assert_unarchived_session_file(&resolved_path)?;
        let header = read_session_header(&resolved_path);
        let cwd = match cwd_override {
            Some(cwd) => cwd.to_owned(),
            None => header
                .as_ref()
                .and_then(|header| header.cwd().cloned())
                .map_or_else(current_cwd, Ok)?,
        };
        let dir = match session_dir.filter(|dir| !dir.is_empty()) {
            Some(dir) => resolve(dir)?,
            None => node_dirname(&resolved_path),
        };
        let mut manager = Self::new(&cwd, &dir, Some(&resolved_path), true, None, control_db_path)?;
        if let Some(cwd_override) = cwd_override.filter(|cwd| !cwd.is_empty()) {
            manager.cwd = resolve(cwd_override)?;
        }
        Ok(manager)
    }

    /// Inspect a transcript without restoration, migration writes or metadata mutation.
    pub fn open_read_only(path: &JsString, session_dir: Option<&JsString>) -> Result<Self, SessionManagerError> {
        Self::open_read_only_with_control_db(path, session_dir, None)
    }

    /// Inspect a transcript using the supplied database for cwd only, without attaching it.
    pub fn open_read_only_with_control_db(
        path: &JsString,
        session_dir: Option<&JsString>,
        control_db_path: Option<&JsString>,
    ) -> Result<Self, SessionManagerError> {
        let source = read_session_transcript_path(&resolve(path)?);
        let indexed_cwd = read_indexed_session_cwd(control_db_path, &source)?;
        let loaded = load_session_file_entries(&source, indexed_cwd.is_some())?;
        let Some(FileEntry::Header(header)) = loaded.file_entries.first() else {
            return Err(error(JsString::from("Invalid session file: ") + source));
        };
        let cwd = indexed_cwd
            .as_ref()
            .or(loaded.preceding_cwd.as_ref())
            .or(header.cwd())
            .cloned()
            .map_or_else(current_cwd, Ok)?;
        let id = header.id().clone();
        let dir = session_dir.cloned().unwrap_or_else(|| node_dirname(&source));
        let mut manager = Self::new(&cwd, &dir, None, false, None, None)?;
        manager.session_file = Some(source);
        manager.session_id = id;
        manager.file_entries = loaded.file_entries;
        migrate_to_current_version(&mut manager.file_entries)?;
        manager.build_index();
        manager.has_active_slice = loaded.has_active_slice;
        Ok(manager)
    }

    /// Continue the most recent session, or create a new one.
    pub fn continue_recent(cwd: &JsString, session_dir: Option<&JsString>) -> Result<Self, SessionManagerError> {
        let state_root = get_user_state_root()?;
        let control_db_path = get_control_db_path(state_root);
        let dir = match session_dir.filter(|dir| !dir.is_empty()) {
            Some(dir) => resolve(dir)?,
            None => get_default_session_dir(cwd, None)?,
        };
        let filter_cwd = session_dir.is_some() && !uses_default_session_dir_for(cwd, &dir)?;
        let most_recent = find_most_recent_session(&dir, filter_cwd.then_some(cwd), Some(&control_db_path))?;
        Self::new(cwd, &dir, most_recent.as_ref(), true, None, Some(&control_db_path))
    }

    /// Create an in-memory session without file persistence.
    pub fn in_memory(cwd: Option<&JsString>, options: Option<NewSessionOptions>) -> Result<Self, SessionManagerError> {
        Self::new(
            &cwd.cloned().map_or_else(current_cwd, Ok)?,
            &JsString::default(),
            None,
            false,
            options,
            None,
        )
    }

    /// Fork a session into a target project directory.
    pub fn fork_from(
        source_path: &JsString,
        target_cwd: &JsString,
        session_dir: Option<&JsString>,
        options: Option<NewSessionOptions>,
        from_entry: Option<ForkEntrySelection>,
    ) -> Result<Self, SessionManagerError> {
        let resolved_source = resolve(source_path)?;
        let resolved_target_cwd = resolve(target_cwd)?;
        let source_entries = load_fork_source_entries(&resolved_source, from_entry.as_ref())?;
        let dir = match session_dir.filter(|dir| !dir.is_empty()) {
            Some(dir) => resolve(dir)?,
            None => get_default_session_dir(&resolved_target_cwd, None)?,
        };
        fs::create_dir_all(encode_node_utf8(&dir)).map_err(|cause| filesystem_error(&cause, "mkdir", &dir))?;

        let options = options.unwrap_or_default();
        if let Some(id) = options.id.as_ref() {
            assert_valid_session_id(id)?;
        }
        let new_session_id = options.id.clone().unwrap_or_else(|| uuidv7().into());
        let timestamp: JsString = iso_time::now_iso_string().into();
        let new_session_file = fork_session_file_path(&dir, &timestamp, &new_session_id);
        let header = SessionHeader::new(
            new_session_id,
            timestamp,
            Some(resolved_target_cwd.clone()),
            Some(resolved_source),
        );
        write_new_session_header(&new_session_file, &header)?;
        write_fork_entries(&new_session_file, source_entries, from_entry)?;

        let mut manager = Self::new(&resolved_target_cwd, &dir, Some(&new_session_file), true, None, None)?;
        manager.is_subagent = options.is_subagent;
        manager.subagent_name = options
            .subagent_name
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty());
        Ok(manager)
    }

    /// Switch to a different session file (resume and branching).
    pub fn set_session_file(&mut self, session_file: &JsString) -> Result<(), SessionManagerError> {
        let source = read_session_transcript_path(&resolve(session_file)?);
        self.session_file = Some(source.clone());
        assert_unarchived_session_file(&source)?;
        self.reset_session_name_state();
        if exists_sync(&source) {
            self.load_existing_session_file(&source)?;
        } else {
            let id = self.unwritten_session_id(&source)?;
            self.new_session(Some(NewSessionOptions {
                id,
                ..Default::default()
            }))?;
            self.session_file = Some(source);
        }
        Ok(())
    }

    /// The ID in the name of an absent `<timestamp>_<id>.jsonl`: a session without messages has no file.
    /// `None` when its metadata counts messages, because then the transcript is lost and the ID must not name an empty one.
    fn unwritten_session_id(&self, path: &JsString) -> Result<Option<JsString>, SessionManagerError> {
        let db = self.metadata_control_db_path.as_ref().filter(|db| !db.is_empty());
        let metadata = db
            .map(|db| read_session_metadata(db, path).map_err(control_db_error))
            .transpose()?
            .flatten();
        if metadata.is_some_and(|metadata| metadata.message_count > 0) {
            return Ok(None);
        }
        let name = encode_node_utf8(path);
        let id = std::path::Path::new(&name)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.split_once('_'))
            .map(|(_, id)| JsString::from(id));
        Ok(id.filter(|id| assert_valid_session_id(id).is_ok()))
    }

    pub(super) fn load_existing_session_file(&mut self, path: &JsString) -> Result<(), SessionManagerError> {
        let indexed_cwd = read_indexed_session_cwd(self.metadata_control_db_path.as_ref(), path)?;
        let loaded = load_session_file_entries(path, indexed_cwd.is_some())?;
        self.message_identities.clear();
        self.file_entries = loaded.file_entries;
        if self.file_entries.is_empty() {
            return self.recover_empty_session_file(path);
        }

        let Some(header) = self.header() else {
            return Err(error(JsString::from("Session file is not a valid pi session: ") + path));
        };
        let loaded_cwd = loaded.preceding_cwd.filter(|cwd| !cwd.is_empty());
        if let Some(loaded_cwd) = loaded_cwd {
            self.cwd = resolve(&loaded_cwd)?;
        }
        self.session_id = header.id().clone();
        if migrate_to_current_version(&mut self.file_entries)? {
            self.rewrite_file()?;
        }
        self.build_index();
        self.has_active_slice = loaded.has_active_slice;
        self.restore_persisted_metadata()?;
        self.flushed = true;
        self.unterminated_session_file = Some(path.clone());
        self.unsaved_entries.clear();
        Ok(())
    }

    pub(super) fn recover_empty_session_file(&mut self, path: &JsString) -> Result<(), SessionManagerError> {
        let size = fs::metadata(encode_node_utf8(path))
            .map_err(|error| SessionManagerError::new(error.to_string()))?
            .len();
        if size > 0 {
            return Err(error(JsString::from("Session file is not a valid pi session: ") + path));
        }
        let explicit_path = path.to_owned();
        self.new_session(None)?;
        self.session_file = Some(explicit_path);
        self.rewrite_file()?;
        self.flushed = true;
        Ok(())
    }

    /// Start a new session, replacing in-memory state.
    pub fn new_session(&mut self, options: Option<NewSessionOptions>) -> Result<Option<JsString>, SessionManagerError> {
        let options = options.unwrap_or_default();
        if let Some(id) = options.id.as_ref() {
            assert_valid_session_id(id)?;
        }
        self.session_id = options.id.unwrap_or_else(|| uuidv7().into());
        self.is_subagent = options.is_subagent;
        self.subagent_name = options
            .subagent_name
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty());
        self.reset_session_name_state();
        let timestamp: JsString = iso_time::now_iso_string().into();
        let header = SessionHeader::new(
            self.session_id.clone(),
            timestamp.clone(),
            Some(self.cwd.clone()),
            options.parent_session,
        );
        self.reset_entries_to_header(header);

        if self.persist {
            let file_timestamp = timestamp.replace(":", "-").replace(".", "-");
            self.session_file = Some(node_join(
                &self.session_dir,
                file_timestamp + "_" + &self.session_id + ".jsonl",
            ));
        }
        Ok(self.session_file.clone())
    }

    /// Replaces all in-memory entries with `header`, leaving an unflushed empty session.
    fn reset_entries_to_header(&mut self, header: SessionHeader) {
        self.message_identities.clear();
        self.file_entries = vec![FileEntry::Header(header)];
        self.by_id.clear();
        self.labels_by_id.clear();
        self.leaf_id = None;
        self.flushed = false;
        self.unterminated_session_file = None;
        self.unsaved_entries.clear();
        self.has_active_slice = false;
        self.session_info_accumulator = None;
    }

    pub(super) fn build_index(&mut self) {
        self.has_active_slice = false;
        self.session_info_accumulator = None;
        self.by_id.clear();
        self.labels_by_id.clear();
        self.label_timestamps_by_id.clear();
        self.leaf_id = None;
        let mut label_updates = Vec::new();
        for (position, entry) in self.file_entries.iter().enumerate() {
            let FileEntry::Entry(entry) = entry else {
                continue;
            };
            let Some(id) = entry.id() else {
                continue;
            };
            self.by_id.insert(id.to_owned(), position);
            if entry.entry_type() == "message" {
                self.message_identities.entry(id.clone()).or_default();
            }
            self.leaf_id = Some(id.to_owned());
            if let Some(label) = entry.as_label() {
                label_updates.push((
                    label.target_id.clone(),
                    label.label.as_ref().filter(|label| !label.is_empty()).cloned(),
                    label.timestamp.clone(),
                ));
            }
        }
        for (target_id, label, timestamp) in label_updates {
            match label {
                Some(label) => self.set_label(&target_id, &label, &timestamp),
                None => self.remove_label(&target_id),
            }
        }
    }
}
