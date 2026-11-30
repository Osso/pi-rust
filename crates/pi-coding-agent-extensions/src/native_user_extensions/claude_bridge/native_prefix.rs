//! Preserve matching Claude records and carry only file attachments across rebuilds.
use super::{convert::content_text, stream::string};
use pi_js_compat::{
    callback_error::CallbackError,
    js_json::{self, JsString, JsValue},
};
use std::collections::{HashMap, HashSet};

const MCP_TOOL_PREFIX: &str = "mcp__custom-tools__";

#[derive(Clone)]
struct Unit {
    role: &'static str,
    key: JsValue,
    tools: bool,
    end: usize,
}

fn blocks(content: &JsValue) -> Vec<JsValue> {
    if let Some(text) = content.as_string() {
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![JsValue::object([
                ("type", JsValue::String("text".into())),
                ("text", content.clone()),
            ])]
        };
    }
    content.as_array().cloned().unwrap_or_default()
}

fn coerce_string(value: &JsValue) -> Result<JsString, CallbackError> {
    js_json::to_js_string(value)
        .map_err(|error| CallbackError::new(format!("Cannot convert Claude session value to a string: {error}")))
}

#[derive(Default)]
struct UserSide {
    results: Vec<JsValue>,
    texts: Vec<JsString>,
    images: usize,
}
impl UserSide {
    fn add(&mut self, content: &JsValue) -> Result<(), CallbackError> {
        for block in blocks(content) {
            match string(&block, "type").to_utf8().as_deref() {
                Ok("tool_result") => {
                    let content = block.get("content").unwrap_or(&pi_js_compat::js_json::JS_NULL);
                    let images = blocks(content).iter().filter(|b| string(b, "type") == "image").count();
                    self.results.push(JsValue::Array(vec![
                        JsValue::String(coerce_string(block.get("tool_use_id").unwrap_or(&JsValue::Null))?),
                        JsValue::String(content_text(content)),
                        JsValue::Bool(block.get("is_error").map(js_json::is_truthy).unwrap_or(false)),
                        JsValue::Number(images as f64),
                    ]));
                }
                Ok("text") if !string(&block, "text").is_empty() => self
                    .texts
                    .push(coerce_string(block.get("text").unwrap_or(&JsValue::Null))?),
                Ok("image") => self.images += 1,
                _ => {}
            }
        }
        Ok(())
    }
    fn key(&self) -> Result<JsValue, CallbackError> {
        let mut results = self.results.clone();
        results.sort_by(|a, b| {
            let left = a
                .as_array()
                .and_then(|items| items.first())
                .and_then(JsValue::as_string)
                .map(JsString::units)
                .unwrap_or_default();
            let right = b
                .as_array()
                .and_then(|items| items.first())
                .and_then(JsValue::as_string)
                .map(JsString::units)
                .unwrap_or_default();
            pi_js_compat::collator::locale_compare_utf16(left, right)
        });
        Ok(JsValue::object([
            ("results", JsValue::Array(results)),
            ("text", JsValue::String(JsString::join(&self.texts, "\n"))),
            ("images", JsValue::Number(self.images as f64)),
        ]))
    }
}

fn assistant_unit(content: &[JsValue], end: usize) -> Unit {
    let key = content
        .iter()
        .filter_map(|block| {
            let kind = string(block, "type");
            if kind == "text" && !string(block, "text").is_empty() {
                Some(JsValue::Array(vec![
                    JsValue::String("text".into()),
                    block.get("text").cloned().unwrap_or(JsValue::Null),
                ]))
            } else if kind == "tool_use" {
                Some(JsValue::Array(vec![
                    JsValue::String("tool_use".into()),
                    block.get("id").cloned().unwrap_or(JsValue::Null),
                    block.get("name").cloned().unwrap_or(JsValue::Null),
                ]))
            } else {
                None
            }
        })
        .collect();
    Unit {
        role: "assistant",
        key: JsValue::Array(key),
        tools: content.iter().any(|b| string(b, "type") == "tool_use"),
        end,
    }
}

#[derive(Default)]
struct UnitBuilder {
    units: Vec<Unit>,
    side: Option<UserSide>,
}
impl UnitBuilder {
    fn assistant(&mut self, blocks: &[JsValue], end: usize, continues: bool) {
        self.side = None;
        let unit = assistant_unit(blocks, end);
        if continues {
            self.units.pop();
        }
        self.units.push(unit);
    }
    fn user(&mut self, content: &JsValue, end: usize) -> Result<(), CallbackError> {
        let continues = self.side.is_some();
        let side = self.side.get_or_insert_with(UserSide::default);
        side.add(content)?;
        let unit = Unit {
            role: "user",
            key: side.key()?,
            tools: false,
            end,
        };
        if continues {
            self.units.pop();
        }
        self.units.push(unit);
        Ok(())
    }
    fn extend(&mut self, end: usize) {
        if let Some(last) = self.units.last_mut() {
            last.end = end;
        }
    }
}

fn user_side_content(record: &JsValue) -> JsValue {
    if string(record, "type") == "attachment" {
        return record
            .get("attachment")
            .filter(|attachment| string(attachment, "type") == "queued_command")
            .and_then(|attachment| attachment.get("prompt"))
            .cloned()
            .unwrap_or(JsValue::Null);
    }
    if record.get("isMeta").map(js_json::is_truthy).unwrap_or(false) {
        return JsValue::Null;
    }
    record
        .get("message")
        .and_then(|message| message.get("content"))
        .cloned()
        .unwrap_or(JsValue::Null)
}

fn answers_only(record: &JsValue, internal_tool_ids: &[JsValue]) -> bool {
    if string(record, "type") != "user" {
        return false;
    }
    let content = record
        .get("message")
        .and_then(|message| message.get("content"))
        .unwrap_or(&pi_js_compat::js_json::JS_NULL);
    let blocks = blocks(content);
    !blocks.is_empty()
        && blocks.iter().all(|block| {
            string(block, "type") == "tool_result"
                && block
                    .get("tool_use_id")
                    .is_some_and(|id| internal_tool_ids.contains(id))
        })
}

struct AssistantAccumulator {
    id: Option<JsValue>,
    blocks: Vec<JsValue>,
}

fn append_assistant_record(
    builder: &mut UnitBuilder,
    assistant: &mut Option<AssistantAccumulator>,
    internal_tool_ids: &mut Vec<JsValue>,
    record: &JsValue,
    index: usize,
) {
    let message = record.get("message").unwrap_or(&pi_js_compat::js_json::JS_NULL);
    if string(message, "model") == "<synthetic>" {
        builder.extend(index);
        return;
    }
    let previous = assistant.take();
    let continues = previous
        .as_ref()
        .is_some_and(|previous| previous.id.is_none() || previous.id == message.get("id").cloned());
    let mut current = match previous {
        Some(previous) if continues => previous,
        _ => AssistantAccumulator {
            id: message.get("id").cloned(),
            blocks: Vec::new(),
        },
    };
    current.id = message.get("id").cloned();
    for block in blocks(message.get("content").unwrap_or(&JsValue::Null)) {
        if string(&block, "type") == "tool_use" && !string(&block, "name").starts_with(MCP_TOOL_PREFIX) {
            internal_tool_ids.push(block.get("id").cloned().unwrap_or(JsValue::Null));
        } else {
            current.blocks.push(block);
        }
    }
    builder.assistant(&current.blocks, index, continues);
    *assistant = Some(current);
}

fn record_units(records: &[JsValue]) -> Result<Vec<Unit>, CallbackError> {
    let mut builder = UnitBuilder::default();
    let mut internal_tool_ids: Vec<JsValue> = Vec::new();
    let mut assistant: Option<AssistantAccumulator> = None;
    for (index, record) in records.iter().enumerate() {
        if let Some(accumulator) = assistant.as_mut()
            && answers_only(record, &internal_tool_ids)
        {
            accumulator.id = None;
            builder.extend(index);
            continue;
        }
        if string(record, "type") != "assistant" {
            assistant = None;
            builder.user(&user_side_content(record), index)?;
            continue;
        }
        append_assistant_record(&mut builder, &mut assistant, &mut internal_tool_ids, record, index);
    }
    Ok(builder.units)
}

fn message_units(messages: &[JsValue]) -> Result<Vec<Unit>, CallbackError> {
    let mut builder = UnitBuilder::default();
    for (index, message) in messages.iter().enumerate() {
        if string(message, "role") == "assistant" {
            builder.assistant(&blocks(message.get("content").unwrap_or(&JsValue::Null)), index, false);
        } else {
            builder.user(message.get("content").unwrap_or(&JsValue::Null), index)?;
        }
    }
    Ok(builder.units)
}

pub fn native_prefix(records: &[JsValue], messages: &[JsValue]) -> Result<(Vec<JsValue>, usize), CallbackError> {
    let conversation: Vec<_> = records
        .iter()
        .filter(|record| {
            ["user", "assistant", "attachment"]
                .iter()
                .any(|kind| string(record, "type") == *kind)
                && !record.get("isSidechain").map(js_json::is_truthy).unwrap_or(false)
        })
        .cloned()
        .collect();
    let native = record_units(&conversation)?;
    let converted = message_units(messages)?;
    let mut matched = native
        .iter()
        .zip(&converted)
        .take_while(|(a, b)| a.role == b.role && a.key == b.key)
        .count();
    while matched > 0 && converted[matched - 1].tools {
        matched -= 1;
    }
    if matched == 0 {
        return Ok((Vec::new(), 0));
    }
    Ok((
        conversation[..=native[matched - 1].end].to_vec(),
        converted[matched - 1].end + 1,
    ))
}

fn content_prompt_text(content: &JsValue) -> Option<JsString> {
    if blocks(content).iter().any(|b| string(b, "type") == "tool_result") {
        return None;
    }
    let text = content_text(content);
    (!text.is_empty()).then_some(text)
}

fn prompt_text(message: &JsValue) -> Option<JsString> {
    content_prompt_text(message.get("content")?)
}

fn record_prompt_text(record: &JsValue) -> Option<JsString> {
    match string(record, "type").to_utf8().as_deref() {
        Ok("user" | "attachment") => content_prompt_text(&user_side_content(record)),
        _ => None,
    }
}

fn add_prompt(prompts: &mut Vec<JsString>, turn_open: bool, text: JsString) -> usize {
    if turn_open && let Some(last) = prompts.last_mut() {
        *last = last.clone() + JsString::from("\n") + text;
    } else {
        prompts.push(text);
    }
    prompts.len() - 1
}

#[derive(Clone)]
struct CarriedAttachment {
    record_uuid: JsValue,
    attachment: JsValue,
    ordinal: usize,
    parent_text: JsString,
}

#[derive(Default)]
struct AttachmentCollector {
    parents: Vec<(JsValue, (usize, JsString))>,
    prompts: Vec<JsString>,
    turn_open: bool,
    carried: Vec<CarriedAttachment>,
}

impl AttachmentCollector {
    fn observe(&mut self, record: &JsValue) {
        if string(record, "type") == "assistant" {
            self.turn_open = false;
            return;
        }
        if let Some(text) = record_prompt_text(record) {
            self.record_prompt(record, text);
            return;
        }
        if string(record, "type") != "attachment" {
            return;
        }
        let Some(parent) = record.get("parentUuid").filter(|value| !matches!(value, JsValue::Null)) else {
            return;
        };
        let Some((_, inherited)) = self.parents.iter().rev().find(|(key, _)| key == parent).cloned() else {
            return;
        };
        self.record_parent(record, inherited.clone());
        let Some(attachment) = record.get("attachment").filter(|value| string(value, "type") == "file") else {
            return;
        };
        self.carried.push(CarriedAttachment {
            record_uuid: record.get("uuid").cloned().unwrap_or(JsValue::Null),
            attachment: attachment.clone(),
            ordinal: inherited.0,
            parent_text: inherited.1,
        });
    }

    fn record_prompt(&mut self, record: &JsValue, text: JsString) {
        let ordinal = add_prompt(&mut self.prompts, self.turn_open, text);
        let parent = (ordinal, self.prompts[ordinal].clone());
        self.record_parent(record, parent);
        self.turn_open = true;
    }

    fn record_parent(&mut self, record: &JsValue, parent: (usize, JsString)) {
        let uuid = record.get("uuid").cloned().unwrap_or(JsValue::Null);
        self.parents.retain(|(key, _)| key != &uuid);
        self.parents.push((uuid, parent));
    }
}

fn collect_carried_attachments(records: &[JsValue]) -> Vec<CarriedAttachment> {
    let mut collector = AttachmentCollector::default();
    for record in records {
        collector.observe(record);
    }
    collector.carried
}

fn prompt_positions(messages: &[JsValue]) -> (Vec<JsString>, Vec<usize>) {
    let mut prompts = Vec::new();
    let mut last_index = Vec::new();
    let mut turn_open = false;
    for (index, message) in messages.iter().enumerate() {
        if string(message, "role") != "user" {
            turn_open = false;
            continue;
        }
        let Some(text) = prompt_text(message) else {
            continue;
        };
        let ordinal = add_prompt(&mut prompts, turn_open, text);
        if last_index.len() <= ordinal {
            last_index.resize(ordinal + 1, index);
        }
        last_index[ordinal] = index;
        turn_open = true;
    }
    (prompts, last_index)
}

type AttachmentPlacement = (HashMap<usize, Vec<JsValue>>, Vec<JsString>);

fn place_carried_attachments(
    carried: impl IntoIterator<Item = CarriedAttachment>,
    prompts: &[JsString],
    last_index: &[usize],
    covered: usize,
) -> Result<AttachmentPlacement, CallbackError> {
    let mut placed: HashMap<usize, Vec<JsValue>> = HashMap::new();
    let mut skipped = Vec::new();
    for item in carried {
        let name = coerce_string(
            item.attachment
                .get("filename")
                .filter(|value| !matches!(value, JsValue::Null))
                .unwrap_or_else(|| item.attachment.get("type").unwrap_or(&pi_js_compat::js_json::JS_NULL)),
        )?;
        let Some(candidate) = prompts.get(item.ordinal) else {
            skipped.push(pi_js_compat::js_format!(
                "{}: prompt #{} is no longer in history",
                name,
                item.ordinal
            ));
            continue;
        };
        if candidate != &item.parent_text {
            skipped.push(pi_js_compat::js_format!("{}: prompt #{} changed", name, item.ordinal));
            continue;
        }
        let after_index = last_index[item.ordinal];
        if after_index >= covered {
            placed.entry(after_index - covered).or_default().push(item.attachment);
        }
    }
    Ok((placed, skipped))
}

pub fn tail_attachments(
    native: &[JsValue],
    kept: &[JsValue],
    messages: &[JsValue],
    covered: usize,
) -> Result<AttachmentPlacement, CallbackError> {
    let kept_ids: HashSet<_> = kept
        .iter()
        .filter(|record| record.get("attachment").is_some())
        .filter_map(|record| record.get("uuid").and_then(JsValue::as_string).cloned())
        .collect();
    let carried = collect_carried_attachments(native)
        .into_iter()
        .filter(|item| item.record_uuid.as_string().is_none_or(|id| !kept_ids.contains(id)));
    let (prompts, last_index) = prompt_positions(messages);
    place_carried_attachments(carried, &prompts, &last_index, covered)
}
