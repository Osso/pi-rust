//! Object keyword checks for properties, names, property counts, and dependencies.

use super::super::{JsObject, JsString, Regex, Value, is_schema, js_number_to_string, object_array, object_number};
use super::schema::collect_schema;
use super::{Issue, Issues, child_path, scratch_issues};

pub(super) fn collect_object_keywords(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let Some(map) = value.as_object() else {
        return;
    };
    collect_required(schema, instance_path, map, issues);
    if let Some(additional) = schema.get("additionalProperties").filter(|value| is_schema(value)) {
        collect_additional_properties(root, base, schema, additional, instance_path, map, issues);
    }
    collect_dependencies_keyword(root, base, schema, instance_path, value, map, issues);
    collect_dependent_required_keyword(schema, instance_path, map, issues);
    collect_dependent_schemas(root, base, schema, instance_path, value, map, issues);
    collect_pattern_properties(root, base, schema, instance_path, map, issues);
    collect_properties(root, base, schema, instance_path, map, issues);
    collect_property_names(root, base, schema, instance_path, map, issues);
    collect_property_counts(schema, instance_path, map, issues);
}

fn collect_required(schema: &JsObject, instance_path: &JsString, map: &JsObject, issues: &mut Issues) {
    let Some(required) = object_array(schema, "required") else {
        return;
    };
    if !required.iter().all(Value::is_string) {
        return;
    }
    let missing: Vec<JsString> = required
        .iter()
        .filter_map(Value::as_string)
        .filter(|key| !map.contains_key(*key))
        .cloned()
        .collect();
    if missing.is_empty() {
        return;
    }
    let mut issue = Issue::new(
        instance_path,
        JsString::join(
            [
                JsString::from("must have required properties "),
                JsString::join(&missing, ", "),
            ],
            "",
        ),
    );
    issue.required_first = missing.first().cloned();
    issues.add(issue);
}

fn collect_dependencies_keyword(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    value: &Value,
    map: &JsObject,
    issues: &mut Issues,
) {
    let Some(dependencies) = schema.get("dependencies").and_then(Value::as_object) else {
        return;
    };
    if map.is_empty() || !dependencies.values().all(is_dependency) {
        return;
    }
    collect_dependencies(root, base, dependencies, instance_path, value, issues);
}

fn is_dependency(dependency: &Value) -> bool {
    is_schema(dependency)
        || dependency
            .as_array()
            .is_some_and(|names| names.iter().all(Value::is_string))
}

fn collect_dependent_required_keyword(
    schema: &JsObject,
    instance_path: &JsString,
    map: &JsObject,
    issues: &mut Issues,
) {
    let Some(dependencies) = schema.get("dependentRequired").and_then(Value::as_object) else {
        return;
    };
    let all_name_arrays = dependencies.values().all(|dependency| {
        dependency
            .as_array()
            .is_some_and(|names| names.iter().all(Value::is_string))
    });
    if map.is_empty() || !all_name_arrays {
        return;
    }
    collect_dependent_required(dependencies, instance_path, map, issues);
}

fn collect_dependent_schemas(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    value: &Value,
    map: &JsObject,
    issues: &mut Issues,
) {
    let Some(dependencies) = schema.get("dependentSchemas").and_then(Value::as_object) else {
        return;
    };
    if map.is_empty() || !dependencies.values().all(is_schema) {
        return;
    }
    for (key, dependent) in dependencies {
        if map.contains_key(key) {
            collect_schema(root, base, dependent, instance_path, value, issues);
        }
    }
}

fn collect_pattern_properties(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    map: &JsObject,
    issues: &mut Issues,
) {
    let Some(patterns) = schema.get("patternProperties").and_then(Value::as_object) else {
        return;
    };
    if !patterns.values().all(is_schema) {
        return;
    }
    for (pattern, property_schema) in patterns {
        let regex = Regex::unicode(pattern).ok();
        for (key, property) in map {
            if regex.as_ref().is_some_and(|regex| regex.is_match(key)) {
                collect_schema(
                    root,
                    base,
                    property_schema,
                    &child_path(instance_path, key),
                    property,
                    issues,
                );
            }
        }
    }
}

fn collect_properties(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    map: &JsObject,
    issues: &mut Issues,
) {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return;
    };
    if !properties.values().all(is_schema) {
        return;
    }
    for (key, property_schema) in properties {
        if let Some(property) = map.get(key) {
            collect_schema(
                root,
                base,
                property_schema,
                &child_path(instance_path, key),
                property,
                issues,
            );
        }
    }
}

fn collect_property_names(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    map: &JsObject,
    issues: &mut Issues,
) {
    let Some(property_names) = schema.get("propertyNames").filter(|value| is_schema(value)) else {
        return;
    };
    let mut invalid = Vec::new();
    for key in map.keys() {
        let key_value = Value::String(key.clone());
        if !scratch_issues(root, base, property_names, instance_path, &key_value).is_empty() {
            invalid.push(key.clone());
        }
    }
    if !invalid.is_empty() {
        issues.message(
            instance_path,
            JsString::join(
                [
                    JsString::from("property names "),
                    JsString::join(&invalid, ", "),
                    JsString::from(" are invalid"),
                ],
                "",
            ),
        );
    }
}

fn collect_property_counts(schema: &JsObject, instance_path: &JsString, map: &JsObject, issues: &mut Issues) {
    if let Some(minimum) = object_number(schema, "minProperties")
        && (map.len() as f64) < minimum
    {
        issues.message(
            instance_path,
            format!("must not have fewer than {} properties", js_number_to_string(minimum)),
        );
    }
    if let Some(maximum) = object_number(schema, "maxProperties")
        && (map.len() as f64) > maximum
    {
        issues.message(
            instance_path,
            format!("must not have more than {} properties", js_number_to_string(maximum)),
        );
    }
}

fn collect_additional_properties(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    additional: &Value,
    instance_path: &JsString,
    map: &JsObject,
    issues: &mut Issues,
) {
    let regex = additional_properties_regex(schema);
    let mut additional_keys = Vec::new();
    for (key, property) in map {
        if regex.as_ref().is_some_and(|regex| regex.is_match(key)) {
            continue;
        }
        let property_issues = scratch_issues(root, base, additional, &child_path(instance_path, key), property);
        if !property_issues.is_empty() {
            additional_keys.push(key.clone());
        }
    }
    if !additional_keys.is_empty() {
        issues.message(instance_path, "must not have additional properties".to_owned());
    }
}

/// TypeBox `GetPropertiesPattern`: `patternProperties` keys plus anchored
/// `properties` keys. A schema without either never matches.
fn additional_properties_regex(schema: &JsObject) -> Option<Regex> {
    let mut patterns: Vec<JsString> = Vec::new();
    if let Some(patterns_object) = schema.get("patternProperties").and_then(Value::as_object) {
        patterns.extend(patterns_object.keys().cloned());
    }
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        patterns.extend(
            properties
                .keys()
                .map(|key| JsString::join([JsString::from("^"), escape_js_regex(key), JsString::from("$")], "")),
        );
    }
    if patterns.is_empty() {
        return None;
    }
    Regex::new(JsString::join(
        [JsString::from("("), JsString::join(patterns, "|"), JsString::from(")")],
        "",
    ))
    .ok()
}

/// JavaScript `key.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')`.
fn escape_js_regex(key: &JsString) -> JsString {
    const SPECIAL: &[u16] = &[46, 42, 43, 63, 94, 36, 123, 125, 40, 41, 124, 91, 93, 92];
    let mut escaped = Vec::new();
    for unit in key.units() {
        if SPECIAL.contains(unit) {
            escaped.push(u16::from(b'\\'));
        }
        escaped.push(*unit);
    }
    JsString::from_utf16(escaped)
}

fn collect_dependencies(
    root: &Value,
    base: &Value,
    dependencies: &JsObject,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let Some(map) = value.as_object() else {
        return;
    };
    for (key, dependency) in dependencies {
        if !map.contains_key(key) {
            continue;
        }
        if let Some(names) = dependency.as_array() {
            let names: Vec<&JsString> = names.iter().filter_map(Value::as_string).collect();
            // `Array.prototype.every` stops at the first missing dependency.
            if names.iter().any(|name| !map.contains_key(*name)) {
                issues.message(
                    instance_path,
                    JsString::join(
                        [
                            JsString::from("must have properties "),
                            JsString::join(names.iter().copied(), ", "),
                            JsString::from(" when property "),
                            key.clone(),
                            JsString::from(" is present"),
                        ],
                        "",
                    ),
                );
            }
        } else if is_schema(dependency) {
            collect_schema(root, base, dependency, instance_path, value, issues);
        }
    }
}

fn collect_dependent_required(dependencies: &JsObject, instance_path: &JsString, map: &JsObject, issues: &mut Issues) {
    for (key, dependency) in dependencies {
        if !map.contains_key(key) {
            continue;
        }
        let Some(names) = dependency.as_array() else {
            continue;
        };
        let names: Vec<&JsString> = names.iter().filter_map(Value::as_string).collect();
        for name in &names {
            if !map.contains_key(*name) {
                issues.message(
                    instance_path,
                    JsString::join(
                        [
                            JsString::from("must have properties "),
                            JsString::join(names.iter().copied(), ", "),
                            JsString::from(" when property "),
                            key.clone(),
                            JsString::from(" is present"),
                        ],
                        "",
                    ),
                );
            }
        }
    }
}
