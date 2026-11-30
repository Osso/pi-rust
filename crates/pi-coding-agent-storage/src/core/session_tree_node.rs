//! Non-recursive traits for [`SessionTreeNode`]. A linear session has one tree level per entry
//! (sessions with 200k entries exist), so derived recursive clone, drop and serde exhaust the stack.
//! Serde goes through [`JsValue`], whose stringify, parse and drop are iterative.

use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};

use super::session_manager::{SessionEntry, SessionTreeNode};

impl SessionTreeNode {
    /// Builds a value for every root bottom-up: `build` receives a node and its children's values.
    fn fold<T, E>(roots: &[Self], mut build: impl FnMut(&Self, Vec<T>) -> Result<T, E>) -> Result<Vec<T>, E> {
        let mut levels = vec![roots.iter()];
        let mut open: Vec<(&Self, Vec<T>)> = Vec::new();
        let mut built = Vec::with_capacity(roots.len());
        while let Some(level) = levels.last_mut() {
            if let Some(node) = level.next() {
                open.push((node, Vec::with_capacity(node.children.len())));
                levels.push(node.children.iter());
                continue;
            }
            levels.pop();
            let Some((node, children)) = open.pop() else {
                break;
            };
            let value = build(node, children)?;
            match open.last_mut() {
                Some((_, siblings)) => siblings.push(value),
                None => built.push(value),
            }
        }
        Ok(built)
    }

    fn to_js_value(&self) -> Result<JsValue, serde_json::Error> {
        let mut values = Self::fold(std::slice::from_ref(self), |node, children| {
            let mut object = JsObject::new();
            object.insert("entry".into(), js_json::to_value(&node.entry)?);
            object.insert("children".into(), JsValue::Array(children));
            if let Some(label) = &node.label {
                object.insert("label".into(), JsValue::String(label.clone()));
            }
            if let Some(timestamp) = &node.label_timestamp {
                object.insert("labelTimestamp".into(), JsValue::String(timestamp.clone()));
            }
            Ok(JsValue::Object(object))
        })?;
        Ok(values.pop().expect("one root"))
    }

    fn from_js_value(value: JsValue) -> Result<Self, String> {
        let (mut node, children) = Self::split_js_value(value)?;
        let mut open: Vec<(Self, std::vec::IntoIter<JsValue>)> = Vec::new();
        let mut pending = children.into_iter();
        loop {
            if let Some(child) = pending.next() {
                let (child, grandchildren) = Self::split_js_value(child)?;
                open.push((std::mem::replace(&mut node, child), pending));
                pending = grandchildren.into_iter();
                continue;
            }
            let Some((mut parent, siblings)) = open.pop() else {
                return Ok(node);
            };
            parent.children.push(node);
            node = parent;
            pending = siblings;
        }
    }

    /// Decodes one node without its children, which are returned still encoded.
    fn split_js_value(value: JsValue) -> Result<(Self, Vec<JsValue>), String> {
        let mut object = value.into_object().ok_or("session tree node must be an object")?;
        let entry = object.shift_remove("entry").ok_or("missing field `entry`")?;
        let entry: SessionEntry = js_json::from_value(&entry).map_err(|error| error.to_string())?;
        let children = object
            .shift_remove("children")
            .ok_or("missing field `children`")?
            .into_array()
            .ok_or("session tree children must be an array")?;
        let node = Self {
            entry,
            children: Vec::with_capacity(children.len()),
            label: optional_string(&mut object, "label")?,
            label_timestamp: optional_string(&mut object, "labelTimestamp")?,
        };
        Ok((node, children))
    }
}

fn optional_string(object: &mut JsObject, key: &str) -> Result<Option<JsString>, String> {
    match object.shift_remove(key) {
        None | Some(JsValue::Null) => Ok(None),
        Some(value) => value
            .into_js_string()
            .map(Some)
            .ok_or_else(|| format!("session tree `{key}` must be a string")),
    }
}

impl Clone for SessionTreeNode {
    fn clone(&self) -> Self {
        let cloned = Self::fold(std::slice::from_ref(self), |node, children| {
            Ok::<_, std::convert::Infallible>(Self {
                entry: node.entry.clone(),
                children,
                label: node.label.clone(),
                label_timestamp: node.label_timestamp.clone(),
            })
        });
        match cloned {
            Ok(mut roots) => roots.pop().expect("one root"),
            Err(never) => match never {},
        }
    }
}

impl Drop for SessionTreeNode {
    fn drop(&mut self) {
        let mut pending = std::mem::take(&mut self.children);
        while let Some(mut node) = pending.pop() {
            pending.append(&mut node.children);
        }
    }
}

impl serde::Serialize for SessionTreeNode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_js_value()
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for SessionTreeNode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::from_js_value(JsValue::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}
