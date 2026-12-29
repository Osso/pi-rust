use serde_json::{Map, Value};

type Fields = Map<String, Value>;
const ANY: Value = Value::Bool(true);

/// Prove that the current Pi tool schema accepts every input the previous one accepted.
/// This is a sufficient check, not a general JSON Schema containment test.
pub(super) fn accepts_previous_schema(previous: &Value, current: &Value) -> bool {
    previous == current || (is_supported(previous) && is_supported(current) && accepts(previous, current))
}

fn is_supported(schema: &Value) -> bool {
    match schema {
        Value::Bool(_) => true,
        Value::Object(fields) => fields
            .iter()
            .all(|(keyword, value)| is_supported_keyword(keyword, value)),
        _ => false,
    }
}

fn is_supported_keyword(keyword: &str, value: &Value) -> bool {
    match keyword {
        "description" | "title" | "format" | "pattern" => value.is_string(),
        "examples" => value.is_array(),
        "type" => matches!(
            value.as_str(),
            Some("object" | "array" | "string" | "integer" | "number" | "boolean" | "null")
        ),
        "properties" | "patternProperties" => value
            .as_object()
            .is_some_and(|fields| fields.values().all(is_supported)),
        "additionalProperties" | "items" => is_supported(value),
        "required" => value.as_array().is_some_and(|names| names.iter().all(Value::is_string)),
        "anyOf" => value
            .as_array()
            .is_some_and(|branches| !branches.is_empty() && branches.iter().all(is_supported)),
        "enum" => value.as_array().is_some_and(|choices| !choices.is_empty()),
        "minimum" | "maximum" => value.is_number(),
        "minLength" | "maxLength" | "minItems" | "maxItems" => value.is_u64(),
        "const" | "default" => true,
        // In particular, references in an unchanged branch could point into a changed one.
        _ => false,
    }
}

fn accepts(previous: &Value, current: &Value) -> bool {
    if previous == current || *previous == Value::Bool(false) || *current == ANY {
        return true;
    }
    let Some(current) = current.as_object() else {
        return false;
    };
    let empty = Map::new();
    let previous = previous.as_object().unwrap_or(&empty);
    accepts_object_fields(previous, current, &empty)
        && current
            .iter()
            .all(|(keyword, value)| accepts_keyword(keyword, previous.get(keyword), value))
}

fn accepts_keyword(keyword: &str, previous: Option<&Value>, current: &Value) -> bool {
    if previous == Some(current) {
        return true;
    }
    match keyword {
        "description" | "title" | "examples" | "properties" | "patternProperties" | "additionalProperties" => true,
        "type" => previous.and_then(Value::as_str) == Some("integer") && current.as_str() == Some("number"),
        "required" => array_values(Some(current))
            .iter()
            .all(|name| array_values(previous).contains(name)),
        "enum" => {
            previous.is_some()
                && array_values(previous)
                    .iter()
                    .all(|choice| array_values(Some(current)).contains(choice))
        }
        "anyOf" => previous.is_some() && accepts_union(array_values(previous), array_values(Some(current))),
        "items" => accepts(previous.unwrap_or(&ANY), current),
        "minimum" | "minLength" | "minItems" => integer_bounds(previous, current).is_some_and(|(old, new)| new <= old),
        "maximum" | "maxLength" | "maxItems" => integer_bounds(previous, current).is_some_and(|(old, new)| new >= old),
        _ => false,
    }
}

fn integer_bounds(previous: Option<&Value>, current: &Value) -> Option<(i64, i64)> {
    Some((previous?.as_i64()?, current.as_i64()?))
}

fn array_values(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn accepts_union(previous: &[Value], current: &[Value]) -> bool {
    previous.iter().all(|old| current.iter().any(|new| accepts(old, new)))
}

fn accepts_object_fields(previous: &Fields, current: &Fields, empty: &Fields) -> bool {
    let old_properties = schema_map(previous, "properties", empty);
    let new_properties = schema_map(current, "properties", empty);
    let old_patterns = schema_map(previous, "patternProperties", empty);
    let new_patterns = schema_map(current, "patternProperties", empty);
    if !accepts_patterns(old_patterns, new_patterns) {
        return false;
    }
    // A property absent from the old map may still be allowed by an old pattern.
    if !old_patterns.is_empty() && !same_keys(old_properties, new_properties) {
        return false;
    }

    let old_extra = previous.get("additionalProperties").unwrap_or(&ANY);
    let new_extra = current.get("additionalProperties").unwrap_or(&ANY);
    accepts(old_extra, new_extra)
        && new_properties
            .iter()
            .all(|(name, schema)| accepts(old_properties.get(name).unwrap_or(old_extra), schema))
        && old_properties
            .iter()
            .all(|(name, schema)| new_properties.contains_key(name) || accepts(schema, new_extra))
}

fn schema_map<'a>(schema: &'a Fields, keyword: &str, empty: &'a Fields) -> &'a Fields {
    schema.get(keyword).and_then(Value::as_object).unwrap_or(empty)
}

fn same_keys(previous: &Fields, current: &Fields) -> bool {
    previous.len() == current.len() && previous.keys().all(|key| current.contains_key(key))
}

fn accepts_patterns(previous: &Fields, current: &Fields) -> bool {
    same_keys(previous, current)
        && previous
            .iter()
            .all(|(pattern, schema)| current.get(pattern).is_some_and(|new| accepts(schema, new)))
}

#[cfg(test)]
mod tests {
    use super::accepts_previous_schema;
    use serde_json::{Value, json};

    fn assert_widens(previous: Value, current: Value) {
        assert!(accepts_previous_schema(&previous, &current), "{previous} → {current}");
        assert!(!accepts_previous_schema(&current, &previous), "{current} → {previous}");
    }

    #[test]
    fn accepts_description_changes_inside_pattern_maps_and_arrays() {
        let previous = json!({"type": "object", "patternProperties": {"^.*$": {
            "type": "array", "items": {"type": "string", "pattern": "\\S", "description": "Old wording"}
        }}});
        let mut current = previous.clone();
        current["patternProperties"]["^.*$"]["items"]["description"] = json!("New wording");
        assert!(accepts_previous_schema(&previous, &current));
        assert!(accepts_previous_schema(&current, &previous));
    }

    #[test]
    fn accepts_an_optional_property_added_to_a_closed_object_only() {
        let closed = json!({"type": "object", "additionalProperties": false});
        let open = json!({"type": "object"});
        let named = json!({"type": "object", "properties": {"description": {"type": "string"}}});
        let mut closed_named = named.clone();
        closed_named["additionalProperties"] = json!(false);
        assert_widens(closed.clone(), closed_named);
        assert_widens(closed, open.clone());
        assert_widens(named, open);
    }

    #[test]
    fn accepts_removing_required_names_but_not_replacing_them() {
        let previous = json!({"type": "object", "required": ["mode", "path"]});
        let current = json!({"type": "object", "required": ["path"]});
        assert_widens(previous, current.clone());
        assert_widens(current.clone(), json!({"type": "object"}));
        assert!(!accepts_previous_schema(
            &current,
            &json!({"type": "object", "required": ["mode"]})
        ));
    }

    #[test]
    fn accepts_more_enum_choices_and_literal_union_branches() {
        assert_widens(
            json!({"enum": ["list", "withdraw"]}),
            json!({"enum": ["inspect", "withdraw", "list"]}),
        );
        assert_widens(
            json!({"anyOf": [{"type": "string", "const": "start"}]}),
            json!({"anyOf": [{"type": "string", "const": "start"}, {"type": "string", "const": "stop"}]}),
        );
    }

    #[test]
    fn checks_item_types_and_bounds() {
        let integers = json!({"type": "array", "minItems": 2, "items": {"type": "integer", "maximum": 10}});
        let numbers = json!({"type": "array", "minItems": 1, "items": {"type": "number", "maximum": 20}});
        assert_widens(integers, numbers);
        assert!(!accepts_previous_schema(
            &json!({"type": "string"}),
            &json!({"type": "integer"})
        ));
    }

    #[test]
    fn rejects_changes_with_uncertain_semantics() {
        let previous = json!({"type": "object", "properties": {"path": {"$ref": "other.json"}}, "required": ["path"]});
        let current = json!({"type": "object", "properties": {"path": {"$ref": "other.json"}}});
        assert!(accepts_previous_schema(&previous, &previous));
        assert!(!accepts_previous_schema(&previous, &current));

        let mut patterned = json!({"type": "object", "additionalProperties": false, "patternProperties": {"^.*$": {}}});
        let previous = patterned.clone();
        patterned["properties"] = json!({"name": {"type": "string"}});
        assert!(!accepts_previous_schema(&previous, &patterned));
    }
}
