//! Entry-based acceptance checks from `runtime-mailbox-transcript.ts`.
use super::session_control_db::{ControlDbError, RuntimeMailboxAcceptanceCheck, RuntimeMailboxStoreRef};
use super::session_manager::{KnownSessionEntry, SessionEntry, SessionManager};
use pi_js_compat::js_json::{self, JsString, JsValue};
use std::sync::Arc;

pub const RUNTIME_MAILBOX_ACCEPTANCE_CUSTOM_TYPE: &str = "runtime_mailbox_acceptance";

/// Persisted refs are raw JS values; null throws and missing properties remain undefined.
pub fn mailbox_store_refs_equal(left: &JsValue, right: &JsValue) -> Result<bool, ControlDbError> {
    if !strict_equal(property(left, "sessionPath")?, property(right, "sessionPath")?) {
        return Ok(false);
    }
    Ok(strict_equal(
        property(left, "messageId")?,
        property(right, "messageId")?,
    ))
}

/// Take a snapshot before entering SQLite. Only dead claims need to validate these receipts.
pub fn snapshot_mailbox_acceptance(session: &SessionManager) -> Arc<RuntimeMailboxAcceptanceCheck> {
    let receipts: Vec<_> = session.loaded_entries().filter_map(entry_mailbox_store_refs).collect();
    Arc::new(move |expected| accepts_receipt(&receipts, expected))
}

/// Check all loaded entries, including entries that are no longer on the active branch.
pub fn is_mailbox_store_ref_accepted(
    entries: &[SessionEntry],
    expected: &RuntimeMailboxStoreRef,
) -> Result<bool, ControlDbError> {
    let receipts: Vec<_> = entries.iter().filter_map(entry_mailbox_store_refs).collect();
    accepts_receipt(&receipts, expected)
}

/// Message IDs of every mailbox message the entries accepted, under any session path.
pub fn accepted_mailbox_message_ids(entries: &[SessionEntry]) -> std::collections::HashSet<JsString> {
    entries
        .iter()
        .filter_map(entry_mailbox_store_refs)
        .filter_map(|refs| refs.as_array().cloned())
        .flatten()
        .filter_map(|reference| reference.get("messageId").and_then(JsValue::as_string).cloned())
        .collect()
}

fn accepts_receipt(receipts: &[JsValue], expected: &RuntimeMailboxStoreRef) -> Result<bool, ControlDbError> {
    let expected = js_json::to_value(expected).map_err(|error| ControlDbError::new(error.to_string()))?;
    for refs in receipts {
        let refs = match refs {
            JsValue::Null => continue,
            JsValue::Array(refs) => refs,
            _ => return Err(ControlDbError::new("Runtime mailbox store refs must be an array")),
        };
        for reference in refs {
            if mailbox_store_refs_equal(reference, &expected)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn entry_mailbox_store_refs(entry: &SessionEntry) -> Option<JsValue> {
    if entry.entry_type() == "message" {
        return entry.message_mailbox_store_refs().cloned();
    }
    if entry.custom_type()? != RUNTIME_MAILBOX_ACCEPTANCE_CUSTOM_TYPE {
        return None;
    }
    let known = entry.known()?;
    let KnownSessionEntry::Custom(custom) = known.as_ref() else {
        return None;
    };
    custom.data.as_ref()?.get("mailboxStoreRefs").cloned()
}

fn property<'a>(value: &'a JsValue, key: &str) -> Result<Option<&'a JsValue>, ControlDbError> {
    match value {
        JsValue::Null => Err(ControlDbError::new(format!(
            "Cannot read properties of null (reading '{key}')"
        ))),
        JsValue::Object(object) => Ok(object.get(&JsString::from(key))),
        _ => Ok(None),
    }
}

fn strict_equal(left: Option<&JsValue>, right: Option<&JsValue>) -> bool {
    match (left, right) {
        (None, None) | (Some(JsValue::Null), Some(JsValue::Null)) => true,
        (Some(JsValue::String(left)), Some(JsValue::String(right))) => left == right,
        (Some(JsValue::Bool(left)), Some(JsValue::Bool(right))) => left == right,
        (Some(JsValue::Number(left)), Some(JsValue::Number(right))) => left == right,
        (Some(left @ JsValue::Object(_)), Some(right @ JsValue::Object(_)))
        | (Some(left @ JsValue::Array(_)), Some(right @ JsValue::Array(_))) => std::ptr::eq(left, right),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gap_control_store_raw_receipt_equality_preserves_utf16_and_js_properties() {
        for (left, right, expected) in [
            ("{}", "{}", true),
            ("7", "false", true),
            (
                r#"{"sessionPath":"x"}"#,
                r#"{"sessionPath":"x","messageId":null}"#,
                false,
            ),
            (
                r#"{"sessionPath":"\ud800","messageId":"\udfff","\ud800":7}"#,
                r#"{"sessionPath":"\ud800","messageId":"\udfff"}"#,
                true,
            ),
            (
                r#"{"sessionPath":"\ud800","messageId":"a"}"#,
                r#"{"sessionPath":"�","messageId":"a"}"#,
                false,
            ),
            (
                r#"{"sessionPath":{},"messageId":0}"#,
                r#"{"sessionPath":{},"messageId":0}"#,
                false,
            ),
            (
                r#"{"sessionPath":"x","messageId":"1"}"#,
                r#"{"sessionPath":"x","messageId":1}"#,
                false,
            ),
        ] {
            let left = js_json::parse_lossless(left).unwrap();
            let right = js_json::parse_lossless(right).unwrap();
            assert_eq!(mailbox_store_refs_equal(&left, &right).unwrap(), expected);
        }
        let wire = r#"{"sessionPath":"\ud800","messageId":"\udfff","\ud800":7,"\ufffd":8}"#;
        let raw = js_json::parse_lossless(wire).unwrap();
        assert_eq!(js_json::stringify_lossless(&raw), wire.replace("\\ufffd", "�"));
        assert_eq!(raw["sessionPath"].as_string().unwrap().units(), [0xd800]);
        assert_eq!(raw["messageId"].as_string().unwrap().units(), [0xdfff]);
        assert_eq!(
            mailbox_store_refs_equal(&JsValue::Null, &raw).unwrap_err().message(),
            "Cannot read properties of null (reading 'sessionPath')"
        );
        assert_eq!(
            mailbox_store_refs_equal(&raw, &JsValue::Null).unwrap_err().message(),
            "Cannot read properties of null (reading 'sessionPath')"
        );
    }
}
