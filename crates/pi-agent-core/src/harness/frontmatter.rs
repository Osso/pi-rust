use pi_js_compat::number::js_number_value;
use serde_json::{Map, Number, Value};
use serde_yaml_ng::Value as YamlValue;

/// Parsed frontmatter value and the trimmed body that follows it.
pub(crate) struct ParsedFrontmatter {
    pub(crate) frontmatter: Value,
    pub(crate) body: String,
}

/// Frontmatter YAML could not be parsed.
pub(crate) struct FrontmatterError {
    message: String,
}

impl FrontmatterError {
    pub(crate) fn message(&self) -> &str {
        &self.message
    }
}

/// Parse YAML frontmatter delimited by whole `---` lines at the start of the content.
///
/// Missing or unterminated frontmatter yields an empty object and normalized content.
pub(crate) fn parse_frontmatter(content: &str) -> Result<ParsedFrontmatter, FrontmatterError> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let Some((yaml_string, body)) = extract_frontmatter(&normalized) else {
        return Ok(ParsedFrontmatter {
            frontmatter: Value::Object(Map::new()),
            body: normalized,
        });
    };
    if yaml_string.is_empty() {
        return Ok(ParsedFrontmatter {
            frontmatter: Value::Object(Map::new()),
            body,
        });
    }

    let yaml = serde_yaml_ng::from_str::<YamlValue>(&document_text(yaml_string)).map_err(|error| FrontmatterError {
        message: error.to_string(),
    })?;
    if yaml.is_null() {
        return Ok(ParsedFrontmatter {
            frontmatter: Value::Object(Map::new()),
            body,
        });
    }
    Ok(ParsedFrontmatter {
        frontmatter: yaml_to_json(yaml)?,
        body,
    })
}

fn extract_frontmatter(normalized: &str) -> Option<(&str, String)> {
    let opening_end = normalized.find('\n')?;
    if !is_frontmatter_delimiter(&normalized[..opening_end]) {
        return None;
    }

    let yaml_start = opening_end + 1;
    let mut line_start = yaml_start;
    let mut immediate_closer_end = None;
    let (yaml_end, closer_end) = loop {
        let line_end = normalized[line_start..]
            .find('\n')
            .map_or(normalized.len(), |offset| line_start + offset);
        if is_frontmatter_delimiter(&normalized[line_start..line_end]) {
            // The optional YAML group is tried first and needs its own trailing newline.
            if line_start > yaml_start {
                break (line_start - 1, line_end);
            }
            immediate_closer_end = Some(line_end);
        }
        if line_end == normalized.len() {
            break (yaml_start, immediate_closer_end?);
        }
        line_start = line_end + 1;
    };
    let yaml = normalized.get(yaml_start..yaml_end)?;
    let body = normalized.get(closer_end..)?.trim().to_owned();
    Some((yaml, body))
}

fn is_frontmatter_delimiter(line: &str) -> bool {
    line.strip_prefix("---")
        .is_some_and(|suffix| suffix.chars().all(|character| matches!(character, ' ' | '\t')))
}

fn document_text(yaml_string: &str) -> String {
    // Extraction removes the line break before the closing `---`; block scalars use it for chomping.
    if yaml_string.ends_with('\n') {
        yaml_string.to_owned()
    } else {
        format!("{yaml_string}\n")
    }
}

fn yaml_to_json(value: YamlValue) -> Result<Value, FrontmatterError> {
    match value {
        YamlValue::Null => Ok(Value::Null),
        YamlValue::Bool(value) => Ok(Value::Bool(value)),
        YamlValue::Number(value) => Ok(yaml_number_to_json(&value)),
        YamlValue::String(value) => Ok(Value::String(value)),
        YamlValue::Sequence(values) => values
            .into_iter()
            .map(yaml_to_json)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        YamlValue::Mapping(mapping) => {
            let mut object = Map::new();
            for (key, value) in mapping {
                object.insert(yaml_key(key)?, yaml_to_json(value)?);
            }
            Ok(Value::Object(object))
        }
        YamlValue::Tagged(tagged) => Err(FrontmatterError {
            message: format!("unsupported YAML tag: {}", tagged.tag),
        }),
    }
}

fn yaml_number_to_json(value: &serde_yaml_ng::Number) -> Value {
    if let Some(value) = value.as_i64() {
        return Value::Number(Number::from(value));
    }
    if let Some(value) = value.as_u64() {
        return Value::Number(Number::from(value));
    }
    value.as_f64().map_or(Value::Null, js_number_value)
}

fn yaml_key(value: YamlValue) -> Result<String, FrontmatterError> {
    match value {
        YamlValue::String(value) => Ok(value),
        YamlValue::Bool(value) => Ok(value.to_string()),
        YamlValue::Number(value) => Ok(value.to_string()),
        YamlValue::Null => Ok("null".to_owned()),
        other => Err(FrontmatterError {
            message: format!("unsupported YAML mapping key: {other:?}"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_frontmatter;
    use serde_json::json;

    #[test]
    fn prefers_a_later_delimiter_to_an_immediate_closer() {
        let cases = [
            (
                "---\n---\n# Review\n---\nOutput findings.",
                json!({}),
                "Output findings.",
            ),
            (
                "---\n---\nname: review\n---\nOutput findings.\n---\nKeep this.",
                json!({"name": "review"}),
                "Output findings.\n---\nKeep this.",
            ),
            (
                "---\n--- \t\n\n  # Review\n----\nOutput findings.  \n",
                json!({}),
                "# Review\n----\nOutput findings.",
            ),
            ("---\n---", json!({}), ""),
        ];
        for (input, frontmatter, body) in cases {
            let parsed = parse_frontmatter(input)
                .map_err(|error| error.message().to_owned())
                .expect("valid frontmatter");
            assert_eq!(parsed.body, body, "{input:?}");
            assert_eq!(parsed.frontmatter, frontmatter, "{input:?}");
        }
    }
}
