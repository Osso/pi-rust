//! Incremental JSON-lines reading of runner artifacts across partial writes.

use super::*;

pub(crate) struct JsonLineCursor {
    fragments: Vec<u8>,
    offset: u64,
}

impl JsonLineCursor {
    pub(crate) fn new() -> Self {
        Self {
            fragments: Vec::new(),
            offset: 0,
        }
    }
}

/// `readNewJsonLines`: complete lines only; a malformed complete line throws
/// like `JSON.parse`.
pub(crate) fn read_new_json_lines(
    path: &JsString,
    cursor: &mut JsonLineCursor,
    byte_limit: Option<usize>,
) -> Result<Vec<Value>, JsString> {
    Ok(read_json_line_chunk(path, cursor, byte_limit)?.values)
}

#[derive(Default)]
pub(in super::super) struct JsonLineReadResult {
    pub(in super::super) values: Vec<Value>,
    pub(in super::super) has_unread_bytes: bool,
}

pub(in super::super) fn read_json_line_chunk(
    path: &JsString,
    cursor: &mut JsonLineCursor,
    byte_limit: Option<usize>,
) -> Result<JsonLineReadResult, JsString> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = match std::fs::File::open(js_json::encode_node_utf8(path)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(JsonLineReadResult::default()),
        Err(error) => return Err(error.to_string().into()),
    };
    let size = file
        .metadata()
        .map_err(|error| JsString::from(error.to_string()))?
        .len();
    if size <= cursor.offset {
        return Ok(JsonLineReadResult::default());
    }
    let unread = (size - cursor.offset) as usize;
    let count = byte_limit.map_or(unread, |limit| limit.min(unread));
    file.seek(SeekFrom::Start(cursor.offset))
        .map_err(|error| JsString::from(error.to_string()))?;
    let mut data = vec![0; count];
    let count = file
        .read(&mut data)
        .map_err(|error| JsString::from(error.to_string()))?;
    cursor.offset += count as u64;
    let values = consume_json_line_bytes(cursor, &data[..count])?;
    Ok(JsonLineReadResult {
        values,
        has_unread_bytes: cursor.offset < size,
    })
}

fn consume_json_line_bytes(cursor: &mut JsonLineCursor, chunk: &[u8]) -> Result<Vec<Value>, JsString> {
    let mut values = Vec::new();
    let mut line_start = 0;
    for (index, byte) in chunk.iter().enumerate() {
        if *byte != b'\n' {
            continue;
        }
        let mut line = std::mem::take(&mut cursor.fragments);
        line.extend_from_slice(&chunk[line_start..index]);
        line_start = index + 1;
        if !line.is_empty() {
            let text = String::from_utf8_lossy(&line);
            values.push(
                js_json::parse_lossless(text.as_ref()).map_err(pi_js_compat::js_json::JsonParseError::into_message)?,
            );
        }
    }
    cursor.fragments.extend_from_slice(&chunk[line_start..]);
    Ok(values)
}
