use super::*;

impl SessionManager {
    pub fn append_message(&mut self, message: AgentMessage) -> Result<JsString, SessionManagerError> {
        self.append_message_with_mailbox_store_refs(message, None)
    }

    pub fn append_message_with_mailbox_store_refs(
        &mut self,
        message: AgentMessage,
        mailbox_store_refs: Option<&[super::super::session_control_db::RuntimeMailboxStoreRef]>,
    ) -> Result<JsString, SessionManagerError> {
        let mailbox_store_refs = mailbox_store_refs
            .map(|refs| {
                let json = serde_json::to_string(refs).map_err(format_session_error)?;
                pi_js_compat::js_json::parse_lossless(&json)
                    .map(PersistedJsonValue)
                    .map_err(format_session_error)
            })
            .transpose()?;
        let entry = SessionEntry::Known(KnownSessionEntry::Message(SessionMessageEntry {
            mailbox_store_refs,
            id: generate_id(&self.by_id)?,
            parent_id: self.leaf_id.clone(),
            timestamp: Self::timestamp(),
            message: Box::new(message),
        }));
        self.append_entry(&entry)
    }

    pub fn append_thinking_level_change(&mut self, thinking_level: &JsString) -> Result<JsString, SessionManagerError> {
        let entry = SessionEntry::Known(KnownSessionEntry::ThinkingLevelChange(ThinkingLevelChangeEntry {
            id: generate_id(&self.by_id)?,
            parent_id: self.leaf_id.clone(),
            timestamp: Self::timestamp(),
            thinking_level: thinking_level.to_owned(),
        }));
        self.append_entry(&entry)
    }

    pub fn append_model_change(
        &mut self,
        provider: &JsString,
        model_id: &JsString,
    ) -> Result<JsString, SessionManagerError> {
        let entry = SessionEntry::Known(KnownSessionEntry::ModelChange(ModelChangeEntry {
            id: generate_id(&self.by_id)?,
            parent_id: self.leaf_id.clone(),
            timestamp: Self::timestamp(),
            provider: provider.to_owned(),
            model_id: model_id.to_owned(),
        }));
        self.append_entry(&entry)
    }

    /// Append a compaction summary entry.
    pub fn append_compaction(
        &mut self,
        summary: &JsString,
        first_kept_entry_id: &JsString,
        tokens_before: f64,
        options: CompactionAppendOptions,
    ) -> Result<JsString, SessionManagerError> {
        let entry = SessionEntry::Known(KnownSessionEntry::Compaction(CompactionEntry {
            id: generate_id(&self.by_id)?,
            parent_id: self.leaf_id.clone(),
            timestamp: Self::timestamp(),
            summary: summary.to_owned(),
            first_kept_entry_id: first_kept_entry_id.to_owned(),
            tokens_before,
            extra: PersistedJsonObject::default(),
            duration_ms: options.duration_ms,
            details: options.details.map(Box::new),
            provider_native: options.provider_native.map(|value| {
                Box::new(pi_js_compat::js_json::to_value(&value).expect("provider context serializes losslessly"))
            }),
            from_hook: options.from_hook,
            first_kept_entry_index: None,
        }));
        self.append_entry(&entry)
    }

    /// Update a compaction summary in place and rewrite the file.
    pub fn update_compaction_summary(
        &mut self,
        entry_id: &JsString,
        summary: &JsString,
    ) -> Result<(), SessionManagerError> {
        let position = *self
            .by_id
            .get(entry_id)
            .ok_or_else(|| error(JsString::from("Entry ") + entry_id + " not found"))?;
        let is_compaction = self.file_entries[position]
            .entry()
            .is_some_and(|entry| entry.entry_type() == "compaction");
        if !is_compaction {
            return Err(not_compaction_error(entry_id));
        }
        let trimmed = summary.trim();
        if trimmed.is_empty() {
            return Err(error("Compaction summary must be non-empty"));
        }
        let previous = self.file_entries[position].clone();
        let FileEntry::Entry(entry) = &mut self.file_entries[position] else {
            return Err(not_compaction_error(entry_id));
        };
        if entry.entry_type() != "compaction" {
            return Err(not_compaction_error(entry_id));
        }
        replace_compaction_summary(entry.object_mut(), trimmed);
        let updated_entry = self.file_entries[position]
            .entry()
            .cloned()
            .ok_or_else(|| not_compaction_error(entry_id))?;
        if let Err(rewrite_error) = self.rewrite_updated_compaction_entry(&updated_entry) {
            self.file_entries[position] = previous;
            return Err(rewrite_error);
        }
        Ok(())
    }

    pub fn append_custom_entry(
        &mut self,
        custom_type: &JsString,
        data: Option<JsValue>,
    ) -> Result<JsString, SessionManagerError> {
        let entry = SessionEntry::Known(KnownSessionEntry::Custom(CustomEntry {
            custom_type: custom_type.to_owned(),
            data,
            id: generate_id(&self.by_id)?,
            parent_id: self.leaf_id.clone(),
            timestamp: Self::timestamp(),
        }));
        self.append_entry(&entry)
    }

    pub fn append_custom_message_entry(
        &mut self,
        custom_type: &JsString,
        content: CustomMessageContent,
        display: bool,
        details: Option<JsValue>,
    ) -> Result<JsString, SessionManagerError> {
        let entry = SessionEntry::Known(KnownSessionEntry::CustomMessage(CustomMessageEntry {
            custom_type: custom_type.to_owned(),
            content,
            display,
            details,
            id: generate_id(&self.by_id)?,
            parent_id: self.leaf_id.clone(),
            timestamp: Self::timestamp(),
        }));
        self.append_entry(&entry)
    }

    pub fn append_label_change(
        &mut self,
        target_id: &JsString,
        label: Option<&JsString>,
    ) -> Result<JsString, SessionManagerError> {
        if !self.by_id.contains_key(target_id) {
            return Err(error(JsString::from("Entry ") + target_id + " not found"));
        }
        let timestamp = Self::timestamp();
        let entry = SessionEntry::Known(KnownSessionEntry::Label(LabelEntry {
            id: generate_id(&self.by_id)?,
            parent_id: self.leaf_id.clone(),
            timestamp: timestamp.clone(),
            target_id: target_id.to_owned(),
            label: label.cloned(),
        }));
        let id = self.append_entry(&entry)?;
        match label {
            Some(label) if !label.is_empty() => self.set_label(target_id, label, &timestamp),
            _ => self.remove_label(target_id),
        }
        Ok(id)
    }
}

fn not_compaction_error(entry_id: &JsString) -> SessionManagerError {
    error(JsString::from("Entry ") + entry_id + " is not a compaction")
}

/// Sets the summary; a provider-native summary also drops its native details.
fn replace_compaction_summary(object: &mut JsObject, summary: JsString) {
    object.insert("summary".into(), JsValue::String(summary));
    if object
        .get("providerNative")
        .is_some_and(pi_js_compat::js_json::is_truthy)
    {
        object.shift_remove("details");
        object.shift_remove("providerNative");
    }
}
