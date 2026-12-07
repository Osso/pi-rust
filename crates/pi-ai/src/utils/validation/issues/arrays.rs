//! Array keyword checks for item schemas, containment, and item counts.

use super::super::{JsObject, JsString, Value, is_schema, js_number_to_string, object_array, object_number};
use super::schema::collect_schema;
use super::{Issues, check_with, child_path, collect_unique_items};

pub(super) fn collect_array_keywords(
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
