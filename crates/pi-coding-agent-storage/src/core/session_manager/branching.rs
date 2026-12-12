use super::*;
use std::collections::HashSet;

impl SessionManager {
    /// Walk from an entry to the root, returning the path in root-first order.
    pub fn get_branch(&self, from_id: Option<&JsString>) -> Vec<SessionEntry> {
        let mut path: Vec<_> = self.branch_from_leaf(from_id).cloned().collect();
        path.reverse();
        path
    }

    /// Borrow the selected branch from `from_id` or the current leaf toward the root.
    pub fn branch_from_leaf(&self, from_id: Option<&JsString>) -> impl Iterator<Item = &SessionEntry> {
        let start_id = from_id.or(self.leaf_id.as_ref()).filter(|id| !id.is_empty());
        let first = start_id.and_then(|id| self.get_entry(id));
        let mut seen = HashSet::new();
        std::iter::successors(first, move |&entry| {
            let parent_id = entry.parent_id().filter(|id| !id.is_empty())?;
            if !seen.insert(parent_id) {
                return None;
            }
            self.get_entry(parent_id)
        })
    }

    pub fn build_context_entries(&self) -> Vec<SessionEntry> {
        let entries = self.get_entries();
        let leaf = match self.leaf_id.as_ref() {
            Some(id) => LeafSelection::Id(id),
            None => LeafSelection::None,
        };
        build_context_entries(&entries, leaf)
    }

    pub fn build_session_context(&self) -> SessionContext {
        let entries = self.get_entries();
        let leaf = match self.leaf_id.as_ref() {
            Some(id) => LeafSelection::Id(id),
            None => LeafSelection::None,
        };
        build_session_context(&entries, leaf)
    }

    /// Associates the entry with the exact message object persisted by an Agent listener.
    pub fn bind_message_identity(
        &mut self,
        entry_id: &JsString,
        identity: AgentMessageIdentity,
    ) -> Result<(), SessionManagerError> {
        if self
            .get_entry(entry_id)
            .is_none_or(|entry| entry.entry_type() != "message")
        {
            return Err(error(JsString::from("Message entry not found: ") + entry_id));
        }
        self.message_identities.insert(entry_id.clone(), identity);
        Ok(())
    }

    pub fn message_entry_id(&self, identity: &AgentMessageIdentity) -> Option<&JsString> {
        self.message_identities
            .iter()
            .find_map(|(id, candidate)| (candidate == identity && self.by_id.contains_key(id)).then_some(id))
    }

    /// Stored messages retain their reference; generated context objects get fresh identities.
    pub fn build_session_context_with_identities(&self) -> (SessionContext, Vec<AgentMessageIdentity>) {
        let entries = self.get_entries();
        let leaf = self.leaf_id.as_ref().map_or(LeafSelection::None, LeafSelection::Id);
        let (context, origins) = build_session_context_projection(&entries, leaf);
        let identities = origins
            .into_iter()
            .map(|origin| match origin {
                Some(id) => self
                    .message_identities
                    .get(&id)
                    .expect("stored message identity")
                    .clone(),
                None => AgentMessageIdentity::new(),
            })
            .collect();
        (context, identities)
    }

    pub fn get_header(&self) -> Option<&SessionHeader> {
        self.file_entries.iter().find_map(|entry| match entry {
            FileEntry::Header(header) => Some(header),
            FileEntry::Entry(_) | FileEntry::Json(_) => None,
        })
    }

    pub(super) fn header(&self) -> Option<SessionHeader> {
        self.get_header().cloned()
    }

    pub fn get_entries(&self) -> Vec<SessionEntry> {
        self.file_entries
            .iter()
            .filter_map(|entry| match entry {
                FileEntry::Entry(entry) => Some(entry.clone()),
                FileEntry::Header(_) | FileEntry::Json(_) => None,
            })
            .collect()
    }

    pub fn get_tree(&self) -> Vec<SessionTreeNode> {
        build_session_tree(&self.get_entries(), &self.labels_by_id, &self.label_timestamps_by_id)
    }

    pub(super) fn has_context_ancestry(&self, entry_id: &JsString) -> bool {
        let mut current = self.get_entry(entry_id);
        while let Some(entry) = current {
            if entry.entry_type() == "compaction"
                || entry
                    .object()
                    .get("parentId")
                    .is_some_and(|parent_id| matches!(parent_id, JsValue::Null))
            {
                return true;
            }
            let Some(parent_id) = entry.parent_id() else {
                return false;
            };
            current = self.get_entry(parent_id);
        }
        false
    }

    pub(super) fn load_full_history_for_entry(&mut self, entry_id: &JsString) -> Result<(), SessionManagerError> {
        if !self.has_active_slice || self.has_context_ancestry(entry_id) {
            return Ok(());
        }
        let Some(session_file) = self.session_file.clone() else {
            return Ok(());
        };
        let file_entries = load_entries_from_file(&session_file)?;
        let leaf_id = self.leaf_id.clone();
        self.file_entries = file_entries;
        self.build_index();
        self.has_active_slice = false;
        self.leaf_id = leaf_id;
        Ok(())
    }

    pub fn branch(&mut self, branch_from_id: &JsString) -> Result<(), SessionManagerError> {
        self.load_full_history_for_entry(branch_from_id)?;
        if !self.by_id.contains_key(branch_from_id) {
            return Err(error(JsString::from("Entry ") + branch_from_id + " not found"));
        }
        self.leaf_id = Some(branch_from_id.to_owned());
        Ok(())
    }

    pub fn reset_leaf(&mut self) {
        self.leaf_id = None;
    }

    pub fn branch_with_summary(
        &mut self,
        branch_from_id: Option<&JsString>,
        summary: &JsString,
        details: Option<JsValue>,
        from_hook: Option<bool>,
    ) -> Result<JsString, SessionManagerError> {
        if let Some(branch_from_id) = branch_from_id {
            self.load_full_history_for_entry(branch_from_id)?;
        }
        if let Some(branch_from_id) = branch_from_id
            && !self.by_id.contains_key(branch_from_id)
        {
            return Err(error(JsString::from("Entry ") + branch_from_id + " not found"));
        }
        let from_id = self.leaf_id.clone().unwrap_or_else(|| "root".into());
        let entry = SessionEntry::Known(KnownSessionEntry::BranchSummary(BranchSummaryEntry {
            id: generate_id(&self.by_id)?,
            parent_id: branch_from_id.cloned(),
            timestamp: Self::timestamp(),
            from_id,
            summary: summary.to_owned(),
            details,
            extra: PersistedJsonObject::default(),
            from_hook,
        }));
        self.append_entry(&entry)
    }

    /// Read an entry from persisted history, including entries before the active slice.
    pub fn read_history_entry(&mut self, entry_id: &JsString) -> Result<Option<&SessionEntry>, SessionManagerError> {
        self.load_full_history_for_entry(entry_id)?;
        Ok(self.get_entry(entry_id))
    }

    /// Materialize a branch from a read-only snapshot, without writing to the source.
    pub fn persist_snapshot_branch(
        mut self,
        cwd: &JsString,
        leaf_id: Option<&JsString>,
    ) -> Result<Self, SessionManagerError> {
        if self.persist || self.session_file.is_none() {
            return Err(error("Expected a read-only persisted session snapshot"));
        }
        self.cwd = cwd.clone();
        self.persist = true;
        if let Some(leaf_id) = leaf_id {
            self.create_branched_session(leaf_id)?;
        } else {
            self.new_session(Some(NewSessionOptions {
                parent_session: self.session_file.clone(),
                ..NewSessionOptions::default()
            }))?;
        }
        self.persist_for_recovery()?;
        Ok(self)
    }

    /// Create a new session file containing only the path to `leaf_id`.
    pub fn create_branched_session(&mut self, leaf_id: &JsString) -> Result<Option<JsString>, SessionManagerError> {
        self.load_full_history_for_entry(leaf_id)?;
        let previous_session_file = self.session_file.clone();
        let path = self.get_branch(Some(leaf_id));
        if path.is_empty() {
            return Err(error(JsString::from("Entry ") + leaf_id + " not found"));
        }
        let path_without_labels = rechain_path_without_labels(&path);

        let new_session_id: JsString = uuidv7().into();
        let timestamp = Self::timestamp();
        let new_session_file = fork_session_file_path(&self.session_dir, &timestamp, &new_session_id);
        let header = SessionHeader::new(
            new_session_id.clone(),
            timestamp,
            Some(self.cwd.clone()),
            if self.persist { previous_session_file } else { None },
        );

        let mut path_entry_ids = entry_id_set(&path_without_labels);
        let label_entries = build_branch_label_entries(
            &self.labels_by_id,
            &self.label_timestamps_by_id,
            &path_without_labels,
            &mut path_entry_ids,
        )?;
        self.install_branched_entries(header, path_without_labels, label_entries, new_session_id);
        self.persist_branched_session(new_session_file)
    }

    /// Switches a persisted manager to the branched file; it is written once it has a conversation.
    fn persist_branched_session(
        &mut self,
        new_session_file: JsString,
    ) -> Result<Option<JsString>, SessionManagerError> {
        if !self.persist {
            return Ok(None);
        }
        self.session_file = Some(new_session_file.clone());
        if self.has_conversation() {
            self.rewrite_file()?;
            self.flushed = true;
        } else {
            self.flushed = false;
        }
        Ok(Some(new_session_file))
    }

    pub(super) fn install_branched_entries(
        &mut self,
        header: SessionHeader,
        path_without_labels: Vec<SessionEntry>,
        label_entries: Vec<SessionEntry>,
        new_session_id: JsString,
    ) {
        let mut file_entries = vec![FileEntry::Header(header)];
        file_entries.extend(path_without_labels.into_iter().map(FileEntry::Entry));
        file_entries.extend(label_entries.into_iter().map(FileEntry::Entry));
        self.file_entries = file_entries;
        self.has_active_slice = false;
        self.session_id = new_session_id;
        self.reset_session_name_state();
        self.build_index();
    }

    /// Persist the current session before its first assistant response.
    pub fn persist_for_recovery(&mut self) -> Result<(), SessionManagerError> {
        if !self.persist || self.session_file.is_none() || self.flushed {
            return Ok(());
        }
        let Some(session_file) = self.session_file.clone() else {
            return Ok(());
        };
        Self::write_entries(&session_file, &self.file_entries, true)?;
        self.flushed = true;
        Ok(())
    }

    /// Synchronize the recipient transcript before the caller commits mailbox delivery.
    /// This does not claim or acknowledge any mailbox row.
    pub fn fsync(&self) -> Result<(), SessionManagerError> {
        let path = self
            .session_file
            .as_ref()
            .ok_or_else(|| error("Cannot fsync an in-memory session"))?;
        OpenOptions::new()
            .write(true)
            .open(encode_node_utf8(path))
            .and_then(|file| file.sync_all())
            .map_err(format_session_error)
    }
}
