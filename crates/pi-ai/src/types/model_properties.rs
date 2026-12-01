//! Unknown-only model properties and original key order; known values remain in typed fields.
use pi_js_compat::js_json::JsValueParts;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use serde::{Serialize, Serializer};

#[derive(Clone, Default)]
pub struct ModelProperties {
    order: Vec<JsString>,
    extra: JsObject,
    runtime_pool_owner_id: Option<u64>,
}

impl std::fmt::Debug for ModelProperties {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModelProperties")
            .field("order", &self.order)
            .field("extra", &self.extra)
            .finish()
    }
}

impl PartialEq for ModelProperties {
    fn eq(&self, other: &Self) -> bool {
        // Ordering is serialization metadata, not a second set of model values.
        self.extra == other.extra
    }
}

impl ModelProperties {
    pub fn extra(&self) -> &JsObject {
        &self.extra
    }

    /// Runtime-only owner tag for pool models; it is not serialized or compared.
    pub fn runtime_pool_owner_id(&self) -> Option<u64> {
        self.runtime_pool_owner_id
    }

    /// Attach a runtime-only owner tag to a model returned by a registry.
    pub fn set_runtime_pool_owner_id(&mut self, owner_id: u64) {
        self.runtime_pool_owner_id = Some(owner_id);
    }

    /// Properties for a model built from an object literal: `keys` is the literal's key order.
    pub fn with_key_order(keys: &[&str]) -> Self {
        Self {
            order: keys.iter().map(|key| JsString::from(*key)).collect(),
            ..Self::default()
        }
    }

    pub(super) fn split(object: JsObject, fields: &[&str]) -> (JsObject, Self) {
        let order = object.keys().cloned().collect();
        let (known, extra) = object
            .into_iter()
            .partition(|(key, _)| fields.iter().any(|field| key == *field));
        (
            known,
            Self {
                order,
                extra,
                runtime_pool_owner_id: None,
            },
        )
    }

    pub fn decode<T: serde::de::DeserializeOwned>(
        value: JsValue,
        fields: &[&str],
    ) -> Result<(T, Self), serde_json::Error> {
        let JsValueParts::Object(object) = value.into_parts() else {
            return Err(serde::de::Error::custom("model property must be an object"));
        };
        let (known, properties) = Self::split(object, fields);
        Ok((js_json::from_value(&JsValue::Object(known))?, properties))
    }

    pub fn serialize<S: Serializer, T: Serialize>(&self, fields: &T, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = serde_json::to_string(fields).map_err(serde::ser::Error::custom)?;
        let value = js_json::parse_lossless(wire).map_err(serde::ser::Error::custom)?;
        let JsValueParts::Object(known) = value.into_parts() else {
            return Err(serde::ser::Error::custom("model fields must serialize as an object"));
        };
        JsValue::Object(self.reorder(known)).serialize(serializer)
    }

    pub(super) fn reorder(&self, mut known: JsObject) -> JsObject {
        let mut ordered = JsObject::new();
        for key in &self.order {
            if let Some(value) = known.shift_remove(key).or_else(|| self.extra.get(key).cloned()) {
                ordered.insert(key.clone(), value);
            }
        }
        ordered.extend(known);
        ordered
    }
}
