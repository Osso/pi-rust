//! Keyboard input parsing and matching for legacy terminals and the Kitty
//! keyboard protocol.
//!
//! Ported from `packages/tui/src/keys.ts`.

mod matching;
use matching::is_single_character_key;
pub use matching::matches_key;

use std::sync::atomic::{AtomicBool, Ordering};

use crate::key_id::split_key_id;
use crate::text_units::ascii_protocol;
use pi_js_compat::js_json::JsString;
use pi_js_compat::string::utf16_len;

mod key_ids;
mod legacy;
mod parse;
pub use key_ids::Key;
use legacy::*;
use parse::function_key_codepoint;
pub use parse::{decode_kitty_printable, decode_printable_key, is_key_release, is_key_repeat, parse_key};

/// Event types from the Kitty keyboard protocol (flag 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEventType {
    Press,
    Repeat,
    Release,
}

const MOD_SHIFT: i64 = 1;
const MOD_ALT: i64 = 2;
const MOD_CTRL: i64 = 4;
const MOD_SUPER: i64 = 8;
const LOCK_MASK: i64 = 64 + 128;

const CP_ESCAPE: i64 = 27;
const CP_TAB: i64 = 9;
const CP_ENTER: i64 = 13;
const CP_SPACE: i64 = 32;
const CP_BACKSPACE: i64 = 127;
const CP_C1_CONTROL_END: i64 = 159;
const CP_KITTY_FUNCTIONAL_START: i64 = 57344;
const CP_KITTY_FUNCTIONAL_END: i64 = 63743;
const CP_KP_ENTER: i64 = 57414;

const CP_UP: i64 = -1;
const CP_DOWN: i64 = -2;
const CP_RIGHT: i64 = -3;
const CP_LEFT: i64 = -4;

const CP_DELETE: i64 = -10;
const CP_INSERT: i64 = -11;
const CP_PAGE_UP: i64 = -12;
const CP_PAGE_DOWN: i64 = -13;
const CP_HOME: i64 = -14;
const CP_END: i64 = -15;

const FIRST_FUNCTION_KEY_CODEPOINT: i64 = 57364;
const FUNCTION_KEY_TILDE_CODES: [u32; 12] = [11, 12, 13, 14, 15, 17, 18, 19, 20, 21, 23, 24];

const SYMBOL_KEYS: &str = "`-=[]\\;',./!@#$%^&*()_+|~{}:<>?";

static KITTY_PROTOCOL_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Set the global Kitty keyboard protocol state.
pub fn set_kitty_protocol_active(active: bool) {
    KITTY_PROTOCOL_ACTIVE.store(active, Ordering::Relaxed);
}

/// Query whether the Kitty keyboard protocol is currently active.
pub fn is_kitty_protocol_active() -> bool {
    KITTY_PROTOCOL_ACTIVE.load(Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy)]
struct ParsedKittySequence {
    codepoint: i64,
    shifted_key: Option<u32>,
    base_layout_key: Option<u32>,
    modifier: i64,
}

#[derive(Debug, Clone, Copy)]
struct ParsedModifyOtherKeysSequence {
    codepoint: i64,
    modifier: i64,
}

struct ParsedKeyId {
    key: String,
    ctrl: bool,
    shift: bool,
    alt: bool,
    super_modifier: bool,
}

/// Kitty keypad codepoints and the key they normalize to.
const KEYPAD_CODES: &[(i64, i64)] = &[
    (57399, 48),
    (57400, 49),
    (57401, 50),
    (57402, 51),
    (57403, 52),
    (57404, 53),
    (57405, 54),
    (57406, 55),
    (57407, 56),
    (57408, 57),
    (57409, 46),
    (57410, 47),
    (57411, 42),
    (57412, 45),
    (57413, 43),
    (57415, 61),
    (57416, 44),
    (57417, CP_LEFT),
    (57418, CP_RIGHT),
    (57419, CP_UP),
    (57420, CP_DOWN),
    (57421, CP_PAGE_UP),
    (57422, CP_PAGE_DOWN),
    (57423, CP_HOME),
    (57424, CP_END),
    (57425, CP_INSERT),
    (57426, CP_DELETE),
];

fn normalize_kitty_functional_codepoint(codepoint: i64) -> i64 {
    KEYPAD_CODES
        .iter()
        .find(|(key, _)| *key == codepoint)
        .map_or(codepoint, |(_, value)| *value)
}

fn normalize_shifted_letter_identity_codepoint(codepoint: i64, modifier: i64) -> i64 {
    let effective_modifier = modifier & !LOCK_MASK;
    if effective_modifier & MOD_SHIFT != 0 && (65..=90).contains(&codepoint) {
        codepoint + 32
    } else {
        codepoint
    }
}

fn strip_ascii_suffix<'a>(data: &'a str, prefix: &str, suffixes: &[u8]) -> Option<&'a str> {
    let rest = data.strip_prefix(prefix)?;
    let last = rest.as_bytes().last()?;
    if suffixes.contains(last) {
        Some(&rest[..rest.len() - 1])
    } else {
        None
    }
}

fn parse_digits(bytes: &[u8], index: &mut usize) -> Option<u32> {
    let start = *index;
    while *index < bytes.len() && bytes[*index].is_ascii_digit() {
        *index += 1;
    }
    if *index == start {
        return None;
    }
    std::str::from_utf8(&bytes[start..*index]).ok()?.parse().ok()
}

/// Parses the optional `:shifted[:base-layout]` alternate key codes after the codepoint.
fn parse_alternate_keys(bytes: &[u8], index: &mut usize) -> Option<(Option<u32>, Option<u32>)> {
    let mut shifted_key = None;
    let mut base_layout_key = None;
    if bytes.get(*index) == Some(&b':') {
        *index += 1;
        let shifted_start = *index;
        while *index < bytes.len() && bytes[*index].is_ascii_digit() {
            *index += 1;
        }
        if *index > shifted_start {
            shifted_key = Some(std::str::from_utf8(&bytes[shifted_start..*index]).ok()?.parse().ok()?);
        }
        if bytes.get(*index) == Some(&b':') {
            *index += 1;
            base_layout_key = Some(parse_digits(bytes, index)?);
        }
    }
    Some((shifted_key, base_layout_key))
}

fn parse_kitty_csi_u(data: &str) -> Option<ParsedKittySequence> {
    let bytes = data.as_bytes();
    if !data.starts_with("\x1b[") || !data.ends_with('u') {
        return None;
    }
    let mut index = 2;
    let codepoint = i64::from(parse_digits(bytes, &mut index)?);

    let (shifted_key, base_layout_key) = parse_alternate_keys(bytes, &mut index)?;
    let mut mod_value = 1;
    if bytes.get(index) == Some(&b';') {
        index += 1;
        mod_value = i64::from(parse_digits(bytes, &mut index)?);
    }

    if bytes.get(index) == Some(&b':') {
        index += 1;
        parse_digits(bytes, &mut index)?;
    }

    if index != bytes.len() - 1 {
        return None;
    }

    Some(ParsedKittySequence {
        codepoint,
        shifted_key,
        base_layout_key,
        modifier: mod_value - 1,
    })
}

fn split_modifier_and_event(body: &str) -> Option<(i64, Option<u32>)> {
    match body.split_once(':') {
        Some((modifier, event)) => Some((modifier.parse().ok()?, Some(event.parse().ok()?))),
        None => Some((body.parse().ok()?, None)),
    }
}

fn parse_kitty_sequence(data: &str) -> Option<ParsedKittySequence> {
    if let Some(parsed) = parse_kitty_csi_u(data) {
        return Some(parsed);
    }

    if let Some(body) = strip_ascii_suffix(data, "\x1b[1;", b"ABCDHF") {
        let (mod_value, _) = split_modifier_and_event(body)?;
        let codepoint = match data.as_bytes().last()? {
            b'A' => CP_UP,
            b'B' => CP_DOWN,
            b'C' => CP_RIGHT,
            b'D' => CP_LEFT,
            b'H' => CP_HOME,
            _ => CP_END,
        };
        return Some(ParsedKittySequence {
            codepoint,
            shifted_key: None,
            base_layout_key: None,
            modifier: mod_value - 1,
        });
    }

    if let Some(body) = strip_ascii_suffix(data, "\x1b[", b"~") {
        let (codepoint, modifier) = parse_navigation_tilde(body)?;
        if let Some(codepoint) = codepoint {
            return Some(ParsedKittySequence {
                codepoint,
                shifted_key: None,
                base_layout_key: None,
                modifier,
            });
        }
    }

    parse_function_key_sequence(data)
}

fn parse_navigation_tilde(body: &str) -> Option<(Option<i64>, i64)> {
    let (key_number, rest) = match body.split_once(';') {
        Some((key_number, rest)) => (key_number.parse::<u32>().ok()?, Some(rest)),
        None => (body.parse::<u32>().ok()?, None),
    };
    let (mod_value, _event) = match rest {
        Some(rest) => split_modifier_and_event(rest)?,
        None => (1, None),
    };
    let codepoint = match key_number {
        2 => Some(CP_INSERT),
        3 => Some(CP_DELETE),
        5 => Some(CP_PAGE_UP),
        6 => Some(CP_PAGE_DOWN),
        7 => Some(CP_HOME),
        8 => Some(CP_END),
        _ => None,
    };
    Some((codepoint, mod_value - 1))
}

fn parse_function_key_sequence(data: &str) -> Option<ParsedKittySequence> {
    let body = data.strip_prefix("\x1b[")?;
    let final_byte = *body.as_bytes().last()?;
    let parameters = body.strip_suffix(char::from(final_byte))?;
    let (function_index, modifier) = match final_byte {
        b'P'..=b'S' => (
            Some(usize::from(final_byte - b'P')),
            parse_function_key_modifier(parameters, true)?,
        ),
        b'~' => {
            let (tilde_code, modifier) = match parameters.split_once(';') {
                Some((code, modifier_event)) => {
                    let code = code.parse::<u32>().ok()?;
                    (code, parse_function_key_modifier(modifier_event, false)?)
                }
                None => (parameters.parse::<u32>().ok()?, 0),
            };
            (
                FUNCTION_KEY_TILDE_CODES.iter().position(|code| *code == tilde_code),
                modifier,
            )
        }
        _ => return None,
    };
    let codepoint = FIRST_FUNCTION_KEY_CODEPOINT + i64::try_from(function_index?).ok()?;
    Some(ParsedKittySequence {
        codepoint,
        shifted_key: None,
        base_layout_key: None,
        modifier,
    })
}

fn parse_function_key_modifier(parameters: &str, require_function_key_prefix: bool) -> Option<i64> {
    if parameters.is_empty() {
        return Some(0);
    }
    let parameters = if require_function_key_prefix {
        parameters.strip_prefix("1;")?
    } else {
        parameters
    };
    let (modifier, _event) = split_modifier_and_event(parameters)?;
    Some(modifier - 1)
}

fn parse_modify_other_keys_sequence(data: &str) -> Option<ParsedModifyOtherKeysSequence> {
    let body = data.strip_prefix("\x1b[27;")?.strip_suffix('~')?;
    let (modifier, codepoint) = body.split_once(';')?;
    Some(ParsedModifyOtherKeysSequence {
        codepoint: codepoint.parse().ok()?,
        modifier: i64::from(modifier.parse::<u32>().ok()?) - 1,
    })
}

fn char_from_utf16_code(code: i64) -> Option<char> {
    char::from_u32(u32::try_from(code & i64::from(u16::MAX)).ok()?)
}

fn is_symbol_codepoint(codepoint: i64) -> bool {
    char_from_utf16_code(codepoint).is_some_and(|character| SYMBOL_KEYS.contains(character))
}

fn matches_kitty_sequence(data: &str, expected_codepoint: i64, expected_modifier: i64) -> bool {
    let Some(parsed) = parse_kitty_sequence(data) else {
        return false;
    };

    if (parsed.modifier & !LOCK_MASK) != (expected_modifier & !LOCK_MASK) {
        return false;
    }

    let normalized_codepoint = normalize_shifted_letter_identity_codepoint(
        normalize_kitty_functional_codepoint(parsed.codepoint),
        parsed.modifier,
    );
    let normalized_expected = normalize_shifted_letter_identity_codepoint(
        normalize_kitty_functional_codepoint(expected_codepoint),
        expected_modifier,
    );
    if normalized_codepoint == normalized_expected {
        return true;
    }

    if parsed
        .base_layout_key
        .is_some_and(|key| i64::from(key) == expected_codepoint)
    {
        let is_latin_letter = (97..=122).contains(&normalized_codepoint);
        let is_digit = (48..=57).contains(&normalized_codepoint);
        let is_known_symbol = is_symbol_codepoint(normalized_codepoint);
        if !is_latin_letter && !is_digit && !is_known_symbol {
            return true;
        }
    }

    false
}

fn matches_modify_other_keys(data: &str, expected_keycode: i64, expected_modifier: i64) -> bool {
    parse_modify_other_keys_sequence(data)
        .is_some_and(|parsed| parsed.codepoint == expected_keycode && parsed.modifier == expected_modifier)
}

fn is_windows_terminal_session() -> bool {
    windows_terminal_session(
        environment_flag("WT_SESSION"),
        environment_flag("SSH_CONNECTION"),
        environment_flag("SSH_CLIENT"),
        environment_flag("SSH_TTY"),
    )
}

pub(crate) fn environment_flag(name: &str) -> bool {
    pi_js_compat::process_env::get(name).is_some_and(|value| !value.is_empty())
}

fn windows_terminal_session(wt_session: bool, ssh_connection: bool, ssh_client: bool, ssh_tty: bool) -> bool {
    wt_session && !ssh_connection && !ssh_client && !ssh_tty
}

fn matches_raw_backspace(data: &str, expected_modifier: i64) -> bool {
    if data == "\x7f" {
        return expected_modifier == 0;
    }
    if data != "\x08" {
        return false;
    }
    if is_windows_terminal_session() {
        expected_modifier == MOD_CTRL
    } else {
        expected_modifier == 0
    }
}

fn raw_ctrl_char(key: &str) -> Option<char> {
    let character = key.to_lowercase().chars().next()?;
    let code = character as u32;
    if (97..=122).contains(&code) || matches!(character, '[' | '\\' | ']' | '_') {
        return char::from_u32(code & 0x1f);
    }
    if character == '-' {
        return char::from_u32(31);
    }
    None
}

fn is_digit_key(key: &str) -> bool {
    key.len() == 1 && key.as_bytes()[0].is_ascii_digit()
}

fn is_letter_key(key: &str) -> bool {
    key.len() == 1 && key.as_bytes()[0].is_ascii_lowercase()
}

fn matches_printable_modify_other_keys(data: &str, expected_keycode: i64, expected_modifier: i64) -> bool {
    if expected_modifier == 0 {
        return false;
    }
    let Some(parsed) = parse_modify_other_keys_sequence(data) else {
        return false;
    };
    if parsed.modifier != expected_modifier {
        return false;
    }
    normalize_shifted_letter_identity_codepoint(parsed.codepoint, parsed.modifier)
        == normalize_shifted_letter_identity_codepoint(expected_keycode, expected_modifier)
}

fn format_key_name_with_modifiers(key_name: &str, modifier: i64) -> Option<String> {
    let effective_modifier = modifier & !LOCK_MASK;
    let supported_modifier_mask = MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_SUPER;
    if effective_modifier & !supported_modifier_mask != 0 {
        return None;
    }

    let mut modifiers = Vec::new();
    if effective_modifier & MOD_SHIFT != 0 {
        modifiers.push("shift");
    }
    if effective_modifier & MOD_CTRL != 0 {
        modifiers.push("ctrl");
    }
    if effective_modifier & MOD_ALT != 0 {
        modifiers.push("alt");
    }
    if effective_modifier & MOD_SUPER != 0 {
        modifiers.push("super");
    }

    if modifiers.is_empty() {
        Some(key_name.to_string())
    } else {
        Some(format!("{}+{key_name}", modifiers.join("+")))
    }
}

fn parse_key_id(key_id: &str) -> Option<ParsedKeyId> {
    let parts = split_key_id(&JsString::from(key_id));
    let key = ascii_protocol(parts.last()?)?;
    if key.is_empty() {
        return None;
    }
    Some(ParsedKeyId {
        key,
        ctrl: parts.iter().any(|part| part == "ctrl"),
        shift: parts.iter().any(|part| part == "shift"),
        alt: parts.iter().any(|part| part == "alt"),
        super_modifier: parts.iter().any(|part| part == "super"),
    })
}

/// Key names handled by [`matches_ascii_key`] besides single characters.
const NAMED_KEYS: &[&str] = &[
    "escape",
    "esc",
    "space",
    "tab",
    "enter",
    "return",
    "backspace",
    "insert",
    "delete",
    "clear",
    "home",
    "end",
    "pageup",
    "pagedown",
    "up",
    "down",
    "left",
    "right",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
];

/// Whether `key_id` names a key that [`matches_key`] can match. Unknown modifier parts are
/// ignored, as in matching.
pub fn is_known_key_id(key_id: impl Into<JsString>) -> bool {
    let key_id = key_id.into().to_lowercase();
    ascii_protocol(&key_id)
        .and_then(|key_id| parse_key_id(&key_id))
        .is_some_and(|parsed| NAMED_KEYS.contains(&parsed.key.as_str()) || is_single_character_key(&parsed.key))
}

#[cfg(test)]
mod tests {
    use super::windows_terminal_session;

    #[test]
    fn windows_terminal_detection_requires_local_session() {
        assert!(windows_terminal_session(true, false, false, false));
        assert!(!windows_terminal_session(false, false, false, false));
        assert!(!windows_terminal_session(true, true, false, false));
        assert!(!windows_terminal_session(true, false, true, false));
        assert!(!windows_terminal_session(true, false, false, true));
    }
}
