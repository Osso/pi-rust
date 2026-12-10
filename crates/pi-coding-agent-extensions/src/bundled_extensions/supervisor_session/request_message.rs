//! Request-message display from `extensions/supervisor-session/src/request-message.ts`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use pi_tui::components::r#box::BoxComponent;
use pi_tui::components::text::Text;
use pi_tui::tui::ComponentRef;

use crate::core::extensions::types::{CustomMessageContent, CustomMessageValue, MessageRenderOptions, MessageRenderer};
use crate::modes::interactive::theme::{Theme, ThemeBg, ThemeColor};

const REQUEST_MARKER: &str = "\nRequest:\n";
const DEFAULT_TITLE: &str = "Supervisor request";
const KIND_LABELS: [(&str, &str); 6] = [
    ("approval_review", "Approval review"),
    ("goal_set_review", "Goal set review"),
    ("goal_idle_review", "Goal idle review"),
    ("goal_completion_review", "Goal completion review"),
    ("supervisor_advisory", "Advisory question"),
    ("question", "Question"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorRequestDisplay {
    pub instructions: JsString,
    pub title: JsString,
    pub body: JsString,
}

/// Splits request instructions from the visible, summarized request payload.
pub fn format_supervisor_request_prompt(prompt: &JsString) -> SupervisorRequestDisplay {
    let Some(marker_index) = prompt.find(REQUEST_MARKER) else {
        return SupervisorRequestDisplay {
            instructions: prompt.clone(),
            title: DEFAULT_TITLE.into(),
            body: JsString::default(),
        };
    };

    let instructions = prompt.slice(0, marker_index);
    let request_text = prompt.slice(marker_index + REQUEST_MARKER.len(), prompt.len());
    let (title, body) = format_request_text(request_text);
    SupervisorRequestDisplay {
        instructions,
        title,
        body,
    }
}

/// The (title, body) of the JSON request text; text that is not JSON is shown unchanged.
fn format_request_text(request_text: JsString) -> (JsString, JsString) {
    let request = match js_json::parse_lossless(request_text.clone()) {
        Ok(request) => request,
        Err(_) => return (DEFAULT_TITLE.into(), request_text),
    };
    let JsValue::Object(_) = request else {
        let body = JsString::join(format_value(&request, &JsString::default()), "\n");
        return (DEFAULT_TITLE.into(), body);
    };
    let request = request.into_object().expect("checked object");
    format_request_object(&request)
}

fn format_request_object(request: &JsObject) -> (JsString, JsString) {
    let kind = request
        .get("kind")
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    let title = request_title(&kind);
    let mut lines = format_value(&JsValue::Object(request_header(request)), &JsString::default());
    lines.extend(format_value(
        &JsValue::Object(visible_request_payload(request)),
        &JsString::default(),
    ));
    (title, JsString::join(lines, "\n"))
}

fn request_header(request: &JsObject) -> JsObject {
    let mut header = JsObject::new();
    header.insert("project".into(), request.get("projectId").cloned().unwrap_or_default());
    header.insert(
        "fromSession".into(),
        request.get("senderSessionId").cloned().unwrap_or_default(),
    );
    header.insert(
        "deadline".into(),
        request.get("deadlineAt").cloned().unwrap_or_default(),
    );
    header
}

/// The request payload without the fields the request display omits.
fn visible_request_payload(request: &JsObject) -> JsObject {
    let payload = request
        .get("payload")
        .and_then(JsValue::as_object)
        .cloned()
        .unwrap_or_default();
    payload
        .iter()
        .filter(|(key, _)| *key != "userMessages" && *key != "objective")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<JsObject>()
}

fn request_title(kind: &JsString) -> JsString {
    if kind.is_empty() {
        return DEFAULT_TITLE.into();
    }
    for (known_kind, label) in KIND_LABELS {
        if kind == known_kind {
            return label.into();
        }
    }
    humanize_key(kind)
}

fn format_value(value: &JsValue, indent: &JsString) -> Vec<JsString> {
    match value {
        JsValue::Array(items) => format_array(items, indent),
        JsValue::Object(entries) => format_object(entries, indent),
        scalar => vec![indent.clone() + format_scalar(scalar)],
    }
}

fn format_array(items: &[JsValue], indent: &JsString) -> Vec<JsString> {
    if items.is_empty() {
        return vec![indent.clone() + "- none"];
    }

    let mut lines = Vec::new();
    let nested_indent = indent.clone() + "  ";
    for item in items {
        if matches!(item, JsValue::Object(_) | JsValue::Array(_)) {
            let mut nested = format_value(item, &nested_indent).into_iter();
            let first = nested.next().unwrap_or_default().trim_start();
            lines.push(indent.clone() + "- " + first);
            lines.extend(nested);
            continue;
        }

        let scalar = format_scalar(item);
        let mut scalar_lines = scalar.split('\n');
        lines.push(indent.clone() + "- " + scalar_lines.next().unwrap_or_default());
        lines.extend(scalar_lines.map(|line| nested_indent.clone() + line));
    }
    lines
}

fn format_object(entries: &JsObject, indent: &JsString) -> Vec<JsString> {
    let mut lines = Vec::new();
    let nested_indent = indent.clone() + "  ";
    for (key, value) in entries {
        let label = indent.clone() + humanize_key(key) + ":";
        if matches!(value, JsValue::Object(_) | JsValue::Array(_)) {
            lines.push(label);
            lines.extend(format_value(value, &nested_indent));
            continue;
        }

        let text = format_scalar(value);
        if text.contains("\n") {
            lines.push(label);
            lines.extend(indent_lines(&text, &nested_indent));
        } else {
            lines.push(label + " " + text);
        }
    }
    lines
}

fn format_scalar(value: &JsValue) -> JsString {
    match value {
        JsValue::Null => "none".into(),
        JsValue::Bool(true) => "true".into(),
        JsValue::Bool(false) => "false".into(),
        JsValue::Number(number) => pi_js_compat::number::js_number_to_string(*number).into(),
        JsValue::String(text) => text.clone(),
        JsValue::Array(items) => JsString::join(
            items.iter().map(|item| {
                if matches!(item, JsValue::Null) {
                    JsString::default()
                } else {
                    format_scalar(item)
                }
            }),
            ",",
        ),
        JsValue::Object(_) => "[object Object]".into(),
    }
}

fn indent_lines(text: &JsString, indent: &JsString) -> Vec<JsString> {
    text.split('\n').map(|line| indent.clone() + line).collect()
}

fn humanize_key(key: &JsString) -> JsString {
    let mut spaced = JsString::default();
    let mut previous = None;
    let mut previous_was_separator = false;

    for unit in key.units() {
        if *unit == u16::from(b'_') || *unit == u16::from(b'-') {
            if !previous_was_separator {
                spaced.push_unit(u16::from(b' '));
            }
            previous = Some(*unit);
            previous_was_separator = true;
            continue;
        }
        if is_ascii_upper(*unit) && previous.is_some_and(is_ascii_lower_or_digit) {
            spaced.push_unit(u16::from(b' '));
        }
        spaced.push_unit(*unit);
        previous = Some(*unit);
        previous_was_separator = false;
    }

    uppercase_first(&lowercase_js(&spaced))
}

fn is_ascii_upper(unit: u16) -> bool {
    (u16::from(b'A')..=u16::from(b'Z')).contains(&unit)
}

fn is_ascii_lower_or_digit(unit: u16) -> bool {
    (u16::from(b'a')..=u16::from(b'z')).contains(&unit) || (u16::from(b'0')..=u16::from(b'9')).contains(&unit)
}

fn lowercase_js(text: &JsString) -> JsString {
    let mut units = Vec::new();
    for decoded in char::decode_utf16(text.units().iter().copied()) {
        match decoded {
            Ok(character) => {
                for lowercase in character.to_lowercase() {
                    let mut encoded = [0; 2];
                    units.extend_from_slice(lowercase.encode_utf16(&mut encoded));
                }
            }
            Err(error) => units.push(error.unpaired_surrogate()),
        }
    }
    JsString::from_utf16(units)
}

fn uppercase_first(text: &JsString) -> JsString {
    let Some(first) = text.units().first().copied() else {
        return text.clone();
    };

    let mut result = JsString::default();
    // Every non-surrogate UTF-16 unit is a valid char; a lone surrogate is copied unchanged.
    match char::from_u32(u32::from(first)) {
        Some(character) => {
            for uppercase in character.to_uppercase() {
                let mut encoded = [0; 2];
                for unit in uppercase.encode_utf16(&mut encoded) {
                    result.push_unit(*unit);
                }
            }
        }
        None => result.push_unit(first),
    }
    result.push_str(text.slice(1, text.len()));
    result
}

/// Renders only the summarized request, while the model receives the full message.
pub fn render_supervisor_request_message(
    message: &CustomMessageValue,
    _options: &MessageRenderOptions,
    theme: &Theme,
) -> Option<ComponentRef> {
    let content = match &message.content {
        CustomMessageContent::Text(text) => text.clone(),
        CustomMessageContent::Blocks(_) => JsString::default(),
    };
    let display = format_supervisor_request_prompt(&content);
    let background_theme = theme.clone();
    let label_theme = theme.clone();
    let message_theme = theme.clone();
    let background = Rc::new(move |text: &JsString| background_theme.bg(ThemeBg::CustomMessageBg, text.clone()));
    let mut container = BoxComponent::new(1, 0, Some(background));
    let label = label_theme.bold(JsString::from("[Supervisor request] ") + display.title);
    container.add_child(Rc::new(RefCell::new(Text::new(
        label_theme.fg(ThemeColor::CustomMessageLabel, label),
        0,
        0,
    ))) as ComponentRef);
    if !display.body.is_empty() {
        container.add_child(Rc::new(RefCell::new(Text::new(
            message_theme.fg(ThemeColor::CustomMessageText, display.body),
            0,
            0,
        ))) as ComponentRef);
    }
    Some(Rc::new(RefCell::new(container)) as ComponentRef)
}

pub fn supervisor_request_message_renderer() -> MessageRenderer {
    Arc::new(render_supervisor_request_message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::interactive::theme::{ColorMode, ColorValue, REQUIRED_COLORS, Theme};
    use pi_ai::types::{TextContent, TextOrImageContent};

    fn test_theme() -> Theme {
        let colors = REQUIRED_COLORS
            .iter()
            .map(|name| ((*name).into(), ColorValue::Index(0.0)))
            .collect::<Vec<_>>();
        Theme::new(&colors, &colors, ColorMode::Color256, None, None).unwrap()
    }

    #[test]
    fn formats_request_fields_and_hides_private_payload_fields() {
        let prompt = JsString::from(
            "Supervisor instructions\nRequest:\n{\"kind\":\"goal_idle_review\",\"projectId\":\"pi\",\"senderSessionId\":\"01a1dc13-c862\",\"deadlineAt\":\"2026-11-15T01:20:00.000Z\",\"payload\":{\"objective\":\"Ship the relay\\nwith tests\",\"userMessages\":[\"secret chat line\"],\"recentTools\":[{\"toolName\":\"bash\",\"isError\":false}]}}",
        );

        let display = format_supervisor_request_prompt(&prompt);

        assert_eq!(display.title, "Goal idle review");
        assert_eq!(
            display.body,
            [
                "Project: pi",
                "From session: 01a1dc13-c862",
                "Deadline: 2026-11-15T01:20:00.000Z",
                "Recent tools:",
                "  - Tool name: bash",
                "    Is error: false",
            ]
            .join("\n")
        );
        assert!(!display.body.contains("secret chat line"));
        assert!(!display.body.contains("Ship the relay"));
        assert_eq!(display.instructions, "Supervisor instructions");
    }

    #[test]
    fn formats_question_options_as_nested_bullets() {
        let prompt = JsString::from(
            "Policy\nRequest:\n{\"kind\":\"question\",\"payload\":{\"blocking\":true,\"questions\":[{\"question\":\"Which runner?\",\"options\":[{\"label\":\"vitest\"}]}]}}",
        );

        let display = format_supervisor_request_prompt(&prompt);

        assert_eq!(display.title, "Question");
        assert_eq!(
            display.body,
            [
                "Project: none",
                "From session: none",
                "Deadline: none",
                "Blocking: true",
                "Questions:",
                "  - Question: Which runner?",
                "    Options:",
                "      - Label: vitest",
            ]
            .join("\n")
        );
    }

    #[test]
    fn preserves_instruction_and_raw_request_when_json_is_invalid() {
        let display = format_supervisor_request_prompt(&"Policy\nRequest:\n{invalid".into());
        assert_eq!(display.instructions, "Policy");
        assert_eq!(display.title, DEFAULT_TITLE);
        assert_eq!(display.body, "{invalid");
    }

    #[test]
    fn renders_the_pinned_message_label_and_summary() {
        let theme = test_theme();
        let message = CustomMessageValue {
            custom_type: "supervisor_request".into(),
            content: CustomMessageContent::Text(
                "Policy\nRequest:\n{\"kind\":\"approval_review\",\"payload\":{\"toolName\":\"read\"}}".into(),
            ),
            display: true,
            details: None,
            timestamp: 0.0,
        };

        let component = render_supervisor_request_message(&message, &MessageRenderOptions { expanded: false }, &theme)
            .expect("text request has a renderer");
        let lines = component.borrow_mut().render(80);
        let rendered = JsString::join(lines, "\n");

        assert!(rendered.contains("[Supervisor request] Approval review"));
        assert!(rendered.contains("Tool name: read"));
    }

    #[test]
    fn renders_the_default_label_for_non_text_content() {
        let theme = test_theme();
        let message = CustomMessageValue {
            custom_type: "supervisor_request".into(),
            content: CustomMessageContent::Blocks(vec![TextOrImageContent::Text(TextContent::new("hidden request"))]),
            display: true,
            details: None,
            timestamp: 0.0,
        };

        let component = render_supervisor_request_message(&message, &MessageRenderOptions { expanded: false }, &theme)
            .expect("the source renders non-text content with the default label");
        let rendered = JsString::join(component.borrow_mut().render(80), "\n");

        assert!(rendered.contains("[Supervisor request] Supervisor request"));
        assert!(!rendered.contains("hidden request"));
    }
}
