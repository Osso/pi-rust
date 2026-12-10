use super::*;

/// Match input data against a key identifier string.
pub fn matches_key(data: impl Into<JsString>, key_id: impl Into<JsString>) -> bool {
    let data = data.into();
    let key_id = key_id.into().to_lowercase();
    let (Some(data), Some(key_id)) = (ascii_protocol(&data), ascii_protocol(&key_id)) else {
        return false;
    };
    matches_ascii_key(&data, &key_id)
}

fn matches_ascii_key(data: &str, key_id: &str) -> bool {
    let Some(parsed) = parse_key_id(key_id) else {
        return false;
    };

    let modifier = key_id_modifier(&parsed);
    match parsed.key.as_str() {
        "escape" | "esc" => {
            (modifier == 0 && data == "\x1b")
                || matches_kitty_sequence(data, CP_ESCAPE, modifier)
                || matches_modify_other_keys(data, CP_ESCAPE, modifier)
        }
        "space" => matches_space_key(data, modifier),
        "tab" => matches_tab_key(data, modifier),
        "enter" | "return" => matches_enter_key(data, modifier),
        "backspace" => matches_backspace_key(data, modifier),
        "insert" => matches_navigation_key(data, modifier, LEGACY_INSERT, CP_INSERT, LegacyModifierKey::Insert),
        "delete" => matches_navigation_key(data, modifier, LEGACY_DELETE, CP_DELETE, LegacyModifierKey::Delete),
        "clear" => matches_clear_key(data, modifier),
        "home" => matches_navigation_key(data, modifier, LEGACY_HOME, CP_HOME, LegacyModifierKey::Home),
        "end" => matches_navigation_key(data, modifier, LEGACY_END, CP_END, LegacyModifierKey::End),
        "pageup" => matches_navigation_key(data, modifier, LEGACY_PAGE_UP, CP_PAGE_UP, LegacyModifierKey::PageUp),
        "pagedown" => matches_navigation_key(
            data,
            modifier,
            LEGACY_PAGE_DOWN,
            CP_PAGE_DOWN,
            LegacyModifierKey::PageDown,
        ),
        "up" | "down" | "left" | "right" => matches_arrow_key(data, &parsed.key, modifier),
        key if FUNCTION_KEYS.contains(&key) => matches_function_key(data, key, modifier),
        _ => match_single_key(data, &parsed, modifier),
    }
}

fn matches_clear_key(data: &str, modifier: i64) -> bool {
    if modifier == 0 {
        matches_legacy_sequence(data, LEGACY_CLEAR)
    } else {
        matches_legacy_modifier_sequence(data, LegacyModifierKey::Clear, modifier)
    }
}

fn key_id_modifier(parsed: &ParsedKeyId) -> i64 {
    let mut modifier = 0;
    if parsed.shift {
        modifier |= MOD_SHIFT;
    }
    if parsed.alt {
        modifier |= MOD_ALT;
    }
    if parsed.ctrl {
        modifier |= MOD_CTRL;
    }
    if parsed.super_modifier {
        modifier |= MOD_SUPER;
    }

    modifier
}

const FUNCTION_KEYS: &[&str] = &[
    "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
];

fn matches_function_key(data: &str, key: &str, modifier: i64) -> bool {
    let legacy = [
        LEGACY_F1, LEGACY_F2, LEGACY_F3, LEGACY_F4, LEGACY_F5, LEGACY_F6, LEGACY_F7, LEGACY_F8, LEGACY_F9, LEGACY_F10,
        LEGACY_F11, LEGACY_F12,
    ];
    let Some(index) = FUNCTION_KEYS.iter().position(|name| *name == key) else {
        return false;
    };
    (modifier == 0 && matches_legacy_sequence(data, legacy[index]))
        || function_key_codepoint(key).is_some_and(|codepoint| matches_kitty_sequence(data, codepoint, modifier))
}

fn matches_space_key(data: &str, modifier: i64) -> bool {
    if !is_kitty_protocol_active() {
        if modifier == MOD_CTRL && data == "\x00" {
            return true;
        }
        if modifier == MOD_ALT && data == "\x1b " {
            return true;
        }
    }
    if modifier == 0 {
        return data == " "
            || matches_kitty_sequence(data, CP_SPACE, 0)
            || matches_modify_other_keys(data, CP_SPACE, 0);
    }
    matches_kitty_sequence(data, CP_SPACE, modifier) || matches_modify_other_keys(data, CP_SPACE, modifier)
}

fn matches_tab_key(data: &str, modifier: i64) -> bool {
    if modifier == MOD_SHIFT {
        return data == "\x1b[Z"
            || matches_kitty_sequence(data, CP_TAB, MOD_SHIFT)
            || matches_modify_other_keys(data, CP_TAB, MOD_SHIFT);
    }
    if modifier == 0 {
        return data == "\t" || matches_kitty_sequence(data, CP_TAB, 0);
    }
    matches_kitty_sequence(data, CP_TAB, modifier) || matches_modify_other_keys(data, CP_TAB, modifier)
}

fn matches_enter_key(data: &str, modifier: i64) -> bool {
    let raw = match modifier {
        MOD_SHIFT => is_kitty_protocol_active() && matches!(data, "\x1b\r" | "\n"),
        MOD_ALT => !is_kitty_protocol_active() && data == "\x1b\r",
        0 => matches!(data, "\r" | "\x1bOM") || (!is_kitty_protocol_active() && data == "\n"),
        _ => false,
    };
    raw || matches_kitty_sequence(data, CP_ENTER, modifier)
        || matches_kitty_sequence(data, CP_KP_ENTER, modifier)
        || (modifier != 0 && matches_modify_other_keys(data, CP_ENTER, modifier))
}

fn matches_backspace_key(data: &str, modifier: i64) -> bool {
    match modifier {
        MOD_ALT => {
            if data == "\x1b\x7f" || data == "\x1b\x08" {
                return true;
            }
            matches_kitty_sequence(data, CP_BACKSPACE, MOD_ALT)
                || matches_modify_other_keys(data, CP_BACKSPACE, MOD_ALT)
        }
        MOD_CTRL => {
            if matches_raw_backspace(data, MOD_CTRL) {
                return true;
            }
            matches_kitty_sequence(data, CP_BACKSPACE, MOD_CTRL)
                || matches_modify_other_keys(data, CP_BACKSPACE, MOD_CTRL)
        }
        0 => {
            matches_raw_backspace(data, 0)
                || matches_kitty_sequence(data, CP_BACKSPACE, 0)
                || matches_modify_other_keys(data, CP_BACKSPACE, 0)
        }
        _ => {
            matches_kitty_sequence(data, CP_BACKSPACE, modifier)
                || matches_modify_other_keys(data, CP_BACKSPACE, modifier)
        }
    }
}

fn matches_navigation_key(
    data: &str,
    modifier: i64,
    legacy: &[&str],
    codepoint: i64,
    modified_key: LegacyModifierKey,
) -> bool {
    if modifier == 0 {
        return matches_legacy_sequence(data, legacy) || matches_kitty_sequence(data, codepoint, 0);
    }
    if matches_legacy_modifier_sequence(data, modified_key, modifier) {
        return true;
    }
    matches_kitty_sequence(data, codepoint, modifier)
}

fn matches_arrow_key(data: &str, key: &str, modifier: i64) -> bool {
    let (legacy, codepoint, modified_key, alt) = match key {
        "up" => (LEGACY_UP, CP_UP, LegacyModifierKey::Up, "\x1bp"),
        "down" => (LEGACY_DOWN, CP_DOWN, LegacyModifierKey::Down, "\x1bn"),
        "left" => (LEGACY_LEFT, CP_LEFT, LegacyModifierKey::Left, "\x1bb"),
        "right" => (LEGACY_RIGHT, CP_RIGHT, LegacyModifierKey::Right, "\x1bf"),
        _ => unreachable!(),
    };
    if modifier == MOD_ALT {
        return data == alt
            || matches_alt_horizontal_arrow(data, key)
            || matches_kitty_sequence(data, codepoint, modifier);
    }
    let raw_ctrl = modifier == MOD_CTRL && matches!((key, data), ("left", "\x1b[1;5D") | ("right", "\x1b[1;5C"));
    raw_ctrl || matches_navigation_key(data, modifier, legacy, codepoint, modified_key)
}

fn matches_alt_horizontal_arrow(data: &str, key: &str) -> bool {
    matches!((key, data), ("left", "\x1b[1;3D") | ("right", "\x1b[1;3C"))
        || (!is_kitty_protocol_active() && matches!((key, data), ("left", "\x1bB") | ("right", "\x1bF")))
}

pub(super) fn is_single_character_key(key: &str) -> bool {
    utf16_len(key) == 1 && (is_letter_key(key) || is_digit_key(key) || SYMBOL_KEYS.contains(key))
}

fn match_single_key(data: &str, parsed: &ParsedKeyId, modifier: i64) -> bool {
    let key = parsed.key.as_str();
    if !is_single_character_key(key) {
        return false;
    }

    let codepoint = key.chars().next().map_or(0, |character| character as i64);
    if matches_raw_single_key(data, key, modifier) {
        return true;
    }
    matches_kitty_sequence(data, codepoint, modifier)
        || (modifier != 0 && matches_printable_modify_other_keys(data, codepoint, modifier))
}

fn matches_raw_single_key(data: &str, key: &str, modifier: i64) -> bool {
    match modifier {
        value if value == MOD_CTRL + MOD_ALT => {
            !is_kitty_protocol_active() && raw_ctrl_char(key).is_some_and(|raw| data == format!("\x1b{raw}"))
        }
        MOD_ALT => {
            (is_digit_key(key) || (!is_kitty_protocol_active() && (is_letter_key(key) || SYMBOL_KEYS.contains(key))))
                && data == format!("\x1b{key}")
        }
        MOD_CTRL => raw_ctrl_char(key).is_some_and(|raw| data == raw.to_string()),
        MOD_SHIFT => is_letter_key(key) && data == key.to_uppercase(),
        0 => data == key,
        _ => false,
    }
}
