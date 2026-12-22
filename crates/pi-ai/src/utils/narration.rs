//! Public Anthropic narration: visible reply prose inside signed thinking blocks.

use std::borrow::Cow;

use pi_js_compat::{base64::atob, js_json::JsString};
use serde::Deserialize;

/// The signature that Pi keeps for an `openai-responses` reasoning item. When Claude answers behind
/// that API, `encrypted_content` is the Claude signature.
#[derive(Deserialize)]
struct ResponsesReasoningItem<'a> {
    #[serde(borrow)]
    encrypted_content: Cow<'a, str>,
}

/// Identify narration using protobuf envelope fields 2 -> 1 -> 8.
/// Signatures use the approved opaque Unicode-scalar boundary.
pub fn is_server_narration_signature(signature: Option<&str>) -> bool {
    let Some(signature) = signature.filter(|signature| !signature.is_empty()) else {
        return false;
    };
    let reasoning_item = serde_json::from_str::<ResponsesReasoningItem>(signature).ok();
    let signature = reasoning_item.map_or_else(|| signature.into(), |item| item.encrypted_content);
    let Ok(bytes) = atob(&JsString::from(signature.as_ref())) else {
        return false;
    };
    let Some(envelope) = read_protobuf_field(&bytes, 2) else {
        return false;
    };
    let Some(header) = read_protobuf_field(envelope, 1) else {
        return false;
    };
    let Some(kind) = read_protobuf_field(header, 8) else {
        return false;
    };
    // TextDecoder removes an initial UTF-8 BOM; other non-ASCII bytes cannot equal this literal.
    kind.strip_prefix(b"\xef\xbb\xbf").unwrap_or(kind) == b"narration"
}

fn read_protobuf_varint(bytes: &[u8], mut offset: usize) -> Option<(u64, usize)> {
    let mut value = 0;
    for shift in (0..35).step_by(7) {
        let byte = *bytes.get(offset)?;
        offset += 1;
        value += u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some((value, offset));
        }
    }
    None
}

fn read_protobuf_field(bytes: &[u8], field: u32) -> Option<&[u8]> {
    let mut offset = 0;
    while offset < bytes.len() {
        let (key, end) = read_protobuf_varint(bytes, offset)?;
        offset = end;
        // JavaScript bitwise operations narrow protobuf keys to u32.
        let key = key as u32;
        match key & 7 {
            0 => offset = read_protobuf_varint(bytes, offset)?.1,
            1 => offset = offset.checked_add(8)?,
            5 => offset = offset.checked_add(4)?,
            2 => {
                let (length, start) = read_protobuf_varint(bytes, offset)?;
                let end = start.checked_add(usize::try_from(length).ok()?)?;
                let value = bytes.get(start..end)?;
                if key >> 3 == field {
                    return Some(value);
                }
                offset = end;
            }
            _ => return None,
        }
    }
    None
}
