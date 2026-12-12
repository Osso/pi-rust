//! Iterative drop, clone and equality for deep `JsValue` trees, and moving variants out through `JsValueParts`.

use super::*;

/// Drops nested arrays and objects iteratively, so a deeply nested value (for example a long
/// session tree) cannot exhaust the stack the way the derived recursive drop does.
impl Drop for JsValue {
    fn drop(&mut self) {
        let has_nested_container = match self {
            JsValue::Array(items) => items.iter().any(JsValue::is_nonempty_container),
            JsValue::Object(object) => object.values().any(JsValue::is_nonempty_container),
            _ => false,
        };
        if !has_nested_container {
            return;
        }
        let mut pending = vec![std::mem::take(self)];
        while let Some(mut value) = pending.pop() {
            match &mut value {
                JsValue::Array(items) => pending.extend(items.drain(..).filter(Self::is_nonempty_container)),
                JsValue::Object(object) => pending.extend(
                    object
                        .drain(..)
                        .map(|(_, child)| child)
                        .filter(Self::is_nonempty_container),
                ),
                _ => {}
            }
        }
    }
}

impl JsValue {
    fn is_nonempty_container(&self) -> bool {
        match self {
            JsValue::Array(items) => !items.is_empty(),
            JsValue::Object(object) => !object.is_empty(),
            _ => false,
        }
    }
}

impl Clone for JsValue {
    fn clone(&self) -> Self {
        let mut open: Vec<CloneFrame<'_>> = Vec::new();
        let mut next = self;
        loop {
            let mut finished = match next {
                JsValue::Null => Some(JsValue::Null),
                JsValue::Bool(flag) => Some(JsValue::Bool(*flag)),
                JsValue::Number(number) => Some(JsValue::Number(*number)),
                JsValue::String(text) => Some(JsValue::String(text.clone())),
                JsValue::Array(items) => {
                    open.push(CloneFrame::Array(items.iter(), Vec::with_capacity(items.len())));
                    None
                }
                JsValue::Object(object) => {
                    let copy = JsObject::with_capacity(object.len());
                    open.push(CloneFrame::Object(object.iter(), copy, JsString::default()));
                    None
                }
            };
            loop {
                let Some(frame) = open.last_mut() else {
                    return finished.expect("the root value is finished");
                };
                if let Some(value) = finished.take() {
                    frame.push(value);
                }
                if let Some(child) = frame.next_child() {
                    next = child;
                    break;
                }
                finished = open.pop().map(CloneFrame::finish);
            }
        }
    }
}

/// A container being cloned: its remaining source members and the copied members so far.
enum CloneFrame<'a> {
    Array(std::slice::Iter<'a, JsValue>, Vec<JsValue>),
    Object(indexmap::map::Iter<'a, JsString, JsValue>, JsObject, JsString),
}

impl<'a> CloneFrame<'a> {
    fn next_child(&mut self) -> Option<&'a JsValue> {
        match self {
            CloneFrame::Array(source, _) => source.next(),
            CloneFrame::Object(source, _, key) => source.next().map(|(next_key, child)| {
                *key = next_key.clone();
                child
            }),
        }
    }

    fn push(&mut self, value: JsValue) {
        match self {
            CloneFrame::Array(_, items) => items.push(value),
            CloneFrame::Object(_, object, key) => {
                object.insert(std::mem::take(key), value);
            }
        }
    }

    fn finish(self) -> JsValue {
        match self {
            CloneFrame::Array(_, items) => JsValue::Array(items),
            CloneFrame::Object(_, object, _) => JsValue::Object(object),
        }
    }
}

impl PartialEq for JsValue {
    fn eq(&self, other: &Self) -> bool {
        let mut pending = vec![(self, other)];
        while let Some(pair) = pending.pop() {
            match pair {
                (JsValue::Null, JsValue::Null) => {}
                (JsValue::Bool(left), JsValue::Bool(right)) if left == right => {}
                (JsValue::Number(left), JsValue::Number(right)) if left == right => {}
                (JsValue::String(left), JsValue::String(right)) if left == right => {}
                (JsValue::Array(left), JsValue::Array(right)) if left.len() == right.len() => {
                    pending.extend(left.iter().zip(right));
                }
                (JsValue::Object(left), JsValue::Object(right)) if left.len() == right.len() => {
                    if !enqueue_object_pairs(left, right, &mut pending) {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

fn enqueue_object_pairs<'a>(
    left: &'a JsObject,
    right: &'a JsObject,
    pending: &mut Vec<(&'a JsValue, &'a JsValue)>,
) -> bool {
    for (key, value) in left {
        let Some(other) = right.get(key) else {
            return false;
        };
        pending.push((value, other));
    }
    true
}

/// Shared `null` for index lookups; `JsValue` has a `Drop` impl, so `&JsValue::Null` cannot be
/// promoted to a static reference.
pub static JS_NULL: JsValue = JsValue::Null;

/// The variants of a [`JsValue`], moved out of it. `JsValue` implements `Drop`, so its fields
/// cannot be moved out by pattern matching; match on `value.into_parts()` instead.
#[derive(Debug)]
pub enum JsValueParts {
    Null,
    Bool(bool),
    Number(f64),
    String(JsString),
    Array(Vec<JsValue>),
    Object(JsObject),
}

impl JsValueParts {
    pub fn into_value(self) -> JsValue {
        match self {
            JsValueParts::Null => JsValue::Null,
            JsValueParts::Bool(flag) => JsValue::Bool(flag),
            JsValueParts::Number(number) => JsValue::Number(number),
            JsValueParts::String(text) => JsValue::String(text),
            JsValueParts::Array(items) => JsValue::Array(items),
            JsValueParts::Object(object) => JsValue::Object(object),
        }
    }
}

impl JsValue {
    pub fn into_object(self) -> Option<JsObject> {
        match self.into_parts() {
            JsValueParts::Object(object) => Some(object),
            _ => None,
        }
    }

    pub fn into_array(self) -> Option<Vec<JsValue>> {
        match self.into_parts() {
            JsValueParts::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn into_js_string(self) -> Option<JsString> {
        match self.into_parts() {
            JsValueParts::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn into_parts(mut self) -> JsValueParts {
        match &mut self {
            JsValue::Null => JsValueParts::Null,
            JsValue::Bool(flag) => JsValueParts::Bool(*flag),
            JsValue::Number(number) => JsValueParts::Number(*number),
            JsValue::String(text) => JsValueParts::String(std::mem::take(text)),
            JsValue::Array(items) => JsValueParts::Array(std::mem::take(items)),
            JsValue::Object(object) => JsValueParts::Object(std::mem::take(object)),
        }
    }
}
