//! Schema traversal, reference resolution, and whole-schema keyword checks.

use super::super::{
    JsObject, JsString, Value, array_field, clone_in_js_order, is_schema, js_equal, resolve_ref, schema_text,
};
use super::arrays::collect_array_keywords;
use super::objects::collect_object_keywords;
use super::{
    Issue, Issues, check_with, collect_issues, collect_number_keywords, collect_string_keywords, scratch_issues,
};

/// TypeBox-style validation lines (`  - path: message`) for a schema compiled by `Compile(...).Errors`.
pub fn schema_error_lines(schema: &Value, value: &Value) -> Vec<JsString> {
    let schema = clone_in_js_order(schema);
    let value = clone_in_js_order(value);
    collect_issues(&schema, &value).items.iter().map(Issue::line).collect()
}

pub(super) fn collect_schema(
    root: &Value,
    base: &Value,
    schema: &Value,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let base = if schema.get("$id").is_some() { schema } else { base };
    if schema.as_bool() == Some(false) {
        issues.message(instance_path, "schema is false".to_owned());
        return;
    }
    let Some(object) = schema.as_object() else {
        return;
    };
    collect_type(object, instance_path, value, issues);
    collect_value_keywords(root, base, object, instance_path, value, issues);
    collect_composition_keywords(root, base, schema, object, instance_path, value, issues);
}

fn collect_value_keywords(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    if value.is_object() {
        collect_object_keywords(root, base, schema, instance_path, value, issues);
    }
    if value.is_array() {
        collect_array_keywords(root, base, schema, instance_path, value, issues);
    }
    if let Some(text) = value.as_string() {
        collect_string_keywords(schema, instance_path, text, issues);
    }
    if let Some(number) = value.as_f64().filter(|number| number.is_finite()) {
        collect_number_keywords(schema, instance_path, number, issues);
    }
}

fn collect_composition_keywords(
    root: &Value,
    base: &Value,
    schema: &Value,
    object: &JsObject,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    collect_ref(root, base, object, instance_path, value, issues);
    collect_const_and_enum(object, instance_path, value, issues);
    collect_if_keyword(root, base, object, instance_path, value, issues);
    collect_not_keyword(root, base, object, instance_path, value, issues);
    collect_all_of(root, base, schema, instance_path, value, issues);
    collect_any_of_keyword(root, base, schema, instance_path, value, issues);
    collect_one_of_keyword(root, base, schema, instance_path, value, issues);
}

fn collect_ref(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let Some(reference) = schema.get("$ref").and_then(Value::as_string) else {
        return;
    };
    // URL resolution takes USVString. Argument and schema strings themselves
    // remain lossless (anchors can alias).
    let reference = pi_js_compat::js_json::encode_node_utf8(reference);
    let target = resolve_ref(root, base, &reference);
    match target {
        Some(target) => collect_schema(root, base, target, instance_path, value, issues),
        None => issues.message(instance_path, "schema is false".to_owned()),
    }
}

fn collect_const_and_enum(schema: &JsObject, instance_path: &JsString, value: &Value, issues: &mut Issues) {
    if let Some(constant) = schema.get("const")
        && !js_equal(constant, value)
    {
        issues.message(instance_path, "must be equal to constant".to_owned());
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array)
        && !values.iter().any(|option| js_equal(option, value))
    {
        issues.message(instance_path, "must be equal to one of the allowed values".to_owned());
    }
}

fn collect_if_keyword(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let Some(if_schema) = schema.get("if").filter(|schema| is_schema(schema)) else {
        return;
    };
    collect_if(root, base, schema, if_schema, instance_path, value, issues);
}

fn collect_not_keyword(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let Some(not_schema) = schema.get("not").filter(|schema| is_schema(schema)) else {
        return;
    };
    if check_with(root, base, not_schema, value) {
        issues.message(instance_path, "must not be valid".to_owned());
    }
}

fn collect_all_of(
    root: &Value,
    base: &Value,
    schema: &Value,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let Some(members) = array_field(schema, "allOf") else {
        return;
    };
    if !members.iter().all(is_schema) {
        return;
    }
    for member in members {
        let failed = scratch_issues(root, base, member, instance_path, value);
        issues.merge(failed);
    }
}

fn collect_any_of_keyword(
    root: &Value,
    base: &Value,
    schema: &Value,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let Some(members) = array_field(schema, "anyOf") else {
        return;
    };
    if !members.iter().all(is_schema) {
        return;
    }
    collect_any_of(root, base, members, instance_path, value, issues);
}

fn collect_one_of_keyword(
    root: &Value,
    base: &Value,
    schema: &Value,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let Some(members) = array_field(schema, "oneOf") else {
        return;
    };
    if !members.iter().all(is_schema) {
        return;
    }
    collect_one_of(root, base, members, instance_path, value, issues);
}

fn collect_type(schema: &JsObject, instance_path: &JsString, value: &Value, issues: &mut Issues) {
    let Some(type_spec) = schema.get("type") else {
        return;
    };
    let valid = match type_spec {
        Value::String(_) => true,
        Value::Array(types) => types.iter().all(Value::is_string),
        _ => false,
    };
    if valid && !check_type(type_spec, value) {
        issues.message(instance_path, type_message(type_spec));
    }
}

fn check_type(type_spec: &Value, value: &Value) -> bool {
    match type_spec {
        Value::String(schema_type) => schema_type.to_utf8().is_ok_and(|name| check_type_name(&name, value)),
        Value::Array(types) => types
            .iter()
            .filter_map(schema_text)
            .any(|schema_type| check_type_name(&schema_type, value)),
        _ => true,
    }
}

fn check_type_name(schema_type: &str, value: &Value) -> bool {
    match schema_type {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "boolean" => value.as_bool().is_some(),
        "integer" => value
            .as_f64()
            .is_some_and(|number| number.is_finite() && number.fract() == 0.0),
        "number" => value.as_f64().is_some_and(f64::is_finite),
        "null" => value.is_null(),
        "string" => value.is_string(),
        _ => true,
    }
}

fn type_message(type_spec: &Value) -> JsString {
    match type_spec {
        Value::String(schema_type) => JsString::join([JsString::from("must be "), schema_type.clone()], ""),
        Value::Array(types) => {
            let names = types.iter().filter_map(Value::as_string);
            JsString::join([JsString::from("must be either "), JsString::join(names, " or ")], "")
        }
        _ => JsString::default(),
    }
}

fn collect_if(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    if_schema: &Value,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let condition = scratch_issues(root, base, if_schema, instance_path, value);
    if condition.is_empty() {
        let Some(then_schema) = schema.get("then").filter(|value| is_schema(value)) else {
            return;
        };
        let then_issues = scratch_issues(root, base, then_schema, instance_path, value);
        if !then_issues.is_empty() {
            issues.message(instance_path, "must match \"then\" schema".to_owned());
        }
        return;
    }
    if let Some(else_schema) = schema.get("else").filter(|value| is_schema(value)) {
        let else_issues = scratch_issues(root, base, else_schema, instance_path, value);
        if !else_issues.is_empty() {
            issues.merge(else_issues);
            issues.message(instance_path, "must match \"else\" schema".to_owned());
        }
    }
}

fn collect_any_of(
    root: &Value,
    base: &Value,
    members: &[Value],
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let mut failures = Vec::new();
    let mut passed = false;
    for member in members {
        let member_issues = scratch_issues(root, base, member, instance_path, value);
        if member_issues.is_empty() {
            passed = true;
        } else {
            failures.push(member_issues);
        }
    }
    if passed {
        return;
    }
    for failure in failures {
        issues.merge(failure);
    }
    issues.message(instance_path, "must match a schema in anyOf".to_owned());
}

fn collect_one_of(
    root: &Value,
    base: &Value,
    members: &[Value],
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let mut failures = Vec::new();
    let mut passed = 0;
    for member in members {
        let member_issues = scratch_issues(root, base, member, instance_path, value);
        if member_issues.is_empty() {
            passed += 1;
        } else {
            failures.push(member_issues);
        }
    }
    if passed == 1 {
        return;
    }
    if passed == 0 {
        for failure in failures {
            issues.merge(failure);
        }
    }
    issues.message(instance_path, "must match exactly one schema in oneOf".to_owned());
}
