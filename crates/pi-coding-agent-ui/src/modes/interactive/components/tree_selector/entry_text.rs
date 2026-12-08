//! Entry and tool-call preview text used by tree rows and search.

use super::*;

pub(super) fn js_round(value: f64) -> f64 {
    let lower = value.floor();
    let rounded = if value - lower < 0.5 { lower } else { lower + 1.0 };
    if rounded == 0.0 {
        0.0_f64.copysign(value)
    } else {
        rounded
    }
}

pub(super) fn slice_utf16(text: &JsString, limit: usize) -> JsString {
    text.slice(0, limit.min(text.len()))
}

/// One-line preview text: control characters (including line breaks and tabs) become spaces, so
/// transcript text cannot drive the terminal.
pub(super) fn normalize(text: &JsString) -> JsString {
    pi_tui::utils::blank_control_characters(text).trim()
}

fn extract_blocks_content(blocks: &[TextOrImageContent]) -> JsString {
    let mut result = JsString::default();
    for block in blocks {
        if let TextOrImageContent::Text(text) = block {
            result.push_str(&text.text);
        }
    }
    result
}

fn extract_value_content(value: &JsValue) -> JsString {
    match value {
        JsValue::String(text) => text.clone(),
        JsValue::Array(blocks) => JsString::join(blocks.iter().filter_map(get_raw_assistant_content_text), ""),
        _ => JsString::default(),
    }
}

pub(super) fn extract_message_full_content(message: &AgentMessage) -> JsString {
    match message {
        AgentMessage::User(user) => match &user.content {
            UserContent::Text(text) => text.clone(),
            UserContent::Blocks(blocks) => extract_blocks_content(blocks),
        },
        AgentMessage::Assistant(assistant) => extract_assistant_content(assistant),
        AgentMessage::ToolResult(result) => extract_blocks_content(&result.content),
        AgentMessage::Custom(object) => object.get("content").map(extract_value_content).unwrap_or_default(),
    }
}

pub(super) fn extract_assistant_content(message: &AssistantMessage) -> JsString {
    JsString::join(message.content.iter().filter_map(get_assistant_content_text), "")
}

pub(super) fn extract_custom_message_content(content: &CustomMessageContent) -> JsString {
    match content {
        CustomMessageContent::Text(text) => text.clone(),
        CustomMessageContent::Blocks(blocks) => extract_blocks_content(blocks),
    }
}

fn stringify_argument(value: &JsValue) -> JsString {
    js_json::to_js_string(value).unwrap_or_else(|message| crate::utils::uncaught::throw_uncaught("TypeError", message))
}

fn stringify_first_truthy(args: &JsValue, keys: &[&str], default: &str) -> JsString {
    keys.iter()
        .find_map(|key| args.get(key).filter(|value| js_json::is_truthy(value)))
        .map_or_else(|| default.into(), stringify_argument)
}

fn parse_read_line_number(value: Option<&JsValue>) -> Option<f64> {
    let number = match value? {
        JsValue::String(text) if !text.trim().is_empty() => parse_number(&text.to_utf8().ok()?),
        JsValue::Number(number) => *number,
        _ => return None,
    };
    number.is_finite().then_some(number)
}

fn format_read_path(args: &JsValue, mut path: JsString) -> JsString {
    let offset = args.get("offset");
    let limit = args.get("limit");
    let offset_is_nullish = offset.is_none_or(JsValue::is_null);
    let limit_is_nullish = limit.is_none_or(JsValue::is_null);
    if offset_is_nullish && limit_is_nullish {
        return path;
    }
    let start = if offset_is_nullish {
        1.0
    } else if let Some(start) = parse_read_line_number(offset) {
        start
    } else {
        return path;
    };
    let mut range = js_format!(":{}", js_number_to_string(start));
    if !limit_is_nullish {
        let Some(count) = parse_read_line_number(limit) else {
            return path;
        };
        let end = start + count - 1.0;
        if end != 0.0 {
            range.push_str(js_format!("-{}", js_number_to_string(end)));
        }
    }
    path.push_str(range);
    path
}

pub(super) fn format_tool_call(name: &str, args: &JsValue) -> Result<JsString, NativeNodeError> {
    let label = match name {
        "read" | "write" | "edit" => {
            let path = shorten_path(&stringify_first_truthy(args, &["path", "file_path"], ""))?;
            let path = if name == "read" {
                format_read_path(args, path)
            } else {
                path
            };
            js_format!("[{}: {}]", name, path)
        }
        "bash" => {
            let raw = stringify_first_truthy(args, &["command"], "");
            let command = slice_utf16(&normalize(&raw), 50);
            js_format!("[bash: {}{}]", command, if raw.len() > 50 { "..." } else { "" })
        }
        "grep" | "find" | "ls" => {
            let path = shorten_path(&stringify_first_truthy(args, &["path"], "."))?;
            if name == "ls" {
                js_format!("[ls: {}]", path)
            } else {
                let pattern = stringify_first_truthy(args, &["pattern"], "");
                if name == "grep" {
                    js_format!("[grep: /{}/ in {}]", pattern, path)
                } else {
                    js_format!("[find: {} in {}]", pattern, path)
                }
            }
        }
        _ => {
            let serialized = JsString::from(js_json::stringify_lossless(args));
            let short = slice_utf16(&serialized, 40);
            js_format!(
                "[{}: {}{}]",
                name,
                short,
                if serialized.len() > 40 { "..." } else { "" }
            )
        }
    };
    Ok(label)
}

pub(super) fn format_label_timestamp(timestamp: &JsString, now_millis: i64) -> JsString {
    let now = local_date_fields(now_millis);
    let millis = date_parse_utf16(timestamp.units());
    let parsed = millis.is_finite().then_some(millis as i64);
    let Some(date) = parsed.and_then(local_date_fields) else {
        // Every getter of an invalid `Date` is NaN, and NaN never compares equal.
        return JsString::from("aN/NaN/NaN NaN:NaN");
    };
    let time = format!("{:02}:{:02}", date.hours, date.minutes);
    let same_year = now.is_some_and(|now| now.year == date.year);
    if same_year && now.is_some_and(|now| now.month == date.month && now.day == date.day) {
        return time.into();
    }
    let month = date.month + 1;
    let day = date.day;
    if same_year {
        return js_format!("{}/{} {}", month, day, time);
    }
    let full_year = date.year.to_string();
    let year = &full_year[full_year.len().saturating_sub(2)..];
    js_format!("{}/{}/{} {}", year, month, day, time)
}

pub(super) fn entry_message(entry: &SessionEntry) -> Option<Cow<'_, AgentMessage>> {
    entry.message()
}

pub(super) fn assistant_message(entry: &SessionEntry) -> Option<Cow<'_, AssistantMessage>> {
    match entry_message(entry)? {
        Cow::Borrowed(AgentMessage::Assistant(message)) => Some(Cow::Borrowed(message.as_ref())),
        Cow::Owned(AgentMessage::Assistant(message)) => Some(Cow::Owned(*message)),
        _ => None,
    }
}

pub(super) fn has_text_content(message: &AssistantMessage) -> bool {
    message
        .content
        .iter()
        .filter_map(get_assistant_content_text)
        .any(|text| !text.trim().is_empty())
}

pub(super) fn is_settings_entry(entry: &SessionEntry) -> bool {
    [
        "label",
        "custom",
        "model_change",
        "thinking_level_change",
        "session_info",
    ]
    .iter()
    .any(|tag| entry.entry_type() == *tag)
}

#[cfg(test)]
mod js_value_tests {
    use super::*;

    #[test]
    fn unknown_tool_label_stringifies_before_truncating() {
        let args = serde_json::from_str(r#"{"2":2.0,"1":1.0}"#).unwrap();
        assert_eq!(
            format_tool_call("unknown", &args).unwrap(),
            r#"[unknown: {"1":1,"2":2}]"#
        );
    }

    #[test]
    fn read_preview_formats_numeric_string_ranges_like_frozen() {
        let args = serde_json::json!({"path":"file.txt","offset":"25","limit":"13"});
        assert_eq!(
            format_tool_call("read", &JsValue::from(args)).unwrap(),
            "[read: file.txt:25-37]"
        );
    }
}
