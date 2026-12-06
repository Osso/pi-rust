//! TypeBox `Value.Convert`: schema-driven value conversion.

use super::*;

pub(super) enum Conversion {
    InPlace,
    Replaced(Value),
}

pub(super) fn apply_conversion(value: &mut Value, conversion: Conversion) {
    if let Conversion::Replaced(next) = conversion {
        *value = next;
    }
}

fn convert_in_place(value: &mut Value, schema: &Value, context: &JsObject) {
    let conversion = convert(schema, value, context);
    apply_conversion(value, conversion);
}

fn convert_literal_in_place(value: &mut Value, constant: &Value) {
    let conversion = convert_literal(constant, value);
    apply_conversion(value, conversion);
}

pub(super) fn convert(schema: &Value, value: &mut Value, context: &JsObject) -> Conversion {
    let Some(object) = schema.as_object() else {
        return Conversion::InPlace;
    };
    if let Some(conversion) = convert_reference(schema, object, value, context) {
        return conversion;
    }
    if let Some(members) = array_field(schema, "enum") {
        return convert_enum(members, value);
    }
    if let Some(members) = array_field(schema, "allOf") {
        for member in members {
            convert_in_place(value, member, context);
        }
        return Conversion::InPlace;
    }
    if let Some(constant) = schema.get("const") {
        return convert_literal(constant, value);
    }
    if let Some(members) = array_field(schema, "anyOf") {
        return convert_union(members, schema, value, context);
    }
    convert_typed(schema, object, value, context)
}

fn convert_reference(schema: &Value, object: &JsObject, value: &mut Value, context: &JsObject) -> Option<Conversion> {
    if object.contains_key("$defs")
        && let Some(reference) = string_field(schema, "$ref")
    {
        let mut merged = context.clone();
        if let Some(definitions) = object_field(schema, "$defs") {
            for (key, definition) in definitions {
                merged.insert(key.clone(), definition.clone());
            }
        }
        return Some(match merged.get(&reference) {
            Some(target) => convert(target, value, &merged),
            None => Conversion::InPlace,
        });
    }
    if let Some(reference) = string_field(schema, "$ref") {
        return Some(match context.get(&reference) {
            Some(target) => convert(target, value, context),
            None => Conversion::InPlace,
        });
    }
    None
}

fn convert_typed(schema: &Value, object: &JsObject, value: &mut Value, context: &JsObject) -> Conversion {
    match string_field(schema, "type").as_deref() {
        Some("array") => convert_array(schema.get("items"), value, context),
        Some("object") => {
            if object.contains_key("patternProperties") {
                convert_record(object, value, context)
            } else {
                convert_object(object, value, context)
            }
        }
        Some("integer") => replace_if_changed(value, try_integer(value)),
        Some("number") => replace_if_changed(value, try_number(value)),
        Some("boolean") => replace_if_changed(value, try_boolean(value)),
        Some("null") => replace_if_changed(value, try_null(value)),
        Some("string") => replace_if_changed(value, try_string(value)),
        _ => Conversion::InPlace,
    }
}

fn replace_if_changed(value: &Value, next: Option<Value>) -> Conversion {
    match next {
        Some(next) if next != *value => Conversion::Replaced(next),
        _ => Conversion::InPlace,
    }
}

fn convert_literal(constant: &Value, value: &Value) -> Conversion {
    if js_equal(constant, value) {
        return Conversion::InPlace;
    }
    let converted = match constant {
        Value::String(_) => try_string(value),
        Value::Bool(_) => try_boolean(value),
        Value::Number(_) => try_number(value),
        _ => None,
    };
    match converted {
        Some(converted) if js_equal(constant, &converted) => Conversion::Replaced(converted),
        _ => Conversion::InPlace,
    }
}

fn convert_enum(members: &[Value], value: &Value) -> Conversion {
    if members.iter().any(|member| js_equal(member, value)) {
        return Conversion::InPlace;
    }
    for member in members {
        let mut candidate = value.clone();
        convert_literal_in_place(&mut candidate, member);
        if members.iter().any(|member| js_equal(member, &candidate)) {
            return Conversion::Replaced(candidate);
        }
    }
    Conversion::InPlace
}

fn convert_union(members: &[Value], union_schema: &Value, value: &Value, context: &JsObject) -> Conversion {
    if members.iter().any(|member| check(member, value)) {
        return Conversion::InPlace;
    }
    for member in members {
        let mut candidate = value.clone();
        convert_in_place(&mut candidate, member, context);
        if check(union_schema, &candidate) {
            return Conversion::Replaced(candidate);
        }
    }
    Conversion::InPlace
}

fn convert_array(items: Option<&Value>, value: &mut Value, context: &JsObject) -> Conversion {
    match items {
        Some(Value::Array(item_schemas)) => convert_tuple(item_schemas, value, context),
        Some(item_schema) if item_schema.is_object() => convert_array_items(item_schema, value, context),
        _ => Conversion::InPlace,
    }
}

fn convert_tuple(item_schemas: &[Value], value: &mut Value, context: &JsObject) -> Conversion {
    if let Value::Array(values) = value {
        for (index, item) in values.iter_mut().enumerate() {
            if let Some(item_schema) = item_schemas.get(index) {
                convert_in_place(item, item_schema, context);
            }
        }
    }
    Conversion::InPlace
}

fn convert_array_items(item_schema: &Value, value: &mut Value, context: &JsObject) -> Conversion {
    if let Value::Array(values) = value {
        for item in values.iter_mut() {
            convert_in_place(item, item_schema, context);
        }
        return Conversion::InPlace;
    }
    // TypeBox's `TryArray` wraps non-arrays before mapping.
    let mut wrapped = value.clone();
    convert_in_place(&mut wrapped, item_schema, context);
    Conversion::Replaced(Value::Array(vec![wrapped]))
}

fn convert_object(schema: &JsObject, value: &mut Value, context: &JsObject) -> Conversion {
    let Some(map) = value.as_object_mut() else {
        return Conversion::InPlace;
    };
    convert_object_properties(schema, map, context);
    convert_object_additional(schema, map, context);
    Conversion::InPlace
}

fn convert_object_properties(schema: &JsObject, map: &mut JsObject, context: &JsObject) {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return;
    };
    for (key, property_schema) in properties {
        if let Some(property) = map.get_mut(key) {
            convert_in_place(property, property_schema, context);
        }
    }
}

fn convert_object_additional(schema: &JsObject, map: &mut JsObject, context: &JsObject) {
    let Some(additional) = schema.get("additionalProperties").filter(|value| value.is_object()) else {
        return;
    };
    let patterns: Vec<JsString> = schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|properties| {
            properties
                .keys()
                .map(|key| JsString::join([JsString::from("^"), key.clone(), JsString::from("$")], ""))
                .collect()
        })
        .unwrap_or_default();
    let keys: Vec<JsString> = map.keys().cloned().collect();
    for pattern in patterns {
        let regex = Regex::new(&pattern).ok();
        for key in &keys {
            if regex.as_ref().is_some_and(|regex| regex.is_match(key)) {
                continue;
            }
            if let Some(property) = map.get_mut(key) {
                convert_in_place(property, additional, context);
            }
        }
    }
}

fn convert_record(schema: &JsObject, value: &mut Value, context: &JsObject) -> Conversion {
    let Some(map) = value.as_object_mut() else {
        return Conversion::InPlace;
    };
    let Some(patterns) = schema.get("patternProperties").and_then(Value::as_object) else {
        return Conversion::InPlace;
    };
    convert_record_patterns(patterns, map, context);
    convert_record_additional(patterns, schema, map, context);
    Conversion::InPlace
}

fn convert_record_patterns(patterns: &JsObject, map: &mut JsObject, context: &JsObject) {
    for (pattern, property_schema) in patterns {
        let regex = Regex::new(pattern).ok();
        let keys: Vec<JsString> = map.keys().cloned().collect();
        for key in keys {
            if regex.as_ref().is_some_and(|regex| regex.is_match(&key))
                && let Some(property) = map.get_mut(&key)
            {
                convert_in_place(property, property_schema, context);
            }
        }
    }
}

fn convert_record_additional(patterns: &JsObject, schema: &JsObject, map: &mut JsObject, context: &JsObject) {
    let Some(additional) = schema.get("additionalProperties").filter(|value| value.is_object()) else {
        return;
    };
    let keys: Vec<JsString> = map.keys().cloned().collect();
    for pattern in patterns.keys() {
        let regex = Regex::new(pattern).ok();
        for key in &keys {
            if regex.as_ref().is_some_and(|regex| regex.is_match(key)) {
                continue;
            }
            if let Some(property) = map.get_mut(key) {
                convert_in_place(property, additional, context);
            }
        }
    }
}

fn try_number(value: &Value) -> Option<Value> {
    match value {
        Value::Number(number) => Some(Value::Number(*number)),
        Value::Bool(boolean) => Some(json!(if *boolean { 1 } else { 0 })),
        Value::Null => Some(json!(0)),
        Value::String(text) => number_from_string(text),
        _ => None,
    }
}

fn number_from_string(text: &JsString) -> Option<Value> {
    let text = text.to_utf8().ok()?;
    if let Some(parsed) = Some(pi_js_compat::number::parse_number(&text)).filter(|parsed| parsed.is_finite()) {
        return Some(Value::Number(parsed));
    }
    let lowercase = text.to_lowercase();
    if lowercase == "false" {
        return Some(json!(0));
    }
    if lowercase == "true" {
        return Some(json!(1));
    }
    let digits = text.strip_suffix('n')?;
    let unsigned = digits.strip_prefix('-').unwrap_or(digits);
    if !is_canonical_integer(unsigned) {
        return None;
    }
    let value: i64 = digits.parse().ok()?;
    // TypeBox converts bigint-like strings only within `Number.MAX_SAFE_INTEGER`.
    (value.unsigned_abs() <= 9_007_199_254_740_991).then(|| Value::Number(value as f64))
}

/// TypeBox `TryBigInt` integer pattern: `0` or a non-zero digit followed by digits.
fn is_canonical_integer(digits: &str) -> bool {
    digits == "0"
        || (matches!(digits.as_bytes().first(), Some(b'1'..=b'9')) && digits.bytes().all(|byte| byte.is_ascii_digit()))
}

fn try_integer(value: &Value) -> Option<Value> {
    try_number(value).map(|number| {
        let parsed = number.as_f64().unwrap_or(0.0);
        Value::Number(parsed.trunc())
    })
}

fn try_boolean(value: &Value) -> Option<Value> {
    match value {
        Value::Bool(boolean) => Some(json!(*boolean)),
        Value::Number(number) => match *number {
            0.0 => Some(json!(false)),
            1.0 => Some(json!(true)),
            _ => None,
        },
        Value::Null => Some(json!(false)),
        Value::String(text) => {
            let lowercase = text.to_utf8().ok()?.to_lowercase();
            if lowercase == "false" || text == "0" {
                Some(json!(false))
            } else if lowercase == "true" || text == "1" {
                Some(json!(true))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn try_string(value: &Value) -> Option<Value> {
    match value {
        Value::String(text) => Some(Value::String(text.clone())),
        Value::Bool(boolean) => Some(Value::String(boolean.to_string().into())),
        Value::Number(number) => Some(Value::String(js_number_to_string(*number).into())),
        Value::Null => Some(json!("null")),
        _ => None,
    }
}

fn try_null(value: &Value) -> Option<Value> {
    match value {
        Value::Null => Some(Value::Null),
        Value::Bool(false) => Some(Value::Null),
        Value::Number(number) if *number == 0.0 => Some(Value::Null),
        Value::String(text) => {
            let lowercase = text.to_utf8().ok()?.to_lowercase();
            if lowercase == "undefined" || lowercase == "null" || text.is_empty() || text == "0" {
                Some(Value::Null)
            } else {
                None
            }
        }
        _ => None,
    }
}
