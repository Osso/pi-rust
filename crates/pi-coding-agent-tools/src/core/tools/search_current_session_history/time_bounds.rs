//! `since`/`until` parsing: ISO timestamp syntax, calendar validation and errors.

use super::*;

fn parse_ascii_digits(bytes: &[u8], start: usize, count: usize) -> Option<u32> {
    bytes
        .get(start..start.checked_add(count)?)?
        .iter()
        .try_fold(0u32, |value, byte| {
            byte.is_ascii_digit().then(|| value * 10 + u32::from(*byte - b'0'))
        })
}

fn parse_iso_date_time_prefix(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 19 {
        return None;
    }
    let separators = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if separators
        .iter()
        .any(|(index, expected)| bytes.get(*index) != Some(expected))
    {
        return None;
    }
    parse_ascii_digits(bytes, 0, 4)?;
    parse_ascii_digits(bytes, 5, 2)?;
    parse_ascii_digits(bytes, 8, 2)?;
    let hour = parse_ascii_digits(bytes, 11, 2)?;
    let minute = parse_ascii_digits(bytes, 14, 2)?;
    let second = parse_ascii_digits(bytes, 17, 2)?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(19)
}

fn parse_fractional_seconds_end(bytes: &[u8], index: usize) -> Option<usize> {
    if bytes.get(index) != Some(&b'.') {
        return Some(index);
    }
    let mut end = index + 1;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    (end > index + 1).then_some(end)
}

fn parse_timezone_end(bytes: &[u8], index: usize) -> Option<usize> {
    match bytes.get(index) {
        Some(b'Z') => Some(index + 1),
        Some(b'+') | Some(b'-') => {
            let hour = parse_ascii_digits(bytes, index + 1, 2)?;
            let minute = parse_ascii_digits(bytes, index + 4, 2)?;
            if bytes.get(index + 3) != Some(&b':') || hour > 23 || minute > 59 {
                return None;
            }
            Some(index + 6)
        }
        _ => None,
    }
}

fn has_iso_timestamp_syntax(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some(index) = parse_iso_date_time_prefix(bytes) else {
        return false;
    };
    let Some(index) = parse_fractional_seconds_end(bytes, index) else {
        return false;
    };
    parse_timezone_end(bytes, index).is_some_and(|end| end == bytes.len())
}

fn has_valid_calendar_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    let day = &value[..10];
    let midnight = pi_js_compat::date::date_parse(&format!("{day}T00:00:00Z"));
    let Some(midnight) = pi_js_compat::date::time_clip_millis(midnight) else {
        return false;
    };
    let Some(fields) = pi_js_compat::date::utc_date_fields(midnight) else {
        return false;
    };
    let (Some(year), Some(month), Some(date)) = (
        parse_ascii_digits(bytes, 0, 4),
        parse_ascii_digits(bytes, 5, 2),
        parse_ascii_digits(bytes, 8, 2),
    ) else {
        return false;
    };
    fields.year == i64::from(year) && fields.month + 1 == i64::from(month) && fields.day == i64::from(date)
}

fn invalid_time_bound_format(tool_name: &str, name: &str) -> ToolError {
    ToolError::new(format!("{tool_name} {name} must be an ISO timestamp with a timezone"))
}

fn invalid_time_bound_date(tool_name: &str, name: &str) -> ToolError {
    ToolError::new(format!("{tool_name} {name} must be a valid ISO timestamp"))
}

pub(super) fn parse_time_bound(
    tool_name: &str,
    name: &str,
    value: Option<&JsString>,
) -> Result<Option<f64>, ToolError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value_utf8 = value
        .to_utf8()
        .map_err(|_| invalid_time_bound_format(tool_name, name))?;
    if !has_iso_timestamp_syntax(&value_utf8) {
        return Err(invalid_time_bound_format(tool_name, name));
    }
    let timestamp = pi_js_compat::date::date_parse_utf16(value.units());
    if !timestamp.is_finite() {
        return Err(invalid_time_bound_format(tool_name, name));
    }
    if !has_valid_calendar_date(&value_utf8) {
        return Err(invalid_time_bound_date(tool_name, name));
    }
    Ok(Some(timestamp))
}
