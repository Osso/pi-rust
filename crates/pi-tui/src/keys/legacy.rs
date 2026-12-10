//! Legacy (non-Kitty) terminal escape sequences and their matching.

use super::*;

pub(super) const LEGACY_UP: &[&str] = &["\x1b[A", "\x1bOA"];
pub(super) const LEGACY_DOWN: &[&str] = &["\x1b[B", "\x1bOB"];
pub(super) const LEGACY_RIGHT: &[&str] = &["\x1b[C", "\x1bOC"];
pub(super) const LEGACY_LEFT: &[&str] = &["\x1b[D", "\x1bOD"];
pub(super) const LEGACY_HOME: &[&str] = &["\x1b[H", "\x1bOH", "\x1b[1~", "\x1b[7~"];
pub(super) const LEGACY_END: &[&str] = &["\x1b[F", "\x1bOF", "\x1b[4~", "\x1b[8~"];
pub(super) const LEGACY_INSERT: &[&str] = &["\x1b[2~"];
pub(super) const LEGACY_DELETE: &[&str] = &["\x1b[3~"];
pub(super) const LEGACY_PAGE_UP: &[&str] = &["\x1b[5~", "\x1b[[5~"];
pub(super) const LEGACY_PAGE_DOWN: &[&str] = &["\x1b[6~", "\x1b[[6~"];
pub(super) const LEGACY_CLEAR: &[&str] = &["\x1b[E", "\x1bOE"];
pub(super) const LEGACY_F1: &[&str] = &["\x1bOP", "\x1b[11~", "\x1b[[A"];
pub(super) const LEGACY_F2: &[&str] = &["\x1bOQ", "\x1b[12~", "\x1b[[B"];
pub(super) const LEGACY_F3: &[&str] = &["\x1bOR", "\x1b[13~", "\x1b[[C"];
pub(super) const LEGACY_F4: &[&str] = &["\x1bOS", "\x1b[14~", "\x1b[[D"];
pub(super) const LEGACY_F5: &[&str] = &["\x1b[15~", "\x1b[[E"];
pub(super) const LEGACY_F6: &[&str] = &["\x1b[17~"];
pub(super) const LEGACY_F7: &[&str] = &["\x1b[18~"];
pub(super) const LEGACY_F8: &[&str] = &["\x1b[19~"];
pub(super) const LEGACY_F9: &[&str] = &["\x1b[20~"];
pub(super) const LEGACY_F10: &[&str] = &["\x1b[21~"];
pub(super) const LEGACY_F11: &[&str] = &["\x1b[23~"];
pub(super) const LEGACY_F12: &[&str] = &["\x1b[24~"];

const LEGACY_SHIFT_UP: &[&str] = &["\x1b[a"];
const LEGACY_SHIFT_DOWN: &[&str] = &["\x1b[b"];
const LEGACY_SHIFT_RIGHT: &[&str] = &["\x1b[c"];
const LEGACY_SHIFT_LEFT: &[&str] = &["\x1b[d"];
const LEGACY_SHIFT_CLEAR: &[&str] = &["\x1b[e"];
const LEGACY_SHIFT_INSERT: &[&str] = &["\x1b[2$"];
const LEGACY_SHIFT_DELETE: &[&str] = &["\x1b[3$"];
const LEGACY_SHIFT_PAGE_UP: &[&str] = &["\x1b[5$"];
const LEGACY_SHIFT_PAGE_DOWN: &[&str] = &["\x1b[6$"];
const LEGACY_SHIFT_HOME: &[&str] = &["\x1b[7$"];
const LEGACY_SHIFT_END: &[&str] = &["\x1b[8$"];

const LEGACY_CTRL_UP: &[&str] = &["\x1bOa"];
const LEGACY_CTRL_DOWN: &[&str] = &["\x1bOb"];
const LEGACY_CTRL_RIGHT: &[&str] = &["\x1bOc"];
const LEGACY_CTRL_LEFT: &[&str] = &["\x1bOd"];
const LEGACY_CTRL_CLEAR: &[&str] = &["\x1bOe"];
const LEGACY_CTRL_INSERT: &[&str] = &["\x1b[2^"];
const LEGACY_CTRL_DELETE: &[&str] = &["\x1b[3^"];
const LEGACY_CTRL_PAGE_UP: &[&str] = &["\x1b[5^"];
const LEGACY_CTRL_PAGE_DOWN: &[&str] = &["\x1b[6^"];
const LEGACY_CTRL_HOME: &[&str] = &["\x1b[7^"];
const LEGACY_CTRL_END: &[&str] = &["\x1b[8^"];

pub(super) fn matches_legacy_sequence(data: &str, sequences: &[&str]) -> bool {
    sequences.contains(&data)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LegacyModifierKey {
    Up,
    Down,
    Right,
    Left,
    Clear,
    Insert,
    Delete,
    PageUp,
    PageDown,
    Home,
    End,
}

pub(super) fn matches_legacy_modifier_sequence(data: &str, key: LegacyModifierKey, modifier: i64) -> bool {
    let mappings = [
        (MOD_SHIFT, LegacyModifierKey::Up, LEGACY_SHIFT_UP),
        (MOD_SHIFT, LegacyModifierKey::Down, LEGACY_SHIFT_DOWN),
        (MOD_SHIFT, LegacyModifierKey::Right, LEGACY_SHIFT_RIGHT),
        (MOD_SHIFT, LegacyModifierKey::Left, LEGACY_SHIFT_LEFT),
        (MOD_SHIFT, LegacyModifierKey::Clear, LEGACY_SHIFT_CLEAR),
        (MOD_SHIFT, LegacyModifierKey::Insert, LEGACY_SHIFT_INSERT),
        (MOD_SHIFT, LegacyModifierKey::Delete, LEGACY_SHIFT_DELETE),
        (MOD_SHIFT, LegacyModifierKey::PageUp, LEGACY_SHIFT_PAGE_UP),
        (MOD_SHIFT, LegacyModifierKey::PageDown, LEGACY_SHIFT_PAGE_DOWN),
        (MOD_SHIFT, LegacyModifierKey::Home, LEGACY_SHIFT_HOME),
        (MOD_SHIFT, LegacyModifierKey::End, LEGACY_SHIFT_END),
        (MOD_CTRL, LegacyModifierKey::Up, LEGACY_CTRL_UP),
        (MOD_CTRL, LegacyModifierKey::Down, LEGACY_CTRL_DOWN),
        (MOD_CTRL, LegacyModifierKey::Right, LEGACY_CTRL_RIGHT),
        (MOD_CTRL, LegacyModifierKey::Left, LEGACY_CTRL_LEFT),
        (MOD_CTRL, LegacyModifierKey::Clear, LEGACY_CTRL_CLEAR),
        (MOD_CTRL, LegacyModifierKey::Insert, LEGACY_CTRL_INSERT),
        (MOD_CTRL, LegacyModifierKey::Delete, LEGACY_CTRL_DELETE),
        (MOD_CTRL, LegacyModifierKey::PageUp, LEGACY_CTRL_PAGE_UP),
        (MOD_CTRL, LegacyModifierKey::PageDown, LEGACY_CTRL_PAGE_DOWN),
        (MOD_CTRL, LegacyModifierKey::Home, LEGACY_CTRL_HOME),
        (MOD_CTRL, LegacyModifierKey::End, LEGACY_CTRL_END),
    ];
    mappings.iter().any(|(value, mapped, sequences)| {
        *value == modifier && *mapped == key && matches_legacy_sequence(data, sequences)
    })
}

pub(super) fn legacy_sequence_key_id(data: &str) -> Option<&'static str> {
    const SEQUENCES: &[(&str, &str)] = &[
        ("\x1bOA", "up"),
        ("\x1bOB", "down"),
        ("\x1bOC", "right"),
        ("\x1bOD", "left"),
        ("\x1bOH", "home"),
        ("\x1bOF", "end"),
        ("\x1b[E", "clear"),
        ("\x1bOE", "clear"),
        ("\x1bOe", "ctrl+clear"),
        ("\x1b[e", "shift+clear"),
        ("\x1b[2~", "insert"),
        ("\x1b[2$", "shift+insert"),
        ("\x1b[2^", "ctrl+insert"),
        ("\x1b[3$", "shift+delete"),
        ("\x1b[3^", "ctrl+delete"),
        ("\x1b[[5~", "pageUp"),
        ("\x1b[[6~", "pageDown"),
        ("\x1b[a", "shift+up"),
        ("\x1b[b", "shift+down"),
        ("\x1b[c", "shift+right"),
        ("\x1b[d", "shift+left"),
        ("\x1bOa", "ctrl+up"),
        ("\x1bOb", "ctrl+down"),
        ("\x1bOc", "ctrl+right"),
        ("\x1bOd", "ctrl+left"),
        ("\x1b[5$", "shift+pageUp"),
        ("\x1b[6$", "shift+pageDown"),
        ("\x1b[7$", "shift+home"),
        ("\x1b[8$", "shift+end"),
        ("\x1b[5^", "ctrl+pageUp"),
        ("\x1b[6^", "ctrl+pageDown"),
        ("\x1b[7^", "ctrl+home"),
        ("\x1b[8^", "ctrl+end"),
        ("\x1bOP", "f1"),
        ("\x1bOQ", "f2"),
        ("\x1bOR", "f3"),
        ("\x1bOS", "f4"),
        ("\x1b[11~", "f1"),
        ("\x1b[12~", "f2"),
        ("\x1b[13~", "f3"),
        ("\x1b[14~", "f4"),
        ("\x1b[[A", "f1"),
        ("\x1b[[B", "f2"),
        ("\x1b[[C", "f3"),
        ("\x1b[[D", "f4"),
        ("\x1b[[E", "f5"),
        ("\x1b[15~", "f5"),
        ("\x1b[17~", "f6"),
        ("\x1b[18~", "f7"),
        ("\x1b[19~", "f8"),
        ("\x1b[20~", "f9"),
        ("\x1b[21~", "f10"),
        ("\x1b[23~", "f11"),
        ("\x1b[24~", "f12"),
        ("\x1bb", "alt+left"),
        ("\x1bf", "alt+right"),
        ("\x1bp", "alt+up"),
        ("\x1bn", "alt+down"),
    ];
    SEQUENCES
        .iter()
        .find(|(sequence, _)| *sequence == data)
        .map(|(_, key)| *key)
}
