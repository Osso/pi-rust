//! ECMAScript string semantics shared by the ported leaf modules.

use crate::js_json::JsString;

/// ECMAScript `\s` / `trim()` whitespace code units.
pub fn is_js_whitespace_unit(unit: u16) -> bool {
    matches!(
        unit,
        0x0009..=0x000d
            | 0x0020
            | 0x00a0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028
            | 0x2029
            | 0x202f
            | 0x205f
            | 0x3000
            | 0xfeff
    )
}

pub fn is_js_whitespace_char(character: char) -> bool {
    character.len_utf16() == 1 && is_js_whitespace_unit(character as u16)
}

/// ECMAScript `text.split(/\s+/).filter(Boolean)`: non-empty whitespace-separated parts.
pub fn split_js_whitespace(text: &JsString) -> Vec<JsString> {
    text.units()
        .split(|unit| is_js_whitespace_unit(*unit))
        .filter(|part| !part.is_empty())
        .map(|part| JsString::from_utf16(part.to_vec()))
        .collect()
}

/// Borrow the UTF-16 units left by ECMAScript `String.prototype.trim`.
pub fn trim_js_units(units: &[u16]) -> &[u16] {
    let keep = |&unit: &u16| !is_js_whitespace_unit(unit);
    match (units.iter().position(keep), units.iter().rposition(keep)) {
        (Some(first), Some(last)) => &units[first..=last],
        _ => &[],
    }
}

/// ECMAScript `String.prototype.trim`.
pub fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_whitespace_char)
}

/// `URIError: URI malformed`, thrown by `encodeURIComponent` for an unpaired surrogate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UriMalformedError;

impl std::fmt::Display for UriMalformedError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("URIError: URI malformed")
    }
}

impl std::error::Error for UriMalformedError {}

/// Append one UTF-8 byte as an uppercase `%XX` escape. The caller selects the escape set.
pub fn push_percent_encoded_byte(output: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    output.push('%');
    output.push(char::from(HEX[usize::from(byte >> 4)]));
    output.push(char::from(HEX[usize::from(byte & 15)]));
}

/// JavaScript `encodeURIComponent`.
pub fn encode_uri_component(value: &crate::js_json::JsString) -> Result<String, UriMalformedError> {
    let mut encoded = String::with_capacity(value.len());
    for character in char::decode_utf16(value.units().iter().copied()) {
        let character = character.map_err(|_| UriMalformedError)?;
        let mut buffer = [0; 4];
        for byte in character.encode_utf8(&mut buffer).bytes() {
            match byte {
                b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'!'
                | b'~'
                | b'*'
                | b'\''
                | b'('
                | b')' => encoded.push(char::from(byte)),
                _ => push_percent_encoded_byte(&mut encoded, byte),
            }
        }
    }
    Ok(encoded)
}

/// JavaScript `String.prototype.length` for valid UTF-8 input.
pub fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// Slice by UTF-16 code units, then perform the UTF-8 conversion used by Node
/// SQLite string bindings. Unpaired surrogates become U+FFFD rather than being
/// dropped. JS's intermediate string still differs (approved name-helper gap).
pub fn utf16_slice_to_utf8(value: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = value
        .encode_utf16()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect();
    String::from_utf16_lossy(&units)
}

/// JavaScript `String.prototype.replace(searchValue, replaceValue)` for string
/// arguments: replaces the first occurrence and expands `$$`, `$&`, `` $` ``
/// and `$'` in the replacement. Capture references stay literal because a
/// string search value has no capture groups.
pub fn replace(input: impl Into<JsString>, search: impl Into<JsString>, replacement: impl Into<JsString>) -> JsString {
    let input = input.into();
    let search = search.into();
    let replacement = replacement.into();
    let length = search.len();
    let Some(index) = input.find(search) else {
        return input;
    };
    replace_at_indices(&input, std::iter::once(index), length, &replacement)
}

/// Global literal-pattern replacement with ECMAScript replacement expansion.
/// The search must be nonempty (no regex captures or empty UTF-16 matches).
pub fn replace_global(
    input: impl Into<JsString>,
    search: impl Into<JsString>,
    replacement: impl Into<JsString>,
) -> JsString {
    let input = input.into();
    let search = search.into();
    let replacement = replacement.into();
    assert!(!search.is_empty(), "global replacement requires a nonempty search");
    let matches = crate::js_json::nonempty_match_indices(input.units(), search.units());
    replace_at_indices(&input, matches, search.len(), &replacement)
}

fn replace_at_indices(
    input: &JsString,
    matches: impl Iterator<Item = usize>,
    search_len: usize,
    replacement: &JsString,
) -> JsString {
    let text = input.units();
    let expand = replacement.units().contains(&u16::from(b'$'));
    let mut output = Vec::with_capacity(text.len());
    let mut previous_end = 0;
    for start in matches {
        let end = start + search_len;
        output.extend_from_slice(&text[previous_end..start]);
        if expand {
            append_substitution(&mut output, replacement.units(), text, start..end);
        } else {
            output.extend_from_slice(replacement.units());
        }
        previous_end = end;
    }
    output.extend_from_slice(&text[previous_end..]);
    JsString::from_utf16(output)
}

fn append_substitution(output: &mut Vec<u16>, replacement: &[u16], input: &[u16], matched: std::ops::Range<usize>) {
    let mut units = replacement.iter().copied().peekable();
    while let Some(unit) = units.next() {
        if unit != u16::from(b'$') {
            output.push(unit);
            continue;
        }
        match units.peek() {
            Some(0x24) => output.push(unit),
            Some(0x26) => output.extend_from_slice(&input[matched.clone()]),
            Some(0x60) => output.extend_from_slice(&input[..matched.start]),
            Some(0x27) => output.extend_from_slice(&input[matched.end..]),
            _ => {
                output.push(unit);
                continue;
            }
        }
        units.next();
    }
}
