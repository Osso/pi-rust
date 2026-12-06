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

    let key_name = match effective_codepoint {
        CP_ESCAPE => "escape",
        CP_TAB => "tab",
        CP_ENTER | CP_KP_ENTER => "enter",
        CP_SPACE => "space",
        CP_BACKSPACE => "backspace",
        CP_DELETE => "delete",
        CP_INSERT => "insert",
        CP_HOME => "home",
        CP_END => "end",
        CP_PAGE_UP => "pageUp",
        CP_PAGE_DOWN => "pageDown",
        CP_UP => "up",
        CP_DOWN => "down",
        CP_LEFT => "left",
        CP_RIGHT => "right",
        value if (48..=57).contains(&value) || (97..=122).contains(&value) => {
            return format_character_key(value, modifier);
        }
        value if is_symbol_codepoint(value) => return format_symbol_key(value, modifier),
        _ => return None,
    };

    format_key_name_with_modifiers(key_name, modifier)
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

    match data {
        "\x1b" => return Some("escape".to_string()),
        "\x1c" => return Some("ctrl+\\".to_string()),
        "\x1d" => return Some("ctrl+]".to_string()),
        "\x1f" => return Some("ctrl+-".to_string()),
        "\x1b\x1b" => return Some("ctrl+alt+[".to_string()),
        "\x1b\x1c" => return Some("ctrl+alt+\\".to_string()),
        "\x1b\x1d" => return Some("ctrl+alt+]".to_string()),
        "\x1b\x1f" => return Some("ctrl+alt+-".to_string()),
        "\t" => return Some("tab".to_string()),
        "\r" => return Some("enter".to_string()),
        "\x00" => return Some("ctrl+space".to_string()),
        " " => return Some("space".to_string()),
        "\x7f" => return Some("backspace".to_string()),
        "\x1b[Z" => return Some("shift+tab".to_string()),
        "\x1b\x7f" | "\x1b\x08" => return Some("alt+backspace".to_string()),
        "\x1b[A" => return Some("up".to_string()),
        "\x1b[B" => return Some("down".to_string()),
        "\x1b[C" => return Some("right".to_string()),
        "\x1b[D" => return Some("left".to_string()),
        "\x1b[H" | "\x1bOH" => return Some("home".to_string()),
        "\x1b[F" | "\x1bOF" => return Some("end".to_string()),
        "\x1b[3~" => return Some("delete".to_string()),
        "\x1b[5~" => return Some("pageUp".to_string()),
        "\x1b[6~" => return Some("pageDown".to_string()),
        "\n" if !is_kitty_protocol_active() => return Some("enter".to_string()),
        "\x1bOM" => return Some("enter".to_string()),
        "\x1b\r" if !is_kitty_protocol_active() => return Some("alt+enter".to_string()),
        "\x1b " if !is_kitty_protocol_active() => return Some("alt+space".to_string()),
        "\x1bB" if !is_kitty_protocol_active() => return Some("alt+left".to_string()),
        "\x1bF" if !is_kitty_protocol_active() => return Some("alt+right".to_string()),
        "\x08" => {
            return Some(
                if is_windows_terminal_session() {
                    "ctrl+backspace"
                } else {
                    "backspace"
                }
                .to_string(),
            );
        }
        _ => {}
    }

    if utf16_len(data) == 2 && data.encode_utf16().next() == Some(0x1b) {
        let code = data.encode_utf16().nth(1).unwrap_or(0);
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
    }

    if utf16_len(data) == 1 {
        let code = data.encode_utf16().next().unwrap_or(0);
        if (1..=26).contains(&code) {
            let letter = char::from_u32(u32::from(code) + 96)?;
            return Some(format!("ctrl+{letter}"));
        }
        if (32..=126).contains(&code) {
            return Some(data.to_string());
        }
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
    let data = data.into();
    if data.contains("\x1b[200~") {
        return false;
    }
    [
        ":3u", ":3~", ":3A", ":3B", ":3C", ":3D", ":3H", ":3F", ":3P", ":3Q", ":3S",
    ]
    .iter()
    .any(|marker| data.contains(*marker))
}

/// Check if the input contains a Kitty key-repeat event.
pub fn is_key_repeat(data: impl Into<JsString>) -> bool {
    let data = data.into();
    if data.contains("\x1b[200~") {
        return false;
    }
    [
        ":2u", ":2~", ":2A", ":2B", ":2C", ":2D", ":2H", ":2F", ":2P", ":2Q", ":2S",
    ]
    .iter()
    .any(|marker| data.contains(*marker))
}
