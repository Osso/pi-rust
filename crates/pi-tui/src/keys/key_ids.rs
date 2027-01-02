//! `Key`: typed key identifiers as associated constants and modifier builders.

use super::*;

/// Typed key identifiers exposed as associated constants and functions.
pub struct Key;

impl Key {
    pub const ESCAPE: &'static str = "escape";
    pub const ESC: &'static str = "esc";
    pub const TAB: &'static str = "tab";
    pub const SPACE: &'static str = "space";
    pub const BACKSLASH: &'static str = "\\";
    pub const COMMA: &'static str = ",";
    pub const SLASH: &'static str = "/";
    pub const AT: &'static str = "@";
    pub const HASH: &'static str = "#";
    pub const DOLLAR: &'static str = "$";
    pub const CARET: &'static str = "^";
    pub const PLUS: &'static str = "+";
    pub const PIPE: &'static str = "|";
    pub const TILDE: &'static str = "~";
    pub const COLON: &'static str = ":";
    pub const QUESTION: &'static str = "?";

    pub fn ctrl(key: impl Into<JsString>) -> JsString {
        JsString::from("ctrl+") + key.into()
    }

    pub fn shift(key: impl Into<JsString>) -> JsString {
        JsString::from("shift+") + key.into()
    }

    pub fn alt(key: impl Into<JsString>) -> JsString {
        JsString::from("alt+") + key.into()
    }
}
