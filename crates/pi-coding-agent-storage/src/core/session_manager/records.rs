//! Persisted session JSONL records: header, entry types and their lossless serde.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HeaderTag {
    Session,
}

/// The parsed header object is the only stored authority. Mutations update it in place.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionHeader {
    pub fields: JsObject,
}

impl Serialize for SessionHeader {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        pi_js_compat::js_json::serialize_object(&self.fields, serializer)
    }
}

impl<'de> Deserialize<'de> for SessionHeader {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = pi_js_compat::js_json::deserialize_object(deserializer)?;
        if fields.get("type").and_then(JsValue::as_string) != Some(&JsString::from("session")) {
            return Err(serde::de::Error::custom("session header type must be session"));
        }
        Ok(Self { fields })
    }
}

pub(super) fn empty_js_string() -> &'static JsString {
    static EMPTY: std::sync::OnceLock<JsString> = std::sync::OnceLock::new();
    EMPTY.get_or_init(JsString::default)
}

impl SessionHeader {
    pub fn new(id: JsString, timestamp: JsString, cwd: Option<JsString>, parent_session: Option<JsString>) -> Self {
        let mut fields = JsObject::new();
        fields.insert("type".into(), JsValue::String("session".into()));
        fields.insert("version".into(), JsValue::Number(CURRENT_SESSION_VERSION));
        fields.insert("id".into(), JsValue::String(id));
        fields.insert("timestamp".into(), JsValue::String(timestamp));
        if let Some(cwd) = cwd {
            fields.insert("cwd".into(), JsValue::String(cwd));
        }
        if let Some(parent) = parent_session {
            fields.insert("parentSession".into(), JsValue::String(parent));
        }
        Self { fields }
    }
    pub fn id(&self) -> &JsString {
        self.fields
            .get("id")
            .and_then(JsValue::as_string)
            .unwrap_or_else(|| empty_js_string())
    }
    pub fn timestamp(&self) -> &JsString {
        self.fields
            .get("timestamp")
            .and_then(JsValue::as_string)
            .unwrap_or_else(|| empty_js_string())
    }
    pub fn version(&self) -> Option<f64> {
        self.fields.get("version").and_then(JsValue::as_f64)
    }
    pub fn cwd(&self) -> Option<&JsString> {
        self.fields.get("cwd").and_then(JsValue::as_string)
    }
    pub fn parent_session(&self) -> Option<&JsString> {
        self.fields.get("parentSession").and_then(JsValue::as_string)
    }
    pub(super) fn set_version(&mut self, version: f64) {
        self.fields.insert("version".into(), JsValue::Number(version));
    }
}

/// Options for creating a new session.
#[derive(Debug, Clone, Default)]
pub struct NewSessionOptions {
    pub id: Option<JsString>,
    pub parent_session: Option<JsString>,
    pub is_subagent: bool,
    pub subagent_name: Option<JsString>,
}

/// JSON stored at an untyped persistence boundary, retaining UTF-16 strings/keys.
#[derive(Debug, Clone, PartialEq)]
pub struct PersistedJsonValue(pub(super) pi_js_compat::js_json::JsValue);
impl PersistedJsonValue {
    pub(crate) fn as_value(&self) -> &JsValue {
        &self.0
    }

    pub(crate) fn is_null(&self) -> bool {
        matches!(self.0, JsValue::Null)
    }
}
impl Serialize for PersistedJsonValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_lossless(&self.0, serializer)
    }
}
impl<'de> Deserialize<'de> for PersistedJsonValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        JsValue::deserialize(deserializer).map(Self)
    }
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PersistedJsonObject(pi_js_compat::js_json::JsObject);
impl<'de> Deserialize<'de> for PersistedJsonObject {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        pi_js_compat::js_json::deserialize_object(deserializer).map(Self)
    }
}
fn serialize_lossless<S: serde::Serializer>(
    value: &pi_js_compat::js_json::JsValue,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let raw = serde_json::value::RawValue::from_string(pi_js_compat::js_json::stringify_lossless(value))
        .map_err(serde::ser::Error::custom)?;
    raw.serialize(serializer)
}
fn deserialize_receipt_value<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PersistedJsonValue>, D::Error> {
    PersistedJsonValue::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMessageEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub message: Box<AgentMessage>,
    /// Raw persisted receipt value; None omits the key, Some(Null) preserves it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_receipt_value"
    )]
    pub mailbox_store_refs: Option<PersistedJsonValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingLevelChangeEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub thinking_level: JsString,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelChangeEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub provider: JsString,
    pub model_id: JsString,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompactionEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub summary: JsString,
    pub first_kept_entry_id: JsString,
    pub tokens_before: f64,
    pub extra: PersistedJsonObject,
    pub duration_ms: Option<f64>,
    pub details: Option<Box<JsValue>>,
    pub provider_native: Option<Box<JsValue>>,
    pub from_hook: Option<bool>,
    /// Legacy v1 compaction field converted during migration.
    pub first_kept_entry_index: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompactionEntryFields {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub summary: JsString,
    pub first_kept_entry_id: JsString,
    #[serde(serialize_with = "js_number::serialize")]
    pub tokens_before: f64,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub duration_ms: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "pi_js_compat::js_json::deserialize_present"
    )]
    pub details: Option<Box<JsValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_native: Option<Box<JsValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_hook: Option<bool>,
    /// Legacy v1 compaction field converted during migration.
    #[serde(
        rename = "firstKeptEntryIndex",
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    pub first_kept_entry_index: Option<f64>,
}

impl<'de> Deserialize<'de> for CompactionEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let mut object = value
            .as_object()
            .cloned()
            .ok_or_else(|| serde::de::Error::custom("expected summary object"))?;
        let fields: CompactionEntryFields =
            pi_js_compat::js_json::from_value(&value).map_err(serde::de::Error::custom)?;
        for key in [
            "id",
            "parentId",
            "timestamp",
            "summary",
            "firstKeptEntryId",
            "tokensBefore",
            "durationMs",
            "details",
            "providerNative",
            "fromHook",
            "firstKeptEntryIndex",
        ] {
            object.shift_remove(key);
        }
        object.shift_remove("type");
        Ok(Self {
            id: fields.id,
            parent_id: fields.parent_id,
            timestamp: fields.timestamp,
            summary: fields.summary,
            first_kept_entry_id: fields.first_kept_entry_id,
            tokens_before: fields.tokens_before,
            duration_ms: fields.duration_ms,
            details: fields.details,
            provider_native: fields.provider_native,
            from_hook: fields.from_hook,
            first_kept_entry_index: fields.first_kept_entry_index,
            extra: PersistedJsonObject(object),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BranchSummaryEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub from_id: JsString,
    pub summary: JsString,
    pub details: Option<JsValue>,
    pub extra: PersistedJsonObject,
    pub from_hook: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BranchSummaryEntryFields {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub from_id: JsString,
    pub summary: JsString,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "pi_js_compat::js_json::deserialize_present"
    )]
    pub details: Option<JsValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_hook: Option<bool>,
}

impl<'de> Deserialize<'de> for BranchSummaryEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let mut object = value
            .as_object()
            .cloned()
            .ok_or_else(|| serde::de::Error::custom("expected summary object"))?;
        let fields: BranchSummaryEntryFields =
            pi_js_compat::js_json::from_value(&value).map_err(serde::de::Error::custom)?;
        for key in [
            "id",
            "parentId",
            "timestamp",
            "fromId",
            "summary",
            "details",
            "fromHook",
        ] {
            object.shift_remove(key);
        }
        object.shift_remove("type");
        Ok(Self {
            id: fields.id,
            parent_id: fields.parent_id,
            timestamp: fields.timestamp,
            from_id: fields.from_id,
            summary: fields.summary,
            details: fields.details,
            from_hook: fields.from_hook,
            extra: PersistedJsonObject(object),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomEntry {
    pub custom_type: JsString,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "pi_js_compat::js_json::deserialize_present"
    )]
    pub data: Option<JsValue>,
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMessageEntry {
    pub custom_type: JsString,
    pub content: CustomMessageContent,
    pub display: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "pi_js_compat::js_json::deserialize_present"
    )]
    pub details: Option<JsValue>,
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    pub target_id: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfoEntry {
    pub id: JsString,
    pub parent_id: Option<JsString>,
    pub timestamp: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<JsString>,
}

fn insert_serialized<T: Serialize + ?Sized>(
    object: &mut pi_js_compat::js_json::JsObject,
    key: &str,
    value: &T,
) -> Result<(), String> {
    let json = serde_json::to_string(value).map_err(|e| e.to_string())?;
    let parsed = pi_js_compat::js_json::parse_lossless(&json).map_err(|e| e.to_string())?;
    object.insert(key.into(), parsed);
    Ok(())
}
impl CompactionEntry {
    fn lossless_object(&self) -> Result<pi_js_compat::js_json::JsObject, String> {
        let mut object = pi_js_compat::js_json::JsObject::new();
        insert_serialized(&mut object, "id", &self.id)?;
        insert_serialized(&mut object, "parentId", &self.parent_id)?;
        insert_serialized(&mut object, "timestamp", &self.timestamp)?;
        insert_serialized(&mut object, "summary", &self.summary)?;
        insert_serialized(&mut object, "firstKeptEntryId", &self.first_kept_entry_id)?;
        insert_serialized(&mut object, "tokensBefore", &self.tokens_before)?;
        object.extend(self.extra.0.clone());
        if let Some(value) = &self.duration_ms {
            insert_serialized(&mut object, "durationMs", value)?;
        }
        if let Some(value) = &self.details {
            insert_serialized(&mut object, "details", value)?;
        }
        if let Some(value) = &self.provider_native {
            insert_serialized(&mut object, "providerNative", value)?;
        }
        if let Some(value) = &self.from_hook {
            insert_serialized(&mut object, "fromHook", value)?;
        }
        if let Some(value) = &self.first_kept_entry_index {
            insert_serialized(&mut object, "firstKeptEntryIndex", value)?;
        }
        Ok(object)
    }
}
impl Serialize for CompactionEntry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let object = self.lossless_object().map_err(serde::ser::Error::custom)?;
        serialize_lossless(&pi_js_compat::js_json::JsValue::Object(object), serializer)
    }
}
impl BranchSummaryEntry {
    fn lossless_object(&self) -> Result<pi_js_compat::js_json::JsObject, String> {
        let mut object = pi_js_compat::js_json::JsObject::new();
        insert_serialized(&mut object, "id", &self.id)?;
        insert_serialized(&mut object, "parentId", &self.parent_id)?;
        insert_serialized(&mut object, "timestamp", &self.timestamp)?;
        insert_serialized(&mut object, "fromId", &self.from_id)?;
        insert_serialized(&mut object, "summary", &self.summary)?;
        if let Some(value) = &self.details {
            insert_serialized(&mut object, "details", value)?;
        }
        object.extend(self.extra.0.clone());
        if let Some(value) = &self.from_hook {
            insert_serialized(&mut object, "fromHook", value)?;
        }
        Ok(object)
    }
}
impl Serialize for BranchSummaryEntry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let object = self.lossless_object().map_err(serde::ser::Error::custom)?;
        serialize_lossless(&pi_js_compat::js_json::JsValue::Object(object), serializer)
    }
}

/// Closed set of known session entry shapes.
#[derive(Debug, Clone, PartialEq)]
pub enum KnownSessionEntry {
    Message(SessionMessageEntry),
    ThinkingLevelChange(ThinkingLevelChangeEntry),
    ModelChange(ModelChangeEntry),
    Compaction(CompactionEntry),
    BranchSummary(BranchSummaryEntry),
    Custom(CustomEntry),
    CustomMessage(CustomMessageEntry),
    Label(LabelEntry),
    SessionInfo(SessionInfoEntry),
}

impl<'de> Deserialize<'de> for KnownSessionEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsValue::deserialize(deserializer)?;
        let tag = value.get("type").and_then(JsValue::as_string);
        if tag == Some(&JsString::from("message")) {
            return pi_js_compat::js_json::from_value::<SessionMessageEntry>(&value)
                .map(Self::Message)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("thinking_level_change")) {
            return pi_js_compat::js_json::from_value::<ThinkingLevelChangeEntry>(&value)
                .map(Self::ThinkingLevelChange)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("model_change")) {
            return pi_js_compat::js_json::from_value::<ModelChangeEntry>(&value)
                .map(Self::ModelChange)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("compaction")) {
            return pi_js_compat::js_json::from_value::<CompactionEntry>(&value)
                .map(Self::Compaction)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("branch_summary")) {
            return pi_js_compat::js_json::from_value::<BranchSummaryEntry>(&value)
                .map(Self::BranchSummary)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("custom")) {
            return pi_js_compat::js_json::from_value::<CustomEntry>(&value)
                .map(Self::Custom)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("custom_message")) {
            return pi_js_compat::js_json::from_value::<CustomMessageEntry>(&value)
                .map(Self::CustomMessage)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("label")) {
            return pi_js_compat::js_json::from_value::<LabelEntry>(&value)
                .map(Self::Label)
                .map_err(serde::de::Error::custom);
        }
        if tag == Some(&JsString::from("session_info")) {
            return pi_js_compat::js_json::from_value::<SessionInfoEntry>(&value)
                .map(Self::SessionInfo)
                .map_err(serde::de::Error::custom);
        }
        Err(serde::de::Error::custom("unknown session entry type"))
    }
}

impl Serialize for KnownSessionEntry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (tag, json) = match self {
            Self::Message(entry) => ("message", serde_json::to_string(entry)),
            Self::ThinkingLevelChange(entry) => ("thinking_level_change", serde_json::to_string(entry)),
            Self::ModelChange(entry) => ("model_change", serde_json::to_string(entry)),
            Self::Compaction(entry) => ("compaction", serde_json::to_string(entry)),
            Self::BranchSummary(entry) => ("branch_summary", serde_json::to_string(entry)),
            Self::Custom(entry) => ("custom", serde_json::to_string(entry)),
            Self::CustomMessage(entry) => ("custom_message", serde_json::to_string(entry)),
            Self::Label(entry) => ("label", serde_json::to_string(entry)),
            Self::SessionInfo(entry) => ("session_info", serde_json::to_string(entry)),
        };
        let json = json.map_err(serde::ser::Error::custom)?;
        let fields = pi_js_compat::js_json::parse_lossless(&json).map_err(serde::ser::Error::custom)?;
        let pi_js_compat::js_json::JsValueParts::Object(fields) = fields.into_parts() else {
            return Err(serde::ser::Error::custom("session entry must be an object"));
        };
        let mut object = pi_js_compat::js_json::JsObject::new();
        object.insert("type".into(), pi_js_compat::js_json::JsValue::String(tag.into()));
        object.extend(fields);
        serialize_lossless(&pi_js_compat::js_json::JsValue::Object(object), serializer)
    }
}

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

    pub fn as_message(&self) -> Option<Cow<'_, SessionMessageEntry>> {
        match self {
            Self::Known(KnownSessionEntry::Message(entry)) => Some(Cow::Borrowed(entry)),
            Self::Unknown(object) if self.entry_type() == "message" => Some(Cow::Owned(SessionMessageEntry {
                id: self.id()?.clone(),
                parent_id: self.parent_id().cloned(),
                timestamp: self.timestamp()?.clone(),
                message: Box::new(self.message()?.into_owned()),
                mailbox_store_refs: object.get("mailboxStoreRefs").cloned().map(PersistedJsonValue),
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

    pub(crate) fn object(&self) -> Cow<'_, JsObject> {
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

    pub(super) fn object_mut(&mut self) -> &mut JsObject {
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

    pub(super) fn set_parent_id(&mut self, parent_id: Option<JsString>) {
        self.object_mut()
            .insert("parentId".into(), parent_id.map_or(JsValue::Null, JsValue::String));
    }

    pub(super) fn set_id_parent(&mut self, id: JsString, parent_id: Option<JsString>) {
        let object = self.object_mut();
        object.insert("id".into(), JsValue::String(id));
        object.insert("parentId".into(), parent_id.map_or(JsValue::Null, JsValue::String));
    }

    pub(super) fn set_hook_role_to_custom(&mut self) {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionModel {
    pub provider: JsString,
    pub model_id: JsString,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionContext {
    pub messages: Vec<AgentMessage>,
    pub thinking_level: JsString,
    pub model: Option<SessionModel>,
}

/// Which leaf to walk from. `Last` maps `leafId === undefined`, `None` maps
/// `leafId === null`, and `Id` maps a concrete entry id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LeafSelection<'a> {
    #[default]
    Last,
    None,
    Id(&'a JsString),
}

/// Clone, drop and serde are non-recursive; see `session_tree_node`.
#[derive(Debug, PartialEq)]
pub struct SessionTreeNode {
    pub entry: SessionEntry,
    pub children: Vec<SessionTreeNode>,
    pub label: Option<JsString>,
    pub label_timestamp: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub path: JsString,
    pub id: JsString,
    pub cwd: JsString,
    pub name: Option<JsString>,
    pub is_archived: Option<bool>,
    pub parent_session_path: Option<JsString>,
    /// JavaScript Date time value: integral milliseconds or NaN for Invalid Date.
    pub created: f64,
    /// JavaScript Date time value: integral milliseconds or NaN for Invalid Date.
    pub modified: f64,
    pub message_count: usize,
    pub first_message: JsString,
}

/// Progress callback: `(loaded, total)`.
pub type SessionListProgress<'a> = &'a mut dyn FnMut(usize, usize);

/// Selection used by [`SessionManager::fork_from`] for the copied entry range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForkEntrySelection {
    All,
    None,
    From(JsString),
}

/// Optional compaction metadata recorded by [`SessionManager::append_compaction`].
#[derive(Debug, Clone, Default)]
pub struct CompactionAppendOptions {
    pub details: Option<JsValue>,
    pub from_hook: Option<bool>,
    pub duration_ms: Option<f64>,
    pub provider_native: Option<ProviderNativeContext>,
}
