use super::*;

/// Imported object: exactly one editable UTF-16/JSON authority, including unknown fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UnknownSessionEntry(pub JsObject);
impl From<Map<String, Value>> for UnknownSessionEntry {
    fn from(fields: Map<String, Value>) -> Self {
        Self(
            fields
                .into_iter()
                .map(|(key, value)| (key.into(), JsValue::from(value)))
                .collect(),
        )
    }
}
impl std::ops::Deref for UnknownSessionEntry {
    type Target = JsObject;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for UnknownSessionEntry {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl<'de> Deserialize<'de> for UnknownSessionEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        pi_js_compat::js_json::deserialize_object(deserializer).map(Self)
    }
}
impl Serialize for UnknownSessionEntry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        pi_js_compat::js_json::serialize_object(&self.0, serializer)
    }
}

/// One session entry. Unknown `type` values are preserved as raw JSON objects.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum SessionEntry {
    Known(KnownSessionEntry),
    Unknown(UnknownSessionEntry),
}
impl<'de> Deserialize<'de> for SessionEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        UnknownSessionEntry::deserialize(deserializer).map(Self::Unknown)
    }
}

impl SessionEntry {
    /// A transient typed projection; imported objects remain the sole stored authority.
    /// Consumers read entries through this view, never by matching `Known` directly.
    pub fn known(&self) -> Option<Cow<'_, KnownSessionEntry>> {
        match self {
            Self::Known(entry) => Some(Cow::Borrowed(entry)),
            Self::Unknown(_) if self.entry_type() == "message" => self
                .as_message()
                .map(|entry| Cow::Owned(KnownSessionEntry::Message(entry.into_owned()))),
            Self::Unknown(object) => pi_js_compat::js_json::from_value(&JsValue::Object(object.0.clone()))
                .ok()
                .map(Cow::Owned),
        }
    }

    pub fn entry_type(&self) -> JsString {
        match self {
            Self::Known(KnownSessionEntry::Message(_)) => "message".into(),
            Self::Known(KnownSessionEntry::ThinkingLevelChange(_)) => "thinking_level_change".into(),
            Self::Known(KnownSessionEntry::ModelChange(_)) => "model_change".into(),
            Self::Known(KnownSessionEntry::Compaction(_)) => "compaction".into(),
            Self::Known(KnownSessionEntry::BranchSummary(_)) => "branch_summary".into(),
            Self::Known(KnownSessionEntry::Custom(_)) => "custom".into(),
            Self::Known(KnownSessionEntry::CustomMessage(_)) => "custom_message".into(),
            Self::Known(KnownSessionEntry::Label(_)) => "label".into(),
            Self::Known(KnownSessionEntry::SessionInfo(_)) => "session_info".into(),
            Self::Unknown(object) => object
                .get("type")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_default(),
        }
    }

    pub fn id(&self) -> Option<&JsString> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::ThinkingLevelChange(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::ModelChange(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::Compaction(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::BranchSummary(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::Custom(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::CustomMessage(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::Label(entry)) => Some(&entry.id),
            Self::Known(KnownSessionEntry::SessionInfo(entry)) => Some(&entry.id),
            Self::Unknown(object) => object.get("id").and_then(JsValue::as_string),
        }
    }

    pub fn parent_id(&self) -> Option<&JsString> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::ThinkingLevelChange(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::ModelChange(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::Compaction(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::BranchSummary(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::Custom(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::CustomMessage(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::Label(entry)) => entry.parent_id.as_ref(),
            Self::Known(KnownSessionEntry::SessionInfo(entry)) => entry.parent_id.as_ref(),
            Self::Unknown(object) => object.get("parentId").and_then(JsValue::as_string),
        }
    }

    pub fn timestamp(&self) -> Option<&JsString> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::ThinkingLevelChange(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::ModelChange(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::Compaction(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::BranchSummary(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::Custom(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::CustomMessage(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::Label(entry)) => Some(&entry.timestamp),
            Self::Known(KnownSessionEntry::SessionInfo(entry)) => Some(&entry.timestamp),
            Self::Unknown(object) => object.get("timestamp").and_then(JsValue::as_string),
        }
    }

    /// Read receipts only from entries that qualify for the typed message projection.
    pub(crate) fn message_mailbox_store_refs(&self) -> Option<&JsValue> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => {
                entry.mailbox_store_refs.as_ref().map(PersistedJsonValue::as_value)
            }
            Self::Unknown(object) if self.entry_type() == "message" => {
                let refs = object.get("mailboxStoreRefs")?;
                self.id()?;
                self.timestamp()?;
                object.get("message")?.as_object()?;
                Some(refs)
            }
            _ => None,
        }
    }

    pub fn as_message(&self) -> Option<Cow<'_, SessionMessageEntry>> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => Some(Cow::Borrowed(entry)),
            Self::Unknown(_) if self.entry_type() == "message" => Some(Cow::Owned(SessionMessageEntry {
                id: self.id()?.clone(),
                parent_id: self.parent_id().cloned(),
                timestamp: self.timestamp()?.clone(),
                message: Box::new(self.message()?.into_owned()),
                mailbox_store_refs: self.message_mailbox_store_refs().cloned().map(PersistedJsonValue),
            })),
            _ => None,
        }
    }

    pub fn as_compaction(&self) -> Option<Cow<'_, CompactionEntry>> {
        match self {
            Self::Known(KnownSessionEntry::Compaction(entry)) => Some(Cow::Borrowed(entry)),
            Self::Unknown(object) if self.entry_type() == "compaction" => {
                pi_js_compat::js_json::from_value(&JsValue::Object(object.0.clone()))
                    .ok()
                    .map(Cow::Owned)
            }
            _ => None,
        }
    }

    pub(crate) fn custom_type(&self) -> Option<&JsString> {
        match self {
            Self::Known(KnownSessionEntry::Custom(entry)) => Some(&entry.custom_type),
            Self::Unknown(object) if self.entry_type() == "custom" => object.get("customType")?.as_string(),
            _ => None,
        }
    }

    pub fn as_custom_message(&self) -> Option<Cow<'_, CustomMessageEntry>> {
        match self {
            Self::Known(KnownSessionEntry::CustomMessage(entry)) => Some(Cow::Borrowed(entry)),
            Self::Unknown(object) if self.entry_type() == "custom_message" => {
                pi_js_compat::js_json::from_value(&JsValue::Object(object.0.clone()))
                    .ok()
                    .map(Cow::Owned)
            }
            _ => None,
        }
    }

    pub fn as_label(&self) -> Option<Cow<'_, LabelEntry>> {
        match self {
            Self::Known(KnownSessionEntry::Label(entry)) => Some(Cow::Borrowed(entry)),
            Self::Unknown(object) if self.entry_type() == "label" => {
                pi_js_compat::js_json::from_value(&JsValue::Object(object.0.clone()))
                    .ok()
                    .map(Cow::Owned)
            }
            _ => None,
        }
    }

    /// Typed view of a `message` record's message, raw objects included.
    pub fn message(&self) -> Option<Cow<'_, AgentMessage>> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => Some(Cow::Borrowed(entry.message.as_ref())),
            Self::Unknown(object) if self.entry_type() == "message" => {
                let message = object.get("message")?.as_object()?;
                Some(Cow::Owned(project_agent_message(message)))
            }
            _ => None,
        }
    }

    /// Borrow the original fields of an imported entry, or serialize a typed entry once.
    pub fn object(&self) -> Cow<'_, JsObject> {
        match self {
            Self::Unknown(object) => Cow::Borrowed(&object.0),
            Self::Known(_) => {
                let value = pi_js_compat::js_json::to_value(self).expect("known record serializes losslessly");
                let JsValueParts::Object(object) = value.into_parts() else {
                    unreachable!("known record is an object")
                };
                Cow::Owned(object)
            }
        }
    }

    pub(in crate::core::session_manager) fn object_mut(&mut self) -> &mut JsObject {
        if let Self::Known(_) = self {
            let value = pi_js_compat::js_json::to_value(self).expect("known record serializes losslessly");
            let JsValueParts::Object(object) = value.into_parts() else {
                unreachable!("known record is an object")
            };
            *self = Self::Unknown(UnknownSessionEntry(object));
        }
        let Self::Unknown(object) = self else {
            unreachable!("record converted to raw authority")
        };
        &mut object.0
    }

    pub(in crate::core::session_manager) fn set_parent_id(&mut self, parent_id: Option<JsString>) {
        self.object_mut()
            .insert("parentId".into(), parent_id.map_or(JsValue::Null, JsValue::String));
    }

    pub(in crate::core::session_manager) fn set_id_parent(&mut self, id: JsString, parent_id: Option<JsString>) {
        let object = self.object_mut();
        object.insert("id".into(), JsValue::String(id));
        object.insert("parentId".into(), parent_id.map_or(JsValue::Null, JsValue::String));
    }

    pub(in crate::core::session_manager) fn set_hook_role_to_custom(&mut self) {
        if self.entry_type() != "message" {
            return;
        }
        if let Some(message) = self.object_mut().get_mut("message").and_then(JsValue::as_object_mut)
            && message.get("role").and_then(JsValue::as_string) == Some(&JsString::from("hookMessage"))
        {
            message.insert("role".into(), JsValue::String("custom".into()));
        }
    }
}

/// Typed view of a persisted `message` object. Source messages are untyped JSON, so an
/// object that does not fit a `Message` role variant keeps its exact object as `Custom`.
fn project_agent_message(message: &JsObject) -> AgentMessage {
    pi_js_compat::js_json::from_value(&JsValue::Object(message.clone()))
        .unwrap_or_else(|_| AgentMessage::Custom(message.clone()))
}

/// Header or entry as read from a session file.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum FileEntry {
    Header(SessionHeader),
    Entry(SessionEntry),
    /// JSON.parse accepts non-record values; preserve them without a fabricated object.
    Json(PersistedJsonValue),
}
impl<'de> Deserialize<'de> for FileEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        if !matches!(value, JsValue::Object(_)) {
            return Ok(Self::Json(PersistedJsonValue(value)));
        }
        let fields = value.into_object().expect("checked object");
        if fields.get("type").and_then(JsValue::as_string) == Some(&JsString::from("session")) {
            Ok(Self::Header(SessionHeader { fields }))
        } else {
            Ok(Self::Entry(SessionEntry::Unknown(UnknownSessionEntry(fields))))
        }
    }
}

impl FileEntry {
    pub fn entry(&self) -> Option<&SessionEntry> {
        match self {
            Self::Header(_) | Self::Json(_) => None,
            Self::Entry(entry) => Some(entry),
        }
    }
}
