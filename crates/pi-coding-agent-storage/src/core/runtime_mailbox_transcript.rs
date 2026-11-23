//! Entry-based acceptance checks from `runtime-mailbox-transcript.ts`.
use super::session_control_db::{ControlDbError, RuntimeMailboxStoreRef};
use super::session_manager::{KnownSessionEntry, SessionEntry};
use pi_js_compat::js_json::{self, JsString, JsValue};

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

/// Check all loaded entries, including entries that are no longer on the active branch.
pub fn is_mailbox_store_ref_accepted(
    entries: &[SessionEntry],
    expected: &RuntimeMailboxStoreRef,
) -> Result<bool, ControlDbError> {
    let expected = js_json::to_value(expected).map_err(|error| ControlDbError::new(error.to_string()))?;
    for entry in entries {
        let Some(refs) = entry_mailbox_store_refs(entry) else {
            continue;
        };
        let refs = match refs {
            JsValue::Null => continue,
            JsValue::Array(refs) => refs,
            _ => return Err(ControlDbError::new("Runtime mailbox store refs must be an array")),
        };
        for reference in &refs {
            if mailbox_store_refs_equal(reference, &expected)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn entry_mailbox_store_refs(entry: &SessionEntry) -> Option<JsValue> {
    let entry = entry.known()?;
    match entry.as_ref() {
        KnownSessionEntry::Message(message) => message.mailbox_store_refs.as_ref().map(|refs| refs.as_value().clone()),
        KnownSessionEntry::Custom(custom)
            if custom.custom_type == JsString::from(RUNTIME_MAILBOX_ACCEPTANCE_CUSTOM_TYPE) =>
        {
            custom
                .data
                .as_ref()
                .and_then(|data| data.get("mailboxStoreRefs").cloned())
        }
        _ => None,
    }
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
