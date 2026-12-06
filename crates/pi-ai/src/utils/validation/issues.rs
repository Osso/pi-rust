//! JSON Schema validation issues (`Compile(...).Errors`).

use super::*;

pub(super) struct Issue {
    instance_path: JsString,
    message: JsString,
    required_first: Option<JsString>,
}

impl Issue {
    fn new(instance_path: &JsString, message: impl Into<JsString>) -> Self {
        Self {
            instance_path: instance_path.clone(),
            message: message.into(),
            required_first: None,
        }
    }

    fn path(&self) -> JsString {
        let units = self.instance_path.units();
        let units = units.strip_prefix(&[u16::from(b'/')]).unwrap_or(units);
        let base = JsString::from_utf16(
            units
                .iter()
                .map(|unit| {
                    if *unit == u16::from(b'/') {
                        u16::from(b'.')
                    } else {
                        *unit
                    }
                })
                .collect(),
        );
        if let Some(required) = &self.required_first {
            return if base.is_empty() {
                required.clone()
            } else {
                JsString::join([base, JsString::from("."), required.clone()], "")
            };
        }
        if base.is_empty() { "root".into() } else { base }
    }
    pub(super) fn line(&self) -> JsString {
        JsString::join(
            [
                JsString::from("  - "),
                self.path(),
                JsString::from(": "),
                self.message.clone(),
            ],
            "",
        )
    }
}

pub(super) struct Issues {
    pub(super) items: Vec<Issue>,
    limit: usize,
}

impl Issues {
    fn root() -> Self {
        Self {
            items: Vec::new(),
            limit: MAX_ERRORS,
        }
    }

    fn scratch() -> Self {
        Self {
            items: Vec::new(),
            limit: usize::MAX,
        }
    }

    fn add(&mut self, issue: Issue) {
        if self.items.len() < self.limit {
            self.items.push(issue);
        }
    }

    fn message(&mut self, instance_path: &JsString, message: impl Into<JsString>) {
        self.add(Issue::new(instance_path, message));
    }

    fn merge(&mut self, other: Issues) {
        for issue in other.items {
            self.add(issue);
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

pub(super) fn collect_issues(schema: &Value, value: &Value) -> Issues {
    let mut issues = Issues::root();
    collect_schema(schema, schema, schema, &JsString::default(), value, &mut issues);
    issues
}

/// TypeBox-style validation lines (`  - path: message`) for a schema compiled by `Compile(...).Errors`.
pub fn schema_error_lines(schema: &Value, value: &Value) -> Vec<JsString> {
    let schema = clone_in_js_order(schema);
    let value = clone_in_js_order(value);
    collect_issues(&schema, &value).items.iter().map(Issue::line).collect()
}

pub(super) fn check(schema: &Value, value: &Value) -> bool {
    collect_issues(schema, value).is_empty()
}

/// Validity check that keeps the caller's schema stack for `$ref` resolution.
fn check_with(root: &Value, base: &Value, schema: &Value, value: &Value) -> bool {
    scratch_issues(root, base, schema, &JsString::default(), value).is_empty()
}

fn scratch_issues(root: &Value, base: &Value, schema: &Value, instance_path: &JsString, value: &Value) -> Issues {
    let mut issues = Issues::scratch();
    collect_schema(root, base, schema, instance_path, value, &mut issues);
    issues
}

fn child_path(instance_path: &JsString, key: impl Into<JsString>) -> JsString {
    JsString::join([instance_path.clone(), JsString::from("/"), key.into()], "")
}

fn collect_schema(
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

fn collect_object_keywords(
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

fn collect_array_keywords(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    value: &Value,
    issues: &mut Issues,
) {
    let Some(values) = value.as_array() else {
        return;
    };
    let items = schema.get("items");
    collect_additional_items(root, base, schema, items, instance_path, values, issues);
    collect_contains(root, base, schema, instance_path, values, issues);
    collect_items(root, base, schema, items, instance_path, values, issues);
    collect_contains_counts(root, base, schema, instance_path, values, issues);
    collect_item_counts(schema, instance_path, values, issues);
    collect_prefix_items(root, base, schema, instance_path, values, issues);
    collect_unique_items(schema, instance_path, values, issues);
}

fn collect_additional_items(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    items: Option<&Value>,
    instance_path: &JsString,
    values: &[Value],
    issues: &mut Issues,
) {
    let Some(Value::Array(item_schemas)) = items else {
        return;
    };
    let Some(additional) = schema.get("additionalItems").filter(|value| is_schema(value)) else {
        return;
    };
    for (index, item) in values.iter().enumerate().skip(item_schemas.len()) {
        collect_schema(
            root,
            base,
            additional,
            &child_path(instance_path, index.to_string()),
            item,
            issues,
        );
    }
}

fn collect_contains(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    values: &[Value],
    issues: &mut Issues,
) {
    let Some(contains) = schema.get("contains").filter(|value| is_schema(value)) else {
        return;
    };
    if object_number(schema, "minContains") == Some(0.0) {
        return;
    }
    let matched = values.iter().any(|item| check_with(root, base, contains, item));
    if values.is_empty() || !matched {
        issues.message(instance_path, "must contain at least 1 valid item".to_owned());
    }
}

fn collect_items(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    items: Option<&Value>,
    instance_path: &JsString,
    values: &[Value],
    issues: &mut Issues,
) {
    match items {
        Some(Value::Array(item_schemas)) => {
            collect_sized_items(root, base, item_schemas, instance_path, values, issues);
        }
        Some(item_schema) if is_schema(item_schema) => {
            let offset = object_array(schema, "prefixItems").map_or(0, std::vec::Vec::len);
            for (index, item) in values.iter().enumerate().skip(offset) {
                collect_schema(
                    root,
                    base,
                    item_schema,
                    &child_path(instance_path, index.to_string()),
                    item,
                    issues,
                );
            }
        }
        _ => {}
    }
}

fn collect_sized_items(
    root: &Value,
    base: &Value,
    item_schemas: &[Value],
    instance_path: &JsString,
    values: &[Value],
    issues: &mut Issues,
) {
    for (index, item) in values.iter().enumerate() {
        let Some(item_schema) = item_schemas.get(index) else {
            break;
        };
        collect_schema(
            root,
            base,
            item_schema,
            &child_path(instance_path, index.to_string()),
            item,
            issues,
        );
    }
}

fn collect_contains_counts(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    values: &[Value],
    issues: &mut Issues,
) {
    let Some(contains) = schema.get("contains").filter(|value| is_schema(value)) else {
        return;
    };
    let maximum = object_number(schema, "maxContains");
    let minimum = object_number(schema, "minContains");
    if maximum.is_none() && minimum.is_none() {
        return;
    }
    let count = values
        .iter()
        .filter(|item| check_with(root, base, contains, item))
        .count();
    if maximum.is_some_and(|maximum| (count as f64) > maximum) {
        // TypeBox reports both bounds with the `contains` keyword and message.
        issues.message(instance_path, "must contain at least 1 valid item".to_owned());
    }
    if minimum.is_some_and(|minimum| (count as f64) < minimum) {
        issues.message(instance_path, "must contain at least 1 valid item".to_owned());
    }
}

fn collect_item_counts(schema: &JsObject, instance_path: &JsString, values: &[Value], issues: &mut Issues) {
    if let Some(maximum) = object_number(schema, "maxItems")
        && (values.len() as f64) > maximum
    {
        issues.message(
            instance_path,
            format!("must not have more than {} items", js_number_to_string(maximum)),
        );
    }
    if let Some(minimum) = object_number(schema, "minItems")
        && (values.len() as f64) < minimum
    {
        issues.message(
            instance_path,
            format!("must not have fewer than {} items", js_number_to_string(minimum)),
        );
    }
}

fn collect_prefix_items(
    root: &Value,
    base: &Value,
    schema: &JsObject,
    instance_path: &JsString,
    values: &[Value],
    issues: &mut Issues,
) {
    let Some(prefix_items) = object_array(schema, "prefixItems") else {
        return;
    };
    if !prefix_items.iter().all(is_schema) || values.is_empty() {
        return;
    }
    for (index, item_schema) in prefix_items.iter().enumerate() {
        let Some(item) = values.get(index) else {
            break;
        };
        collect_schema(
            root,
            base,
            item_schema,
            &child_path(instance_path, index.to_string()),
            item,
            issues,
        );
    }
}

fn collect_unique_items(schema: &JsObject, instance_path: &JsString, values: &[Value], issues: &mut Issues) {
    if schema.get("uniqueItems").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let mut hashes = std::collections::HashSet::new();
    let has_duplicates = values
        .iter()
        .any(|item| !hashes.insert(super::super::validation_hash::hash(item)));
    if has_duplicates {
        issues.message(instance_path, "must not have duplicate items".to_owned());
    }
}

fn collect_string_keywords(schema: &JsObject, instance_path: &JsString, text: &JsString, issues: &mut Issues) {
    let units = text.units();
    if let Some(maximum) = object_number(schema, "maxLength")
        && !is_max_length_fast(units, maximum)
    {
        issues.message(
            instance_path,
            format!("must not have more than {} characters", js_number_to_string(maximum)),
        );
    }
    if let Some(minimum) = object_number(schema, "minLength")
        && !is_min_length_fast(units, minimum)
    {
        issues.message(
            instance_path,
            format!("must not have fewer than {} characters", js_number_to_string(minimum)),
        );
    }
    if let Some(format) = object_string(schema, "format")
        && !super::super::validation_formats::check(format, text)
    {
        issues.message(
            instance_path,
            JsString::join(
                [
                    JsString::from("must match format \""),
                    format.clone(),
                    JsString::from("\""),
                ],
                "",
            ),
        );
    }
    if let Some(pattern) = object_string(schema, "pattern") {
        let matched = Regex::unicode(pattern).is_ok_and(|regex| regex.is_match(text));
        if !matched {
            issues.message(
                instance_path,
                JsString::join(
                    [
                        JsString::from("must match pattern \""),
                        pattern.clone(),
                        JsString::from("\""),
                    ],
                    "",
                ),
            );
        }
    }
}

fn collect_number_keywords(schema: &JsObject, instance_path: &JsString, number: f64, issues: &mut Issues) {
    if let Some(limit) = object_number(schema, "exclusiveMaximum")
        && number >= limit
    {
        issues.message(instance_path, format!("must be < {}", js_number_to_string(limit)));
    }
    if let Some(limit) = object_number(schema, "exclusiveMinimum")
        && number <= limit
    {
        issues.message(instance_path, format!("must be > {}", js_number_to_string(limit)));
    }
    if let Some(limit) = object_number(schema, "maximum")
        && number > limit
    {
        issues.message(instance_path, format!("must be <= {}", js_number_to_string(limit)));
    }
    if let Some(limit) = object_number(schema, "minimum")
        && number < limit
    {
        issues.message(instance_path, format!("must be >= {}", js_number_to_string(limit)));
    }
    if let Some(divisor) = object_number(schema, "multipleOf")
        && !is_multiple_of(number, divisor)
    {
        issues.message(
            instance_path,
            format!("must be multiple of {}", js_number_to_string(divisor)),
        );
    }
}

fn is_multiple_of(dividend: f64, divisor: f64) -> bool {
    let tolerance = 1e-10;
    if dividend.fract() == 0.0 && (1.0 / divisor) % 1.0 == 0.0 {
        return true;
    }
    let remainder = dividend % divisor;
    remainder
        .abs()
        .min((remainder - divisor).abs())
        .min((remainder + divisor).abs())
        < tolerance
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
