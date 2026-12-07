//! JSON Schema validation issues (`Compile(...).Errors`).

use super::*;

mod arrays;
mod objects;
mod schema;

use schema::collect_schema;
pub use schema::schema_error_lines;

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
