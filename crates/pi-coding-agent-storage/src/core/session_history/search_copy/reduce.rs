//! The search still tests and decodes the original bytes for every candidate.

use serde::Deserialize;
use serde_json::value::RawValue;

/// Copy the chain fields and the values inspected by the history tools' `entry_text`.
/// Keep the original when the projection does not recognize the stored form.
pub(super) fn reduce(line: &[u8], output: &mut Vec<u8>) {
    let start = output.len();
    if project_line(line, output).is_none() {
        output.truncate(start);
        output.extend_from_slice(line);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record<'a> {
    #[serde(rename = "type", borrow)]
    kind: &'a RawValue,
    #[serde(borrow)]
    id: Option<&'a RawValue>,
    #[serde(borrow)]
    parent_id: Option<&'a RawValue>,
    #[serde(borrow)]
    timestamp: Option<&'a RawValue>,
    #[serde(borrow)]
    custom_type: Option<&'a RawValue>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    #[serde(borrow)]
    summary: Option<&'a RawValue>,
}

fn project_line(line: &[u8], output: &mut Vec<u8>) -> Option<()> {
    let text = std::str::from_utf8(line).ok()?;
    let record = read_object::<Record<'_>>(text)?;
    output.extend_from_slice(b"{\"type\":");
    output.extend_from_slice(record.kind.get().as_bytes());
    write_field(output, b"id", record.id);
    write_field(output, b"parentId", record.parent_id);
    write_field(output, b"timestamp", record.timestamp);
    write_field(output, b"customType", record.custom_type);
    match record.kind.get() {
        "\"message\"" => project_message(record.message?.get(), output)?,
        "\"custom_message\"" => write_content(output, record.content?)?,
        "\"compaction\"" | "\"branch_summary\"" => write_field(output, b"summary", record.summary),
        "\"session\""
        | "\"custom\""
        | "\"model_change\""
        | "\"thinking_level_change\""
        | "\"label\""
        | "\"session_info\"" => (),
        _ => return None,
    }
    // Chain extraction on the projection must take the same parser path as the transcript.
    super::super::super::session_manager::parse_entry_skeleton(line)?;
    output.push(b'}');
    Some(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message<'a> {
    #[serde(borrow)]
    role: &'a RawValue,
    #[serde(borrow)]
    tool_name: Option<&'a RawValue>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    #[serde(borrow)]
    command: Option<&'a RawValue>,
    #[serde(borrow)]
    output: Option<&'a RawValue>,
    #[serde(borrow)]
    summary: Option<&'a RawValue>,
}

fn project_message(raw: &str, output: &mut Vec<u8>) -> Option<()> {
    let message = read_object::<Message<'_>>(raw)?;
    output.extend_from_slice(b",\"message\":{\"role\":");
    output.extend_from_slice(message.role.get().as_bytes());
    match message.role.get() {
        "\"bashExecution\"" => {
            write_field(output, b"command", message.command);
            write_field(output, b"output", message.output);
        }
        "\"branchSummary\"" | "\"compactionSummary\"" => write_field(output, b"summary", message.summary),
        "\"user\"" | "\"assistant\"" | "\"toolResult\"" | "\"custom\"" | "\"hookMessage\"" => {
            write_field(output, b"toolName", message.tool_name);
            write_content(output, message.content?)?;
        }
        _ => return None,
    }
    output.push(b'}');
    Some(())
}

#[derive(Deserialize)]
struct Block<'a> {
    #[serde(rename = "type", borrow)]
    kind: &'a RawValue,
    #[serde(borrow)]
    text: Option<&'a RawValue>,
    #[serde(borrow)]
    arguments: Option<&'a RawValue>,
    #[serde(borrow)]
    name: Option<&'a RawValue>,
}

fn write_content(output: &mut Vec<u8>, content: &RawValue) -> Option<()> {
    let raw = content.get();
    if raw.starts_with('"') {
        write_field(output, b"content", Some(content));
        return Some(());
    }
    let blocks: Vec<&RawValue> = serde_json::from_str(raw).ok()?;
    output.extend_from_slice(b",\"content\":[");
    let start = output.len();
    for raw in blocks {
        write_block(output, raw, start)?;
    }
    output.push(b']');
    Some(())
}

fn write_block(output: &mut Vec<u8>, raw: &RawValue, start: usize) -> Option<()> {
    let block = read_object::<Block<'_>>(raw.get())?;
    if matches!(block.kind.get(), "\"thinking\"" | "\"image\"") {
        return Some(());
    }
    if output.len() != start {
        output.push(b',');
    }
    match block.kind.get() {
        "\"text\"" => {
            output.extend_from_slice(b"{\"type\":\"text\"");
            write_field(output, b"text", block.text);
        }
        "\"toolCall\"" => {
            let arguments = block.arguments?;
            if !numbers_keep_spelling(arguments.get().as_bytes()) {
                return None;
            }
            output.extend_from_slice(b"{\"type\":\"toolCall\"");
            write_field(output, b"name", block.name);
            write_field(output, b"arguments", Some(arguments));
        }
        // Keep the provider's exact bytes and the tag for its generated summary.
        "\"anthropicHostedTool\"" => {
            output.extend_from_slice(raw.get().as_bytes());
            return Some(());
        }
        _ => return None,
    }
    output.push(b'}');
    Some(())
}

fn read_object<'a, T: Deserialize<'a>>(text: &'a str) -> Option<T> {
    // A derived struct would also read an array as positional fields.
    text.trim_start_matches([' ', '\t', '\r', '\n'])
        .starts_with('{')
        .then(|| serde_json::from_str(text).ok())?
}

fn write_field(output: &mut Vec<u8>, key: &[u8], value: Option<&RawValue>) {
    if let Some(value) = value {
        output.extend_from_slice(b",\"");
        output.extend_from_slice(key);
        output.extend_from_slice(b"\":");
        output.extend_from_slice(value.get().as_bytes());
    }
}

/// A number stored in a different spelling can match its JavaScript spelling, not its bytes.
/// Preserve unusual records even when an unrelated field made the original line filter pass.
fn numbers_keep_spelling(mut bytes: &[u8]) -> bool {
    while let Some(index) = bytes.iter().position(|byte| matches!(byte, b'"' | b'-' | b'0'..=b'9')) {
        let remaining = &bytes[index..];
        if remaining[0] == b'"' {
            let Some(rest) = after_string(&remaining[1..]) else {
                return false;
            };
            bytes = rest;
            continue;
        }
        let end = remaining
            .iter()
            .position(|byte| !matches!(byte, b'0'..=b'9' | b'.' | b'-' | b'+' | b'e' | b'E'));
        let (token, rest) = remaining.split_at(end.unwrap_or(remaining.len()));
        if !number_keeps_spelling(token) {
            return false;
        }
        bytes = rest;
    }
    true
}

fn after_string(mut bytes: &[u8]) -> Option<&[u8]> {
    loop {
        let index = memchr::memchr2(b'"', b'\\', bytes)?;
        if bytes[index] == b'"' {
            return Some(&bytes[index + 1..]);
        }
        bytes = bytes.get(index + 2..)?;
    }
}

fn number_keeps_spelling(token: &[u8]) -> bool {
    // Every integer of up to 15 digits is exact and written as displayed.
    let digits = token.strip_prefix(b"-").unwrap_or(token);
    if digits.len() <= 15 && digits.iter().all(u8::is_ascii_digit) {
        return true;
    }
    let raw = std::str::from_utf8(token).expect("JSON numeric token is ASCII");
    let number = pi_js_compat::number::parse_number(raw);
    number.is_finite() && pi_js_compat::number::js_number_to_string(number) == raw
}
