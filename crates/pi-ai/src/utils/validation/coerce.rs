//! Plain JSON schema coercion (`coerceWithJsonSchema`).

use super::*;

fn coerce_in_place(value: &mut Value, schema: &Value) {
    let conversion = coerce_into(schema, value);
    apply_conversion(value, conversion);
}

pub(super) fn coerce(schema: &Value, mut value: Value) -> Value {
    coerce_in_place(&mut value, schema);
    value
}

fn coerce_into(schema: &Value, value: &mut Value) -> Conversion {
    let Some(object) = schema.as_object() else {
        return Conversion::InPlace;
    };
    if array_field(schema, "oneOf").is_some() && check(schema, value) {
        return Conversion::InPlace;
    }
    coerce_composition_keywords(schema, value);
    coerce_typed(object, value);
    Conversion::InPlace
}

fn coerce_composition_keywords(schema: &Value, value: &mut Value) {
    if let Some(all_of) = array_field(schema, "allOf") {
        for nested in all_of {
            coerce_in_place(value, nested);
        }
    }
    if let Some(any_of) = array_field(schema, "anyOf") {
        let conversion = coerce_union(any_of, value);
        apply_conversion(value, conversion);
    }
    if let Some(one_of) = array_field(schema, "oneOf") {
        let conversion = coerce_union(one_of, value);
        apply_conversion(value, conversion);
    }
}

fn coerce_typed(schema: &JsObject, value: &mut Value) {
    let types = schema_types(schema);
    let matches_union_member = types.len() > 1 && types.iter().any(|schema_type| matches_json_type(value, schema_type));
    if !types.is_empty() && !matches_union_member {
        coerce_primitive(&types, value);
    }
    if types.iter().any(|schema_type| schema_type == "object") && value.is_object() {
        apply_object_coercion(value, schema);
    }
    if types.iter().any(|schema_type| schema_type == "array") && value.is_array() {
        apply_array_coercion(value, schema);
    }
}

fn coerce_primitive(types: &[String], value: &mut Value) {
    for schema_type in types {
        if let Some(candidate) = coerce_primitive_by_type(value, schema_type) {
            *value = candidate;
            break;
        }
    }
}

fn coerce_union(schemas: &[Value], value: &Value) -> Conversion {
    for schema in schemas {
        let mut candidate = value.clone();
        coerce_in_place(&mut candidate, schema);
        if check(schema, &candidate) {
            return Conversion::Replaced(candidate);
        }
    }
    Conversion::InPlace
}

fn schema_types(object: &JsObject) -> Vec<String> {
    match object.get("type") {
        Some(Value::String(schema_type)) => schema_type.to_utf8().ok().into_iter().collect(),
        Some(Value::Array(types)) => types.iter().filter_map(schema_text).collect(),
        _ => Vec::new(),
    }
}

fn matches_json_type(value: &Value, schema_type: &str) -> bool {
    match schema_type {
        "number" => value.as_f64().is_some(),
        "integer" => value
            .as_f64()
            .is_some_and(|number| number.is_finite() && number.fract() == 0.0),
        "boolean" => value.as_bool().is_some(),
        "string" => value.is_string(),
        "null" => value.is_null(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => false,
    }
}

fn coerce_primitive_by_type(value: &Value, schema_type: &str) -> Option<Value> {
    match schema_type {
        "number" => coerce_number(value, false),
        "integer" => coerce_number(value, true),
        "boolean" => coerce_boolean(value),
        "string" => match value {
            Value::Null => Some(json!("")),
            Value::Number(number) => Some(Value::String(js_number_to_string(*number).into())),
            Value::Bool(boolean) => Some(Value::String(boolean.to_string().into())),
            _ => None,
        },
        "null" => match value {
            Value::String(text) if text.is_empty() => Some(Value::Null),
            Value::Number(number) if *number == 0.0 => Some(Value::Null),
            Value::Bool(false) => Some(Value::Null),
            _ => None,
        },
        _ => None,
    }
}

fn coerce_boolean(value: &Value) -> Option<Value> {
    match value {
        Value::Null => Some(json!(false)),
        Value::String(text) if text == "true" => Some(json!(true)),
        Value::String(text) if text == "false" => Some(json!(false)),
        Value::Number(number) if *number == 1.0 => Some(json!(true)),
        Value::Number(number) if *number == 0.0 => Some(json!(false)),
        _ => None,
    }
}

fn coerce_number(value: &Value, integer: bool) -> Option<Value> {
    match value {
        Value::Null => Some(json!(0)),
        Value::String(text) if !text.trim().is_empty() => {
            let parsed = Some(parse_number(text)).filter(|parsed| parsed.is_finite())?;
            if integer && parsed.fract() != 0.0 {
                return None;
            }
            Some(Value::Number(parsed))
        }
        Value::Bool(boolean) => Some(json!(if *boolean { 1 } else { 0 })),
        _ => None,
    }
}

fn apply_object_coercion(value: &mut Value, schema: &JsObject) {
    let Some(map) = value.as_object_mut() else {
        return;
    };
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(properties) = properties {
        for (key, property_schema) in properties {
            if let Some(property) = map.get_mut(key) {
                coerce_in_place(property, property_schema);
            }
        }
    }
    let Some(additional) = schema.get("additionalProperties").filter(|value| value.is_object()) else {
        return;
    };
    let defined: Vec<&JsString> = properties
        .map(|properties| properties.keys().collect())
        .unwrap_or_default();
    let keys: Vec<JsString> = map.keys().cloned().collect();
    for key in keys {
        if defined.iter().any(|defined| **defined == key) {
            continue;
        }
        if let Some(property) = map.get_mut(&key) {
            coerce_in_place(property, additional);
        }
    }
}

fn apply_array_coercion(value: &mut Value, schema: &JsObject) {
    let Some(values) = value.as_array_mut() else {
        return;
    };
    match schema.get("items") {
        Some(Value::Array(item_schemas)) => {
            for (index, item) in values.iter_mut().enumerate() {
                if let Some(item_schema) = item_schemas.get(index) {
                    coerce_in_place(item, item_schema);
                }
            }
        }
        Some(item_schema) if item_schema.is_object() => {
            for item in values.iter_mut() {
                coerce_in_place(item, item_schema);
            }
        }
        _ => {}
    }
}
