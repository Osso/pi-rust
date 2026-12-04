use pi_js_compat::js_json::JsString;
use pi_js_compat::string::push_percent_encoded_byte;

use crate::utils::paths::{PathError, node_resolve};

/// OSC 7 announces the logical current directory to terminals so actions such
/// as opening a new tab can inherit the application-level cwd.
pub fn format_terminal_current_directory_sequence(cwd: &JsString) -> Result<JsString, PathError> {
    let path = resolve_file_url_path(cwd)?;
    let hostname = gethostname::gethostname();
    let hostname = file_url_hostname(&hostname.to_string_lossy());
    let prefix = "\x1b]7;file://";
    let suffix = "\x1b\\";
    let mut sequence = String::with_capacity(prefix.len() + hostname.len() + path.len() + suffix.len());
    sequence.push_str(prefix);
    sequence.push_str(&hostname);
    // The URL serializer encodes the path as UTF-8 (lone surrogates as U+FFFD).
    let mut utf8 = [0; 4];
    for decoded in char::decode_utf16(path.encode_utf16()) {
        let scalar = decoded.unwrap_or(char::REPLACEMENT_CHARACTER);
        append_file_url_path_bytes(&mut sequence, scalar.encode_utf8(&mut utf8).as_bytes());
    }
    sequence.push_str(suffix);
    Ok(sequence.into())
}

/// WHATWG `url.hostname = host` on a `file:` URL: hosts are lowercased/IDNA-encoded, `localhost`
/// becomes the empty host, and an invalid host leaves the empty host unchanged.
pub fn file_url_hostname(raw: &str) -> String {
    url::Host::parse(raw)
        .map(|host| host.to_string())
        .ok()
        .filter(|host| host != "localhost")
        .unwrap_or_default()
}

/// `pathToFileURL`: `path.resolve(cwd)`, re-adding a trailing separator the input had.
fn resolve_file_url_path(cwd: &JsString) -> Result<JsString, PathError> {
    let mut resolved = node_resolve("", cwd.clone())?;
    if cwd.ends_with("/") && resolved != "/" {
        resolved.push_str("/");
    }
    Ok(resolved)
}

/// Node `pathToFileURL` pathname bytes: percent-encode all but its unreserved set (`~` is encoded).
pub fn encode_file_url_path(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    append_file_url_path_bytes(&mut encoded, path.as_bytes());
    encoded
}

fn append_file_url_path_bytes(encoded: &mut String, bytes: &[u8]) {
    for &byte in bytes {
        if is_unreserved_file_url_byte(byte) {
            encoded.push(char::from(byte));
        } else {
            push_percent_encoded_byte(encoded, byte);
        }
    }
}

fn is_unreserved_file_url_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
                | b'/'
                | b':'
                | b'@'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
        )
}
