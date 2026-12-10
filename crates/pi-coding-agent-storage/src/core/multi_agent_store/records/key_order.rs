//! Preserves the original key order and unknown nested fields of persisted agent objects.

use super::*;

pub(super) fn capture_agent_key_order(object: &JsObject) -> Vec<(Vec<JsString>, Vec<JsString>)> {
    let mut orders = vec![(Vec::new(), object.keys().cloned().collect())];
    for (key, value) in object {
        capture_value_key_orders(value, &mut vec![key.clone()], &mut orders);
    }
    orders
}

const AGENT_COPY_SPREAD_FIELDS: &[(&str, &[&str])] = &[
    ("error", &["message", "code"]),
    (
        "currentActivity",
        &["phase", "startedAt", "toolCallId", "toolName", "detail"],
    ),
    ("lastActivity", &["description", "toolName"]),
    ("model", &["providerId", "modelId", "thinkingLevel"]),
    ("permission", &["policy", "inheritedFrom", "narrowed"]),
    ("slot", &["index", "pinned"]),
    ("worktree", &["path", "branch", "base"]),
];

pub(super) fn capture_agent_copy_extras(object: &JsObject) -> Vec<(JsString, JsObject)> {
    AGENT_COPY_SPREAD_FIELDS
        .iter()
        .filter_map(|(field, known_keys)| {
            let field_key = JsString::from(*field);
            let JsValue::Object(nested) = object.get(&field_key)? else {
                return None;
            };
            let extras: JsObject = nested
                .iter()
                .filter(|(key, _)| !known_keys.iter().any(|known| *key == *known))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            (!extras.is_empty()).then_some((field_key, extras))
        })
        .collect()
}

pub(super) fn merge_agent_copy_extras(object: &mut JsObject, extras: &[(JsString, JsObject)]) {
    for (field, extra_fields) in extras {
        if let Some(JsValue::Object(nested)) = object.get_mut(field) {
            nested.extend(extra_fields.clone());
        }
    }
}

fn capture_value_key_orders(
    value: &JsValue,
    path: &mut Vec<JsString>,
    orders: &mut Vec<(Vec<JsString>, Vec<JsString>)>,
) {
    match value {
        JsValue::Object(object) => {
            orders.push((path.clone(), object.keys().cloned().collect()));
            for (key, value) in object {
                path.push(key.clone());
                capture_value_key_orders(value, path, orders);
                path.pop();
            }
        }
        JsValue::Array(array) => {
            for (index, value) in array.iter().enumerate() {
                path.push(index.to_string().into());
                capture_value_key_orders(value, path, orders);
                path.pop();
            }
        }
        _ => {}
    }
}

pub(super) fn restore_value_key_orders(
    value: &mut JsValue,
    path: &mut Vec<JsString>,
    orders: &HashMap<&[JsString], &[JsString]>,
) {
    match value {
        JsValue::Object(object) => {
            if let Some(order) = orders.get(path.as_slice()) {
                *object = reorder_properties(std::mem::take(object), order);
            }
            for (key, value) in object {
                path.push(key.clone());
                restore_value_key_orders(value, path, orders);
                path.pop();
            }
        }
        JsValue::Array(array) => {
            for (index, value) in array.iter_mut().enumerate() {
                path.push(index.to_string().into());
                restore_value_key_orders(value, path, orders);
                path.pop();
            }
        }
        _ => {}
    }
}

fn reorder_properties(mut object: JsObject, order: &[JsString]) -> JsObject {
    let mut reordered = JsObject::new();
    for key in order {
        if let Some(value) = object.shift_remove(key) {
            reordered.insert(key.clone(), value);
        }
    }
    reordered.extend(object);
    reordered
}
