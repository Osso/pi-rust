//! Parsing input into key ids and printable text: `parse_key`, Kitty printable decoding, release and repeat events.

use super::*;

pub(super) fn function_key_codepoint(key: &str) -> Option<i64> {
    let number = key.strip_prefix('f')?.parse::<i64>().ok()?;
    (1..=12)
        .contains(&number)
        .then_some(FIRST_FUNCTION_KEY_CODEPOINT + number - 1)
}

fn format_function_key_name(codepoint: i64) -> Option<String> {
    let function_number = codepoint - FIRST_FUNCTION_KEY_CODEPOINT + 1;
    (1..=12)
        .contains(&function_number)
        .then(|| format!("f{function_number}"))
}

fn format_parsed_key(codepoint: i64, modifier: i64, base_layout_key: Option<u32>) -> Option<String> {
    let normalized_codepoint = normalize_kitty_functional_codepoint(codepoint);
    let identity_codepoint = normalize_shifted_letter_identity_codepoint(normalized_codepoint, modifier);

    let is_latin_letter = (97..=122).contains(&identity_codepoint);
    let is_digit = (48..=57).contains(&identity_codepoint);
    let is_known_symbol = is_symbol_codepoint(identity_codepoint);
    let effective_codepoint = if is_latin_letter || is_digit || is_known_symbol {
        identity_codepoint
    } else {
        base_layout_key.map_or(identity_codepoint, i64::from)
    };

    if let Some(function_key) = format_function_key_name(effective_codepoint) {
        return format_key_name_with_modifiers(&function_key, modifier);
    }

    const NAMES: &[(i64, &str)] = &[
        (CP_ESCAPE, "escape"),
        (CP_TAB, "tab"),
        (CP_ENTER, "enter"),
        (CP_KP_ENTER, "enter"),
        (CP_SPACE, "space"),
        (CP_BACKSPACE, "backspace"),
        (CP_DELETE, "delete"),
        (CP_INSERT, "insert"),
        (CP_HOME, "home"),
        (CP_END, "end"),
        (CP_PAGE_UP, "pageUp"),
        (CP_PAGE_DOWN, "pageDown"),
        (CP_UP, "up"),
        (CP_DOWN, "down"),
        (CP_LEFT, "left"),
        (CP_RIGHT, "right"),
    ];
    if let Some((_, name)) = NAMES.iter().find(|(code, _)| *code == effective_codepoint) {
        return format_key_name_with_modifiers(name, modifier);
    }
    if (48..=57).contains(&effective_codepoint) || (97..=122).contains(&effective_codepoint) {
        return format_character_key(effective_codepoint, modifier);
    }
    if is_symbol_codepoint(effective_codepoint) {
        return format_symbol_key(effective_codepoint, modifier);
    }
    None
}

fn format_character_key(codepoint: i64, modifier: i64) -> Option<String> {
    let character = char::from_u32(u32::try_from(codepoint).ok()?)?;
    format_key_name_with_modifiers(&character.to_string(), modifier)
}

fn format_symbol_key(codepoint: i64, modifier: i64) -> Option<String> {
    let character = char_from_utf16_code(codepoint)?;
    format_key_name_with_modifiers(&character.to_string(), modifier)
}

/// Parse input data and return the key identifier if recognized.
pub fn parse_key(data: impl Into<JsString>) -> Option<JsString> {
    let data = ascii_protocol(&data.into())?;
    parse_ascii_key(&data).map(JsString::from)
}

fn parse_ascii_key(data: &str) -> Option<String> {
    if let Some(kitty) = parse_kitty_sequence(data) {
        return format_parsed_key(kitty.codepoint, kitty.modifier, kitty.base_layout_key);
    }

    if let Some(modify_other) = parse_modify_other_keys_sequence(data) {
        return format_parsed_key(modify_other.codepoint, modify_other.modifier, None);
    }

    if is_kitty_protocol_active() && (data == "\x1b\r" || data == "\n") {
        return Some("shift+enter".to_string());
    }

    if matches_legacy_sequence(data, LEGACY_HOME) {
        return Some("home".to_string());
    }
    if matches_legacy_sequence(data, LEGACY_END) {
        return Some("end".to_string());
    }

    if let Some(key_id) = legacy_sequence_key_id(data) {
        return Some(key_id.to_string());
    }

    if let Some(key_id) = fixed_sequence_key(data) {
        return Some(key_id.to_string());
    }
    match utf16_len(data) {
        2 if data.encode_utf16().next() == Some(0x1b) => escape_prefixed_key(data.encode_utf16().nth(1).unwrap_or(0)),
        1 => single_unit_key(data),
        _ => None,
    }
}

/// Byte sequences with one fixed key id (some depend on the Kitty protocol or Windows Terminal).
fn fixed_sequence_key(data: &str) -> Option<&'static str> {
    const FIXED: &[(&str, &str)] = &[
        ("\x1b", "escape"),
        ("\x1c", "ctrl+\\"),
        ("\x1d", "ctrl+]"),
        ("\x1f", "ctrl+-"),
        ("\x1b\x1b", "ctrl+alt+["),
        ("\x1b\x1c", "ctrl+alt+\\"),
        ("\x1b\x1d", "ctrl+alt+]"),
        ("\x1b\x1f", "ctrl+alt+-"),
        ("\t", "tab"),
        ("\r", "enter"),
        ("\x00", "ctrl+space"),
        (" ", "space"),
        ("\x7f", "backspace"),
        ("\x1b[Z", "shift+tab"),
        ("\x1b\x7f", "alt+backspace"),
        ("\x1b\x08", "alt+backspace"),
        ("\x1b[A", "up"),
        ("\x1b[B", "down"),
        ("\x1b[C", "right"),
        ("\x1b[D", "left"),
        ("\x1b[H", "home"),
        ("\x1bOH", "home"),
        ("\x1b[F", "end"),
        ("\x1bOF", "end"),
        ("\x1b[3~", "delete"),
        ("\x1b[5~", "pageUp"),
        ("\x1b[6~", "pageDown"),
        ("\x1bOM", "enter"),
    ];
    if let Some((_, key)) = FIXED.iter().find(|(sequence, _)| *sequence == data) {
        return Some(key);
    }
    match data {
        "\n" if !is_kitty_protocol_active() => Some("enter"),
        "\x1b\r" if !is_kitty_protocol_active() => Some("alt+enter"),
        "\x1b " if !is_kitty_protocol_active() => Some("alt+space"),
        "\x1bB" if !is_kitty_protocol_active() => Some("alt+left"),
        "\x1bF" if !is_kitty_protocol_active() => Some("alt+right"),
        "\x08" if is_windows_terminal_session() => Some("ctrl+backspace"),
        "\x08" => Some("backspace"),
        _ => None,
    }
}

/// `ESC` followed by one code unit: legacy alt/ctrl+alt chords.
fn escape_prefixed_key(code: u16) -> Option<String> {
    if !is_kitty_protocol_active() && (1..=26).contains(&code) {
        let letter = char::from_u32(u32::from(code) + 96)?;
        return Some(format!("ctrl+alt+{letter}"));
    }
    if (48..=57).contains(&code) {
        let digit = char::from_u32(u32::from(code))?;
        return Some(format!("alt+{digit}"));
    }
    if !is_kitty_protocol_active() && ((97..=122).contains(&code) || is_symbol_codepoint(i64::from(code))) {
        let key = char_from_utf16_code(i64::from(code))?;
        return Some(format!("alt+{key}"));
    }
    None
}

/// One code unit: a ctrl+letter control code or a printable ASCII character.
fn single_unit_key(data: &str) -> Option<String> {
    let code = data.encode_utf16().next().unwrap_or(0);
    if (1..=26).contains(&code) {
        let letter = char::from_u32(u32::from(code) + 96)?;
        return Some(format!("ctrl+{letter}"));
    }
    if (32..=126).contains(&code) {
        return Some(data.to_string());
    }
    None
}

const KITTY_PRINTABLE_ALLOWED_MODIFIERS: i64 = MOD_SHIFT | LOCK_MASK;

/// Decode a Kitty CSI-u sequence into a printable character, if applicable.
pub fn decode_kitty_printable(data: impl Into<JsString>) -> Option<JsString> {
    let data = ascii_protocol(&data.into())?;
    decode_ascii_kitty_printable(&data)
}

fn decode_ascii_kitty_printable(data: &str) -> Option<JsString> {
    let parsed = parse_kitty_csi_u(data)?;

    let modifier = parsed.modifier;
    if modifier & !KITTY_PRINTABLE_ALLOWED_MODIFIERS != 0 {
        return None;
    }
    if modifier & (MOD_ALT | MOD_CTRL) != 0 {
        return None;
    }

    let mut effective_codepoint = parsed.codepoint;
    if modifier & MOD_SHIFT != 0
        && let Some(shifted_key) = parsed.shifted_key
    {
        effective_codepoint = i64::from(shifted_key);
    }
    effective_codepoint = normalize_kitty_functional_codepoint(effective_codepoint);
    if effective_codepoint < CP_SPACE
        || (CP_BACKSPACE..=CP_C1_CONTROL_END).contains(&effective_codepoint)
        || (CP_KITTY_FUNCTIONAL_START..=CP_KITTY_FUNCTIONAL_END).contains(&effective_codepoint)
    {
        return None;
    }

    native_codepoint(effective_codepoint)
}

fn decode_modify_other_keys_printable(data: &str) -> Option<JsString> {
    let parsed = parse_modify_other_keys_sequence(data)?;
    let modifier = parsed.modifier & !LOCK_MASK;
    if modifier & !MOD_SHIFT != 0 {
        return None;
    }
    if parsed.codepoint < CP_SPACE || (CP_BACKSPACE..=CP_C1_CONTROL_END).contains(&parsed.codepoint) {
        return None;
    }
    native_codepoint(parsed.codepoint)
}

/// Decode a printable character from Kitty CSI-u or xterm modifyOtherKeys input.
pub fn decode_printable_key(data: impl Into<JsString>) -> Option<JsString> {
    let data = ascii_protocol(&data.into())?;
    decode_ascii_kitty_printable(&data).or_else(|| decode_modify_other_keys_printable(&data))
}

fn native_codepoint(codepoint: i64) -> Option<JsString> {
    let codepoint = u32::try_from(codepoint).ok()?;
    if codepoint <= u32::from(u16::MAX) {
        Some(JsString::from_utf16(vec![codepoint as u16]))
    } else {
        char::from_u32(codepoint).map(JsString::from)
    }
}

/// Check if the input contains a Kitty key-release event.
pub fn is_key_release(data: impl Into<JsString>) -> bool {
    contains_key_event(&data.into(), b'3')
}

/// Check if the input contains a Kitty key-repeat event.
pub fn is_key_repeat(data: impl Into<JsString>) -> bool {
    contains_key_event(&data.into(), b'2')
}

fn contains_key_event(data: &JsString, event: u8) -> bool {
    if data.contains("\x1b[200~") {
        return false;
    }
    const SUFFIXES: &[u8] = b"u~ABCDHFPQS";
    data.units().windows(3).any(|units| {
        units[0] == u16::from(b':')
            && units[1] == u16::from(event)
            && SUFFIXES.iter().any(|suffix| u16::from(*suffix) == units[2])
    })
}
