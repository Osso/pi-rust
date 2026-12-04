use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::string::push_percent_encoded_byte;

use crate::utils::paths::{PathError, node_resolve};

/// OSC 7 announces the logical current directory to terminals so actions such
/// as opening a new tab can inherit the application-level cwd.
pub fn format_terminal_current_directory_sequence(cwd: &JsString) -> Result<JsString, PathError> {
    let path = resolve_file_url_path(cwd)?;
    // The URL serializer encodes the path as UTF-8 (lone surrogates as U+FFFD).
    let hostname = gethostname::gethostname();
    Ok(js_format!(
        "\x1b]7;file://{}{}\x1b\\",
        file_url_hostname(&hostname.to_string_lossy()),
        encode_file_url_path(&encode_node_utf8(&path))
    ))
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
    for byte in path.bytes() {
        if is_unreserved_file_url_byte(byte) {
            encoded.push(char::from(byte));
            continue;
        }
        push_percent_encoded_byte(&mut encoded, byte);
    }
    encoded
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
