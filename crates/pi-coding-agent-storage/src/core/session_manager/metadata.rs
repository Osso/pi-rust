use super::*;

/// Whether a stored goal is neither completed nor paused.
pub fn is_running_goal(goal_json: Option<&JsString>) -> bool {
    let Some(text) = goal_json else { return false };
    let Ok(value) = pi_js_compat::js_json::parse_lossless(text.to_utf8_lossy()) else {
        return false;
    };
    let present = |key: &str| value.get(key).is_some_and(|value| !value.is_null());
    !present("completedAt") && !present("pausedAt")
}

impl SessionManager {
    pub fn get_metadata_control_db_path(&self) -> Option<&JsString> {
        self.metadata_control_db_path.as_ref()
    }

    /// The control DB and session file when both are set; empty strings count as unset.
    pub(super) fn metadata_target(&self) -> Option<(&JsString, &JsString)> {
        let control_db_path = self.metadata_control_db_path.as_ref().filter(|path| !path.is_empty())?;
        let session_file = self.session_file.as_ref().filter(|path| !path.is_empty())?;
        Some((control_db_path, session_file))
    }

    /// `getSessionGoalJson`.
    pub fn get_session_goal_json(&self) -> Result<Option<JsString>, SessionManagerError> {
        let Some((control_db_path, session_file)) = self.metadata_target() else {
            return Ok(self.in_memory_goal_json.clone());
        };
        read_session_goal(control_db_path, session_file).map_err(control_db_error)
    }

    /// Whether this session has a goal that is neither completed nor paused.
    pub fn has_running_goal(&self) -> Result<bool, SessionManagerError> {
        Ok(is_running_goal(self.get_session_goal_json()?.as_ref()))
    }

    /// `getSessionGoalJsonForSession`.
    pub fn get_session_goal_json_for_session(
        &self,
        session_file: &JsString,
    ) -> Result<Option<JsString>, SessionManagerError> {
        let Some(control_db_path) = self.metadata_control_db_path.as_ref().filter(|path| !path.is_empty()) else {
            return Ok(None);
        };
        read_session_goal(control_db_path, read_session_transcript_path(&resolve(session_file)?))
            .map_err(control_db_error)
    }

    /// `setSessionGoalJson`.
    pub fn set_session_goal_json(&mut self, goal_json: &JsString) -> Result<(), SessionManagerError> {
        let Some((control_db_path, session_file)) = self.metadata_target() else {
            self.in_memory_goal_json = Some(goal_json.to_owned());
            return Ok(());
        };
        let (control_db_path, session_file) = (control_db_path.clone(), session_file.clone());
        self.write_metadata_snapshot()?;
        write_session_goal(&control_db_path, &session_file, Some(goal_json)).map_err(control_db_error)
    }

    /// `clearSessionGoalJson`.
    pub fn clear_session_goal_json(&mut self) -> Result<(), SessionManagerError> {
        let Some((control_db_path, session_file)) = self.metadata_target() else {
            self.in_memory_goal_json = None;
            return Ok(());
        };
        let (control_db_path, session_file) = (control_db_path.clone(), session_file.clone());
        self.write_metadata_snapshot()?;
        write_session_goal(&control_db_path, &session_file, None).map_err(control_db_error)
    }

    /// `readPersistedSessionSettings`.
    pub fn read_persisted_session_settings(&self) -> Result<Option<PersistedSessionSettings>, SessionManagerError> {
        let Some((control_db_path, session_file)) = self.metadata_target() else {
            return Ok(None);
        };
        let sandbox_profile =
            read_session_sandbox_profile(control_db_path, session_file, &self.session_id).map_err(control_db_error)?;
        let network_disabled =
            read_session_network_disabled(control_db_path, session_file, &self.session_id).map_err(control_db_error)?;
        let Some(metadata) = read_session_metadata(control_db_path, session_file).map_err(control_db_error)? else {
            return Ok(None);
        };
        let model = match (metadata.model_provider, metadata.model_id) {
            (Some(provider), Some(model_id)) if !provider.is_empty() && !model_id.is_empty() => {
                Some(PersistedSessionModel {
                    provider: provider.into(),
                    model_id: model_id.into(),
                })
            }
            _ => None,
        };
        Ok(Some(PersistedSessionSettings {
            model,
            sandbox_profile,
            network_disabled,
            thinking_level: metadata.thinking_level.map(Into::into),
        }))
    }

    /// Whether this session's tools run with `PI_COMPUTER_USE=1`: its own flag or the flag of a
    /// session it is a sub-agent of. Read from the control DB on every call, so toggles apply to
    /// the next tool process. An unpersisted session has no flag.
    pub fn is_computer_use_enabled(&self) -> Result<bool, SessionManagerError> {
        let Some((control_db_path, session_file)) = self.metadata_target() else {
            return Ok(false);
        };
        read_session_computer_use(control_db_path, session_file).map_err(control_db_error)
    }

    /// `setSessionModel`.
    pub fn set_session_model(&mut self, provider: &JsString, model_id: &JsString) -> Result<(), SessionManagerError> {
        let Some((control_db_path, session_file)) = self.metadata_target() else {
            return Ok(());
        };
        let (control_db_path, session_file) = (control_db_path.clone(), session_file.clone());
        self.write_metadata_snapshot()?;
        write_session_model(
            &control_db_path,
            &session_file,
            &opaque_metadata(provider)?,
            &opaque_metadata(model_id)?,
        )
        .map_err(control_db_error)
    }

    /// `setSessionThinkingLevel`.
    pub fn set_session_thinking_level(&mut self, thinking_level: &JsString) -> Result<(), SessionManagerError> {
        let Some((control_db_path, session_file)) = self.metadata_target() else {
            return Ok(());
        };
        let (control_db_path, session_file) = (control_db_path.clone(), session_file.clone());
        self.write_metadata_snapshot()?;
        write_session_thinking_level(&control_db_path, &session_file, &opaque_metadata(thinking_level)?)
            .map_err(control_db_error)
    }

    /// Copy an explicit sandbox override from a fork's source transcript.
    pub fn inherit_session_sandbox_profile(
        &mut self,
        control_db_path: Option<&JsString>,
        source_file: &JsString,
        source_id: &JsString,
    ) -> Result<(), SessionManagerError> {
        let Some(db) = control_db_path else {
            return Ok(());
        };
        let source = read_session_transcript_path(&resolve(source_file)?);
        let profile = read_session_sandbox_profile(db, &source, source_id).map_err(control_db_error)?;
        if let Some(profile) = profile {
            self.set_metadata_control_db_path(Some(db), Default::default())?;
            if !self.set_session_sandbox_profile(Some(profile))? {
                return Err(error("Cannot persist fork sandbox profile"));
            }
        }
        Ok(())
    }

    /// `setSessionSandboxProfile`. Returns `false` for an unpersisted session.
    pub fn set_session_sandbox_profile(
        &mut self,
        profile: Option<SandboxProfileName>,
    ) -> Result<bool, SessionManagerError> {
        let Some((control_db_path, session_file)) = self.metadata_target() else {
            return Ok(false);
        };
        let (control_db_path, session_file) = (control_db_path.clone(), session_file.clone());
        self.persist_for_recovery()?;
        self.write_metadata_snapshot()?;
        match profile {
            Some(profile) => write_session_sandbox_profile(&control_db_path, &session_file, &self.session_id, profile)
                .map_err(control_db_error)?,
            None => clear_session_sandbox_profile(&control_db_path, &session_file, &self.session_id)
                .map_err(control_db_error)?,
        }
        Ok(true)
    }

    /// Persists that this session's tools run without network access. Returns `false` for an
    /// unpersisted session.
    pub fn persist_session_network_disabled(&mut self) -> Result<bool, SessionManagerError> {
        let Some((control_db_path, session_file)) = self.metadata_target() else {
            return Ok(false);
        };
        let (control_db_path, session_file) = (control_db_path.clone(), session_file.clone());
        self.persist_for_recovery()?;
        self.write_metadata_snapshot()?;
        write_session_network_disabled(&control_db_path, &session_file, &self.session_id).map_err(control_db_error)?;
        Ok(true)
    }

    /// `setMetadataControlDbPath`.
    pub fn set_metadata_control_db_path(
        &mut self,
        control_db_path: Option<&JsString>,
        options: SetMetadataControlDbPathOptions,
    ) -> Result<(), SessionManagerError> {
        self.metadata_control_db_path = control_db_path.cloned();
        if let Some(index_message_text) = options.index_message_text {
            self.index_message_text = index_message_text;
        }
        self.restore_persisted_metadata()?;
        if let Some(cwd_override) = options.cwd_override.filter(|cwd| !cwd.is_empty()) {
            self.cwd = resolve(&cwd_override)?;
        }
        self.write_metadata_snapshot()
    }

    pub(super) fn restore_persisted_metadata(&mut self) -> Result<(), SessionManagerError> {
        let Some((control_db_path, session_file)) = self.metadata_target() else {
            return Ok(());
        };
        let control_db_path = control_db_path.to_owned();
        let session_file = session_file.to_owned();
        let name_state = read_session_name_state(&control_db_path, &session_file).map_err(control_db_error)?;
        self.session_name = name_state.name;
        self.has_stored_session_name = name_state.has_stored_value;
        let Some(metadata) = read_session_metadata(&control_db_path, &session_file).map_err(control_db_error)? else {
            return Ok(());
        };
        self.cwd = resolve(metadata.cwd)?;
        if metadata.is_subagent != Some(true) {
            return Ok(());
        }
        self.is_subagent = true;
        self.subagent_name = metadata.subagent_name;
        Ok(())
    }

    pub(super) fn reset_session_name_state(&mut self) {
        self.session_name = None;
        self.has_stored_session_name = false;
    }

    /// `setSessionName`: set or clear the display name.
    pub fn set_session_name(
        &mut self,
        name: Option<&JsString>,
        expected_revision: Option<Option<f64>>,
    ) -> Result<SessionNameWriteResult, SessionManagerError> {
        let target = if self.persist { self.metadata_target() } else { None };
        let Some((control_db_path, session_file)) = target else {
            if expected_revision.is_some() {
                return Ok(SessionNameWriteResult {
                    name: self.session_name.clone(),
                    has_stored_value: self.has_stored_session_name,
                    written: false,
                    revision: None,
                });
            }
            self.session_name = normalize_session_name(name);
            self.has_stored_session_name = true;
            return Ok(SessionNameWriteResult {
                name: self.session_name.clone(),
                has_stored_value: true,
                written: true,
                revision: None,
            });
        };
        let control_db_path = control_db_path.to_owned();
        let session_file = session_file.to_owned();
        self.write_metadata_snapshot()?;
        let result =
            write_session_name(&control_db_path, &session_file, name, expected_revision).map_err(control_db_error)?;
        self.session_name = result.name.clone();
        self.has_stored_session_name = result.has_stored_value;
        Ok(result)
    }

    /// Caches the name stored in the control DB, the source of truth, so a rename by another
    /// process shows here. Returns whether the cached name changed. A stored name is never reset
    /// to "never named", so a missing row or NULL name leaves the cache alone.
    pub fn adopt_stored_session_name(&mut self) -> Result<bool, SessionManagerError> {
        let target = if self.persist { self.metadata_target() } else { None };
        let Some((control_db_path, session_file)) = target else {
            return Ok(false);
        };
        let stored = read_session_name_state(control_db_path, session_file).map_err(control_db_error)?;
        if !stored.has_stored_value || (self.has_stored_session_name && stored.name == self.session_name) {
            return Ok(false);
        }
        self.session_name = stored.name;
        self.has_stored_session_name = true;
        Ok(true)
    }

    /// `getSessionName`.
    pub fn get_session_name(&self) -> Option<JsString> {
        self.session_name.clone()
    }

    /// `hasSessionNameState`: whether a name was ever stored (including an explicit clear).
    pub fn has_session_name_state(&self) -> bool {
        self.has_stored_session_name
    }

    pub(super) fn initialize_session_info_accumulator(&mut self) -> Result<(), SessionManagerError> {
        if self.session_info_accumulator.is_some() {
            return Ok(());
        }
        let metadata_target = if self.has_active_slice {
            self.metadata_target().map(|(db, path)| (db.clone(), path.clone()))
        } else {
            None
        };
        let metadata = metadata_target
            .map(|(db, path)| read_session_metadata(db, path).map_err(control_db_error))
            .transpose()?
            .flatten();
        let accumulator = if let Some(metadata) = metadata {
            SessionInfoAccumulator {
                message_count: usize::try_from(metadata.message_count).unwrap_or(0),
                first_message: if metadata.first_message == "(no messages)" {
                    JsString::default()
                } else {
                    metadata.first_message
                },
                last_activity_time: Some(pi_js_compat::date::date_parse(&metadata.modified_at)),
            }
        } else {
            let mut accumulator = SessionInfoAccumulator::default();
            let mut apply = |entry: &FileEntry| {
                if let FileEntry::Entry(entry) = entry {
                    apply_session_info_entry(&mut accumulator, entry);
                }
            };
            match self.session_file.as_ref().filter(|_| self.has_active_slice) {
                Some(session_file) => for_each_entry_in_file(session_file, |entry| apply(&entry))?,
                None => self.file_entries.iter().for_each(apply),
            }
            accumulator
        };
        self.session_info_accumulator = Some(accumulator);
        Ok(())
    }

    pub(super) fn write_metadata_snapshot(&mut self) -> Result<(), SessionManagerError> {
        let Some((control_db_path, session_file)) = self.metadata_target().filter(|_| self.persist) else {
            return Ok(());
        };
        let (control_db_path, session_file) = (control_db_path.clone(), session_file.clone());
        let Some(FileEntry::Header(header)) = self.file_entries.first() else {
            return Ok(());
        };
        let header = header.clone();
        self.initialize_session_info_accumulator()?;
        let accumulator = self
            .session_info_accumulator
            .clone()
            .ok_or_else(|| error("Session info accumulator was not initialized"))?;
        let info = finish_session_info(
            &session_file,
            &header,
            accumulator,
            pi_js_compat::date::time_clip(pi_js_compat::date::js_now_millis()),
        )?;
        let metadata = WritableSessionMetadata {
            session_path: info.path.clone(),
            id: info.id.clone(),
            cwd: self.cwd.clone(),
            name: None,
            parent_session_path: info.parent_session_path.clone(),
            archived_at: None,
            is_archived: info.is_archived,
            is_subagent: Some(self.is_subagent),
            subagent_name: self.subagent_name.clone(),
            model_provider: None,
            model_id: None,
            thinking_level: None,
            created_at: pi_js_compat::date::to_iso_string_value(info.created)?.into(),
            modified_at: pi_js_compat::date::to_iso_string_value(info.modified)?.into(),
            message_count: i64::try_from(info.message_count).unwrap_or(i64::MAX),
            first_message: info.first_message.clone(),
        };
        // A main session without a transcript is one this process is creating; the empty-session
        // sweep needs its owner recorded with the row.
        if self.is_subagent || exists_sync(&session_file) {
            write_session_metadata(&control_db_path, &metadata)
        } else {
            write_claimed_session_metadata(&control_db_path, &metadata, std::process::id())
        }
        .map_err(control_db_error)
    }
}
