//! JSONL wire types: eval params, console entries, approval requests, eval results and progress updates.

use super::*;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CanonicalPyrunEvalParams {
    pub code: JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<JsString>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub pi: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pi_bridge: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_console: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum CanonicalPyrunConsoleEntry {
    Text(JsString),
    Leveled { level: JsString, message: JsString },
}

impl<'de> Deserialize<'de> for CanonicalPyrunConsoleEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Value::deserialize(deserializer)?.into_parts() {
            JsValueParts::String(text) => Ok(Self::Text(text)),
            JsValueParts::Object(entries) => {
                let level = entries
                    .get("level")
                    .and_then(Value::as_string)
                    .cloned()
                    .ok_or_else(|| serde::de::Error::custom("console level must be a string"))?;
                let message = entries
                    .get("message")
                    .and_then(Value::as_string)
                    .cloned()
                    .ok_or_else(|| serde::de::Error::custom("console message must be a string"))?;
                Ok(Self::Leveled { level, message })
            }
            _ => Err(serde::de::Error::custom(
                "console entry must be text or a leveled message",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanonicalPyrunApprovalRequest {
    pub args: Value,
    pub id: JsString,
    pub summary: JsString,
    pub tool: JsString,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CanonicalPyrunEvalResult {
    pub approval: Option<CanonicalPyrunApprovalRequest>,
    pub console: Option<Vec<CanonicalPyrunConsoleEntry>>,
    pub error: Option<JsString>,
    pub executed: Option<JsString>,
    pub result_type: JsString,
    pub value: Option<Value>,
    /// Original runner object. Final messages cross the proxy and artifact wire unchanged.
    pub raw: Option<Value>,
}

fn deserialize_optional_value<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

#[derive(Serialize)]
struct CanonicalPyrunEvalResultRef<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    approval: &'a Option<CanonicalPyrunApprovalRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: &'a Option<JsString>,
    #[serde(skip_serializing_if = "Option::is_none")]
    executed: &'a Option<JsString>,
    #[serde(rename = "type")]
    result_type: &'a JsString,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: &'a Option<Value>,
    // Replay appends console to synthesized results; runner objects keep their raw order.
    #[serde(skip_serializing_if = "Option::is_none")]
    console: &'a Option<Vec<CanonicalPyrunConsoleEntry>>,
}

#[derive(Deserialize)]
struct CanonicalPyrunEvalResultFields {
    #[serde(default)]
    approval: Option<CanonicalPyrunApprovalRequest>,
    #[serde(default)]
    console: Option<Vec<CanonicalPyrunConsoleEntry>>,
    #[serde(default)]
    error: Option<JsString>,
    #[serde(default)]
    executed: Option<JsString>,
    #[serde(rename = "type")]
    result_type: JsString,
    #[serde(default, deserialize_with = "deserialize_optional_value")]
    value: Option<Value>,
}

impl Serialize for CanonicalPyrunEvalResult {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if let Some(raw) = &self.raw {
            return raw.serialize(serializer);
        }
        CanonicalPyrunEvalResultRef {
            approval: &self.approval,
            error: &self.error,
            executed: &self.executed,
            result_type: &self.result_type,
            value: &self.value,
            console: &self.console,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CanonicalPyrunEvalResult {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = Value::deserialize(deserializer)?;
        let fields = js_json::from_value::<CanonicalPyrunEvalResultFields>(&raw).map_err(serde::de::Error::custom)?;
        Ok(Self {
            approval: fields.approval,
            console: fields.console,
            error: fields.error,
            executed: fields.executed,
            result_type: fields.result_type,
            value: fields.value,
            raw: Some(raw),
        })
    }
}

/// Progress messages keep their source key order because the extension forwards
/// them verbatim as tool-result details.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CanonicalPyrunProgressUpdate {
    pub raw: Value,
}

impl CanonicalPyrunProgressUpdate {
    pub fn message_type(&self) -> JsString {
        self.raw
            .get("type")
            .and_then(Value::as_string)
            .cloned()
            .unwrap_or_default()
    }

    pub fn method(&self) -> Option<&JsString> {
        self.raw.get("method").and_then(Value::as_string)
    }

    pub fn message(&self) -> Option<&JsString> {
        self.raw.get("message").and_then(Value::as_string)
    }

    pub fn text(&self) -> Option<&JsString> {
        self.raw.get("text").and_then(Value::as_string)
    }

    pub fn output(&self) -> Option<&JsString> {
        self.raw.get("output").and_then(Value::as_string)
    }

    pub fn status(&self) -> Option<&JsString> {
        self.raw.get("status").and_then(Value::as_string)
    }

    pub fn params(&self) -> Option<&Value> {
        self.raw.get("params")
    }

    pub fn value(&self) -> Option<&Value> {
        self.raw.get("value")
    }

    pub fn with_text(&self, text: JsString) -> Self {
        let mut raw = self.raw.clone();
        if let Some(object) = raw.as_object_mut() {
            object.insert("text".into(), Value::String(text));
        }
        Self { raw }
    }
}
