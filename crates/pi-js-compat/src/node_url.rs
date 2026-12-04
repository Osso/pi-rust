//! Node's POSIX fileURLToPath path states. The caller validates/normalizes the
//! file host with its existing IDNA parser; no URL parser owns the pathname.

use crate::js_json::{JsString, JsValue, encode_node_utf8};
use crate::node_error::{NativeErrorClass, NativeNodeError};
use crate::string::push_percent_encoded_byte;

pub struct FileUrl {
    host: String,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

impl FileUrl {
    /// Input has the literal file:// prefix, as checked by normalizePath.
    pub fn parse(input: &JsString) -> Self {
        let mut text = encode_node_utf8(input);
        if text.contains(['\t', '\r', '\n']) {
            text.retain(|ch| !matches!(ch, '\t' | '\r' | '\n'));
        }
        let text = text.trim_matches(|character: char| character <= '\u{20}');
        let tail = &text[7..];
        let end = tail.find(['/', '\\', '?', '#']).unwrap_or(tail.len());
        let authority = &tail[..end];
        let (host, path) = if is_drive_letter(authority) {
            ("", tail)
        } else {
            (authority, &tail[end..])
        };
        let (path, fragment) = split_suffix(path, '#');
        let (path, query) = split_suffix(path, '?');
        Self {
            host: host.to_owned(),
            path: normalize_file_path(path),
            query: query.map(str::to_owned),
            fragment: fragment.map(str::to_owned),
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn into_posix_path(self, normalized_host: &str) -> Result<JsString, NativeNodeError> {
        if !matches!(normalized_host, "" | "localhost") {
            return Err(node_type_error(
                "ERR_INVALID_FILE_URL_HOST",
                format!(
                    "File URL host must be \"localhost\" or empty on {}",
                    std::env::consts::OS
                ),
            ));
        }
        if !self.path.contains('%') {
            return Ok(self.path.into());
        }
        if self
            .path
            .as_bytes()
            .windows(3)
            .any(|bytes| bytes.eq_ignore_ascii_case(b"%2f"))
        {
            return Err(node_type_error(
                "ERR_INVALID_FILE_URL_PATH",
                "File URL path must not include encoded / characters",
            )
            .with_property("input", JsValue::String(self.serialized_url())));
        }
        decode_file_path(&self.path)
    }

    fn serialized_url(&self) -> JsString {
        let mut output = format!("file://{}", encode_url_component(&self.path, UrlComponent::Path));
        if let Some(query) = &self.query {
            output.push('?');
            output.push_str(&encode_url_component(query, UrlComponent::Query));
        }
        if let Some(fragment) = &self.fragment {
            output.push('#');
            output.push_str(&encode_url_component(fragment, UrlComponent::Fragment));
        }
        output.into()
    }
}

fn split_suffix(input: &str, separator: char) -> (&str, Option<&str>) {
    input
        .split_once(separator)
        .map_or((input, None), |(head, tail)| (head, Some(tail)))
}

#[derive(Clone, Copy)]
enum UrlComponent {
    Path,
    Query,
    Fragment,
}

fn encode_url_component(input: &str, component: UrlComponent) -> String {
    let mut output = String::new();
    for byte in input.bytes() {
        let common = byte <= 0x20 || byte >= 0x7f || matches!(byte, b'\"' | b'<' | b'>');
        let encode = common
            || match component {
                UrlComponent::Path => matches!(byte, b'#' | b'?' | b'`' | b'{' | b'}'),
                UrlComponent::Query => matches!(byte, b'#' | b'\''),
                UrlComponent::Fragment => byte == b'`',
            };
        if encode {
            push_percent_encoded_byte(&mut output, byte);
        } else {
            output.push(char::from(byte));
        }
    }
    output
}

fn normalize_file_path(input: &str) -> String {
    let input = input.strip_prefix(['/', '\\']).unwrap_or(input);
    let mut path = String::with_capacity(input.len() + 1);
    let mut remaining = input.split(['/', '\\']).peekable();
    while let Some(segment) = remaining.next() {
        append_file_path_segment(&mut path, segment, remaining.peek().is_none());
    }
    path
}

fn append_file_path_segment(path: &mut String, segment: &str, is_last: bool) {
    let parent = segment == ".."
        || [".%2e", "%2e.", "%2e%2e"]
            .iter()
            .any(|dot| segment.eq_ignore_ascii_case(dot));
    if parent || segment == "." || segment.eq_ignore_ascii_case("%2e") {
        if parent && !path.strip_prefix('/').is_some_and(is_drive_letter) {
            path.truncate(path.rfind('/').unwrap_or(0));
        }
        if is_last {
            path.push('/');
        }
        return;
    }
    let first = path.is_empty();
    path.push('/');
    if first && is_drive_letter(segment) {
        path.push(char::from(segment.as_bytes()[0]));
        path.push(':');
    } else {
        path.push_str(segment);
    }
}

fn is_drive_letter(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && matches!(bytes[1], b':' | b'|')
}

fn decode_file_path(path: &str) -> Result<JsString, NativeNodeError> {
    let malformed = || NativeNodeError::from_constructor(NativeErrorClass::URIError, "URI malformed");
    let mut bytes = Vec::with_capacity(path.len());
    let mut input = path.bytes();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let high = input.next().and_then(hex_value).ok_or_else(malformed)?;
            let low = input.next().and_then(hex_value).ok_or_else(malformed)?;
            bytes.push(high * 16 + low);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).map(JsString::from).map_err(|_| malformed())
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn node_type_error(code: &str, message: impl Into<JsString>) -> NativeNodeError {
    NativeNodeError::from_node_constructor(NativeErrorClass::TypeError, code, message)
}
