//! Pagination cursors: unbounded numeric offsets and scope-bound cursors for time-bounded searches.

use super::*;

pub(super) fn cursor_scope(options: &HistorySearchOptions) -> String {
    let value = Value::Array(vec![
        Value::String(options.normalized_query.clone()),
        options.since.map_or(Value::Null, Value::Number),
        options.until.map_or(Value::Null, Value::Number),
    ]);
    pi_js_compat::js_json::stringify_lossless(&value)
}

fn invalid_numeric_cursor(tool_name: &str) -> ToolError {
    ToolError::new(format!("{tool_name} cursor must be a non-negative integer cursor"))
}

fn invalid_bounded_cursor(tool_name: &str) -> ToolError {
    ToolError::new(format!("{tool_name} cursor is invalid for this bounded search"))
}

fn mismatched_cursor(tool_name: &str) -> ToolError {
    ToolError::new(format!("{tool_name} cursor does not match this query and date bounds"))
}

fn parse_unbounded_cursor(tool_name: &str, cursor: &JsString) -> Result<usize, ToolError> {
    let is_ascii_integer = !cursor.is_empty()
        && cursor
            .units()
            .iter()
            .all(|unit| (u16::from(b'0')..=u16::from(b'9')).contains(unit));
    if !is_ascii_integer {
        return Err(invalid_numeric_cursor(tool_name));
    }
    cursor
        .to_utf8()
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|offset| *offset <= MAX_SAFE_INTEGER)
        .and_then(|offset| usize::try_from(offset).ok())
        .ok_or_else(|| invalid_numeric_cursor(tool_name))
}

fn parse_bounded_cursor_offset(value: &Value) -> Option<usize> {
    let Value::Number(offset) = value else {
        return None;
    };
    if !offset.is_finite() || offset.fract() != 0.0 {
        return None;
    }
    if *offset < 0.0 || *offset > MAX_SAFE_INTEGER as f64 {
        return None;
    }
    Some(*offset as usize)
}

fn parse_bounded_cursor(
    tool_name: &str,
    cursor: &JsString,
    options: &HistorySearchOptions,
) -> Result<usize, ToolError> {
    let bytes = pi_js_compat::base64::buffer_from_base64(cursor.clone());
    let decoded = String::from_utf8(bytes).map_err(|_| invalid_bounded_cursor(tool_name))?;
    let value = pi_js_compat::js_json::parse_lossless(decoded).map_err(|_| invalid_bounded_cursor(tool_name))?;
    let Some(items) = value.as_array().filter(|items| items.len() == 2) else {
        return Err(invalid_bounded_cursor(tool_name));
    };
    let Some(scope) = items[0].as_string() else {
        return Err(invalid_bounded_cursor(tool_name));
    };
    let Some(offset) = parse_bounded_cursor_offset(&items[1]) else {
        return Err(mismatched_cursor(tool_name));
    };
    let expected_scope = cursor_scope(options);
    if scope.to_utf8().ok().as_deref() != Some(expected_scope.as_str()) {
        return Err(mismatched_cursor(tool_name));
    }
    Ok(offset)
}

pub(super) fn parse_cursor(
    tool_name: &str,
    cursor: Option<&JsString>,
    options: &HistorySearchOptions,
) -> Result<usize, ToolError> {
    let Some(cursor) = cursor else {
        return Ok(0);
    };
    if options.newest_first {
        parse_bounded_cursor(tool_name, cursor, options)
    } else {
        parse_unbounded_cursor(tool_name, cursor)
    }
}
