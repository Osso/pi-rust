//! Theme JSON parsing/validation, ANSI color resolution, the process-global
//! theme instance, terminal background detection, and the TUI theme adapters.
//!
//! `ThemeColor` and `ThemeBg` restrict lookups to known colors; a missing entry
//! in a hand-built [`Theme`] panics.

mod error;
mod export_colors;
mod loading;
mod terminal_detection;
mod theme_controller;
mod tui_themes;

pub use error::ThemeError;
use export_colors::ansi256_to_hex;
pub use export_colors::{ThemeExportColors, get_resolved_theme_colors, get_theme_export_colors};
pub use loading::{
    ThemeInfo, get_available_themes, get_available_themes_with_paths, get_theme_by_name, load_theme_from_path,
};
use loading::{assert_theme_name_is_valid, load_theme, load_theme_json};
pub use terminal_detection::{
    AutoThemeSetting, TerminalAutoThemeDetector, TerminalBackgroundThemeDetector, TerminalTheme,
    TerminalThemeDetection, ThemeDetectionConfidence, ThemeDetectionSource, ThemeQueryError,
    detect_terminal_background_from_env, detect_terminal_background_theme, detect_terminal_theme_for_auto,
    get_default_theme, get_theme_for_rgb_color, parse_auto_theme_setting, resolve_theme_setting,
};
pub use tui_themes::{
    HighlightLanguage, get_editor_theme, get_language_from_path, get_markdown_theme, get_select_list_theme,
    get_settings_list_theme, highlight_code,
};

pub use theme_controller::{InteractiveThemeController, ThemeUi};

mod color_resolution;
mod global_theme;

use color_resolution::{bg_ansi, fg_ansi, hex_to_rgb, resolve_theme_colors, resolve_var_refs};
use global_theme::with_state;
pub use global_theme::{
    SetThemeResult, current_theme, current_theme_if_initialized, init_theme, on_theme_change, set_registered_themes,
    set_theme, set_theme_discovery_enabled, set_theme_instance, stop_theme_watcher, theme_discovery_enabled,
    try_current_theme, with_theme,
};

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use pi_agent_core::ThinkingLevel;
use pi_js_compat::collator::locale_compare_utf16;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue as Value, encode_node_utf8, parse_lossless};
use pi_js_compat::node_fs::exists_sync;
use pi_js_compat::number::parse_int;
use pi_tui::components::editor::EditorTheme;
use pi_tui::components::markdown::MarkdownTheme;
use pi_tui::components::select_list::SelectListTheme;
use pi_tui::components::settings_list::SettingsListTheme;
use pi_tui::terminal_colors::RgbColor;
use pi_tui::terminal_image::get_capabilities;

use crate::config::{embedded_builtin_theme, get_custom_themes_dir, get_themes_dir, package_dir_override};
use crate::core::source_info::SourceInfo;
use crate::core::tools::node_fs::{node_fs_error, node_read_error};
use crate::utils::chalk::{Chalk, Style};
use crate::utils::fs_watch::{close_watcher, watch_with_error_handler};
use crate::utils::syntax_highlight::{
    HighlightFormatter, HighlightOptions, HighlightTheme, highlight, supports_language,
};

// ============================================================================
// Types & Schema
// ============================================================================

/// A theme color token: a hex string, a variable reference, or a 256-color index.
#[derive(Clone, Debug, PartialEq)]
pub enum ColorValue {
    Text(JsString),
    Index(f64),
}

/// Required color tokens, in schema declaration order.
pub const REQUIRED_COLORS: &[&str] = &[
    "accent",
    "border",
    "borderAccent",
    "borderMuted",
    "success",
    "error",
    "warning",
    "muted",
    "dim",
    "text",
    "thinkingText",
    "selectedBg",
    "userMessageBg",
    "userMessageText",
    "customMessageBg",
    "customMessageText",
    "customMessageLabel",
    "toolPendingBg",
    "toolSuccessBg",
    "toolErrorBg",
    "toolTitle",
    "toolOutput",
    "mdHeading",
    "mdLink",
    "mdLinkUrl",
    "mdCode",
    "mdCodeBlock",
    "mdCodeBlockBorder",
    "mdQuote",
    "mdQuoteBorder",
    "mdHr",
    "mdListBullet",
    "toolDiffAdded",
    "toolDiffRemoved",
    "toolDiffContext",
    "syntaxComment",
    "syntaxKeyword",
    "syntaxFunction",
    "syntaxVariable",
    "syntaxString",
    "syntaxNumber",
    "syntaxType",
    "syntaxOperator",
    "syntaxPunctuation",
    "thinkingOff",
    "thinkingMinimal",
    "thinkingLow",
    "thinkingMedium",
    "thinkingHigh",
    "thinkingXhigh",
    "bashMode",
];

/// Color tokens in schema declaration order (optional tokens included).
const COLOR_KEYS: &[&str] = &[
    "accent",
    "border",
    "borderAccent",
    "borderMuted",
    "success",
    "error",
    "warning",
    "muted",
    "dim",
    "text",
    "thinkingText",
    "selectedBg",
    "userMessageBg",
    "userMessageText",
    "customMessageBg",
    "customMessageText",
    "customMessageLabel",
    "toolPendingBg",
    "toolSuccessBg",
    "toolErrorBg",
    "toolTitle",
    "toolOutput",
    "mdHeading",
    "mdLink",
    "mdLinkUrl",
    "mdCode",
    "mdCodeBlock",
    "mdCodeBlockBorder",
    "mdQuote",
    "mdQuoteBorder",
    "mdHr",
    "mdListBullet",
    "toolDiffAdded",
    "toolDiffRemoved",
    "toolDiffContext",
    "syntaxComment",
    "syntaxKeyword",
    "syntaxFunction",
    "syntaxVariable",
    "syntaxString",
    "syntaxNumber",
    "syntaxType",
    "syntaxOperator",
    "syntaxPunctuation",
    "thinkingOff",
    "thinkingMinimal",
    "thinkingLow",
    "thinkingMedium",
    "thinkingHigh",
    "thinkingXhigh",
    "bashMode",
];

const EXPORT_KEYS: &[&str] = &["pageBg", "cardBg", "infoBg"];

/// Foreground theme colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeColor {
    Accent,
    Border,
    BorderAccent,
    BorderMuted,
    Success,
    Error,
    Warning,
    Muted,
    Dim,
    Text,
    ThinkingText,
    UserMessageText,
    CustomMessageText,
    CustomMessageLabel,
    ToolTitle,
    ToolOutput,
    MdHeading,
    MdLink,
    MdLinkUrl,
    MdCode,
    MdCodeBlock,
    MdCodeBlockBorder,
    MdQuote,
    MdQuoteBorder,
    MdHr,
    MdListBullet,
    ToolDiffAdded,
    ToolDiffRemoved,
    ToolDiffContext,
    SyntaxComment,
    SyntaxKeyword,
    SyntaxFunction,
    SyntaxVariable,
    SyntaxString,
    SyntaxNumber,
    SyntaxType,
    SyntaxOperator,
    SyntaxPunctuation,
    ThinkingOff,
    ThinkingMinimal,
    ThinkingLow,
    ThinkingMedium,
    ThinkingHigh,
    ThinkingXhigh,
    BashMode,
}

impl ThemeColor {
    fn from_key(key: &JsString) -> Option<Self> {
        let key = COLOR_KEYS.iter().find(|candidate| key == **candidate).copied()?;
        let color = match key {
            "accent" => Self::Accent,
            "border" => Self::Border,
            "borderAccent" => Self::BorderAccent,
            "borderMuted" => Self::BorderMuted,
            "success" => Self::Success,
            "error" => Self::Error,
            "warning" => Self::Warning,
            "muted" => Self::Muted,
            "dim" => Self::Dim,
            "text" => Self::Text,
            "thinkingText" => Self::ThinkingText,
            "userMessageText" => Self::UserMessageText,
            "customMessageText" => Self::CustomMessageText,
            "customMessageLabel" => Self::CustomMessageLabel,
            "toolTitle" => Self::ToolTitle,
            "toolOutput" => Self::ToolOutput,
            "mdHeading" => Self::MdHeading,
            "mdLink" => Self::MdLink,
            "mdLinkUrl" => Self::MdLinkUrl,
            "mdCode" => Self::MdCode,
            "mdCodeBlock" => Self::MdCodeBlock,
            "mdCodeBlockBorder" => Self::MdCodeBlockBorder,
            "mdQuote" => Self::MdQuote,
            "mdQuoteBorder" => Self::MdQuoteBorder,
            "mdHr" => Self::MdHr,
            "mdListBullet" => Self::MdListBullet,
            "toolDiffAdded" => Self::ToolDiffAdded,
            "toolDiffRemoved" => Self::ToolDiffRemoved,
            "toolDiffContext" => Self::ToolDiffContext,
            "syntaxComment" => Self::SyntaxComment,
            "syntaxKeyword" => Self::SyntaxKeyword,
            "syntaxFunction" => Self::SyntaxFunction,
            "syntaxVariable" => Self::SyntaxVariable,
            "syntaxString" => Self::SyntaxString,
            "syntaxNumber" => Self::SyntaxNumber,
            "syntaxType" => Self::SyntaxType,
            "syntaxOperator" => Self::SyntaxOperator,
            "syntaxPunctuation" => Self::SyntaxPunctuation,
            "thinkingOff" => Self::ThinkingOff,
            "thinkingMinimal" => Self::ThinkingMinimal,
            "thinkingLow" => Self::ThinkingLow,
            "thinkingMedium" => Self::ThinkingMedium,
            "thinkingHigh" => Self::ThinkingHigh,
            "thinkingXhigh" => Self::ThinkingXhigh,
            "bashMode" => Self::BashMode,
            _ => return None,
        };
        Some(color)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accent => "accent",
            Self::Border => "border",
            Self::BorderAccent => "borderAccent",
            Self::BorderMuted => "borderMuted",
            Self::Success => "success",
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Muted => "muted",
            Self::Dim => "dim",
            Self::Text => "text",
            Self::ThinkingText => "thinkingText",
            Self::UserMessageText => "userMessageText",
            Self::CustomMessageText => "customMessageText",
            Self::CustomMessageLabel => "customMessageLabel",
            Self::ToolTitle => "toolTitle",
            Self::ToolOutput => "toolOutput",
            Self::MdHeading => "mdHeading",
            Self::MdLink => "mdLink",
            Self::MdLinkUrl => "mdLinkUrl",
            Self::MdCode => "mdCode",
            Self::MdCodeBlock => "mdCodeBlock",
            Self::MdCodeBlockBorder => "mdCodeBlockBorder",
            Self::MdQuote => "mdQuote",
            Self::MdQuoteBorder => "mdQuoteBorder",
            Self::MdHr => "mdHr",
            Self::MdListBullet => "mdListBullet",
            Self::ToolDiffAdded => "toolDiffAdded",
            Self::ToolDiffRemoved => "toolDiffRemoved",
            Self::ToolDiffContext => "toolDiffContext",
            Self::SyntaxComment => "syntaxComment",
            Self::SyntaxKeyword => "syntaxKeyword",
            Self::SyntaxFunction => "syntaxFunction",
            Self::SyntaxVariable => "syntaxVariable",
            Self::SyntaxString => "syntaxString",
            Self::SyntaxNumber => "syntaxNumber",
            Self::SyntaxType => "syntaxType",
            Self::SyntaxOperator => "syntaxOperator",
            Self::SyntaxPunctuation => "syntaxPunctuation",
            Self::ThinkingOff => "thinkingOff",
            Self::ThinkingMinimal => "thinkingMinimal",
            Self::ThinkingLow => "thinkingLow",
            Self::ThinkingMedium => "thinkingMedium",
            Self::ThinkingHigh => "thinkingHigh",
            Self::ThinkingXhigh => "thinkingXhigh",
            Self::BashMode => "bashMode",
        }
    }
}

/// Background theme colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeBg {
    SelectedBg,
    UserMessageBg,
    CustomMessageBg,
    ToolPendingBg,
    ToolSuccessBg,
    ToolErrorBg,
}

impl ThemeBg {
    fn from_key(key: &JsString) -> Option<Self> {
        let key = COLOR_KEYS.iter().find(|candidate| key == **candidate).copied()?;
        let background = match key {
            "selectedBg" => Self::SelectedBg,
            "userMessageBg" => Self::UserMessageBg,
            "customMessageBg" => Self::CustomMessageBg,
            "toolPendingBg" => Self::ToolPendingBg,
            "toolSuccessBg" => Self::ToolSuccessBg,
            "toolErrorBg" => Self::ToolErrorBg,
            _ => return None,
        };
        Some(background)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SelectedBg => "selectedBg",
            Self::UserMessageBg => "userMessageBg",
            Self::CustomMessageBg => "customMessageBg",
            Self::ToolPendingBg => "toolPendingBg",
            Self::ToolSuccessBg => "toolSuccessBg",
            Self::ToolErrorBg => "toolErrorBg",
        }
    }
}

/// Terminal color depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMode {
    Truecolor,
    Color256,
}

/// Validated (or built-in raw) theme JSON.
#[derive(Clone, Debug)]
pub struct ThemeJson {
    pub name: JsString,
    pub vars: JsObject,
    pub colors: JsObject,
    pub export: Option<JsObject>,
}

// ============================================================================
// Theme Class
// ============================================================================

/// A resolved theme: ANSI-wrapped color lookups plus text styles.
#[derive(Clone, Debug)]
pub struct Theme {
    pub name: Option<JsString>,
    pub source_path: Option<JsString>,
    pub source_info: Option<SourceInfo>,
    fg_colors: HashMap<ThemeColor, String>,
    bg_colors: HashMap<ThemeBg, String>,
    mode: ColorMode,
    chalk: Chalk,
}

impl Theme {
    pub fn new(
        fg_colors: &[(JsString, ColorValue)],
        bg_colors: &[(JsString, ColorValue)],
        mode: ColorMode,
        name: Option<JsString>,
        source_path: Option<JsString>,
    ) -> Result<Self, ThemeError> {
        let mut resolved_fg = HashMap::new();
        for (key, value) in fg_colors {
            let ansi = fg_ansi(value, mode)?;
            if let Some(color) = ThemeColor::from_key(key) {
                resolved_fg.insert(color, ansi);
            }
        }
        let mut resolved_bg = HashMap::new();
        for (key, value) in bg_colors {
            let ansi = bg_ansi(value, mode)?;
            if let Some(background) = ThemeBg::from_key(key) {
                resolved_bg.insert(background, ansi);
            }
        }
        Ok(Self {
            name,
            source_path,
            source_info: None,
            fg_colors: resolved_fg,
            bg_colors: resolved_bg,
            mode,
            chalk: Chalk::stdout(),
        })
    }

    fn fg_ansi(&self, color: ThemeColor) -> &str {
        self.fg_colors
            .get(&color)
            .unwrap_or_else(|| panic!("Unknown theme color: {}", color.as_str()))
    }

    fn bg_ansi(&self, color: ThemeBg) -> &str {
        self.bg_colors
            .get(&color)
            .unwrap_or_else(|| panic!("Unknown theme background color: {}", color.as_str()))
    }

    /// Wrap `text` in the foreground color and reset only the foreground.
    pub fn fg(&self, color: ThemeColor, text: impl Into<JsString>) -> JsString {
        let mut output = Vec::new();
        self.append_fg_units(&mut output, color, text.into().units());
        JsString::from_utf16(output)
    }

    /// Append a foreground-styled UTF-16 span without copying it into a temporary string.
    pub fn append_fg_units(&self, output: &mut Vec<u16>, color: ThemeColor, text: &[u16]) {
        output.extend(self.fg_ansi(color).encode_utf16());
        output.extend_from_slice(text);
        output.extend("\x1b[39m".encode_utf16());
    }

    /// Wrap `text` in the background color and reset only the background.
    pub fn bg(&self, color: ThemeBg, text: impl Into<JsString>) -> JsString {
        let text = text.into();
        js_format!("{}{}\x1b[49m", self.bg_ansi(color), text)
    }

    pub fn bold(&self, text: impl Into<JsString>) -> JsString {
        self.chalk.bold(text)
    }

    pub fn italic(&self, text: impl Into<JsString>) -> JsString {
        self.chalk.italic(text)
    }

    pub fn underline(&self, text: impl Into<JsString>) -> JsString {
        self.chalk.underline(text)
    }

    pub fn inverse(&self, text: impl Into<JsString>) -> JsString {
        self.chalk.inverse(text)
    }

    pub fn strikethrough(&self, text: impl Into<JsString>) -> JsString {
        self.chalk.strikethrough(text)
    }

    pub fn get_fg_ansi(&self, color: ThemeColor) -> &str {
        self.fg_ansi(color)
    }

    pub fn get_bg_ansi(&self, color: ThemeBg) -> &str {
        self.bg_ansi(color)
    }

    pub const fn get_color_mode(&self) -> ColorMode {
        self.mode
    }
}

/// Theme color behind `getThinkingBorderColor(level)`.
pub const fn thinking_border_theme_color(level: ThinkingLevel) -> ThemeColor {
    match level {
        ThinkingLevel::Off => ThemeColor::ThinkingOff,
        ThinkingLevel::Minimal => ThemeColor::ThinkingMinimal,
        ThinkingLevel::Low => ThemeColor::ThinkingLow,
        ThinkingLevel::Medium => ThemeColor::ThinkingMedium,
        ThinkingLevel::High => ThemeColor::ThinkingHigh,
        ThinkingLevel::XHigh | ThinkingLevel::Max | ThinkingLevel::Ultra => ThemeColor::ThinkingXhigh,
    }
}

#[cfg(test)]
mod validation_tests {
    use super::loading::validate_theme_json;
    use super::*;

    #[test]
    fn theme_validation_reports_required_and_root_type_errors_in_schema_order() {
        let cases = [
            (
                r#"{"export":0,"vars":[],"$schema":false}"#,
                "  - /: must have required properties name, colors\n  - /$schema: must be string\n  - /vars: must be object\n  - /export: must be object",
            ),
            (
                r#"{"colors":[],"name":false}"#,
                "  - /name: must be string\n  - /colors: must be object",
            ),
        ];
        for (json, expected) in cases {
            let theme = parse_lossless(json).unwrap();
            assert_eq!(
                validate_theme_json(&"fixture".into(), &theme).unwrap_err().to_string(),
                format!("Invalid theme \"fixture\":\n\n\nOther errors:\n{expected}")
            );
        }
    }

    #[test]
    fn theme_validation_preserves_error_order_and_limit() {
        let mut theme =
            parse_lossless(r#"{"name":"fixture","vars":{"z":-1},"export":{"cardBg":false,"pageBg":256}}"#).unwrap();
        let colors = REQUIRED_COLORS
            .iter()
            .filter(|key| **key != "accent")
            .map(|key| (JsString::from(*key), Value::String("#123456".into())))
            .collect();
        theme["colors"] = Value::Object(colors);
        theme["colors"]["border"] = Value::Bool(false);
        let error = validate_theme_json(&"fixture".into(), &theme).unwrap_err().to_string();
        assert_eq!(
            error,
            concat!(
                "Invalid theme \"fixture\":\n\nMissing required color tokens:\n  - accent",
                "\n\nPlease add these colors to your theme's \"colors\" object.",
                "\nSee the built-in themes (dark.json, light.json) for reference values.",
                "\n\nOther errors:\n  - /vars/z: must be string\n  - /vars/z: must be >= 0\n  - /vars/z: must match a schema in anyOf",
                "\n  - /colors/border: must be string\n  - /colors/border: must be integer\n  - /colors/border: must match a schema in anyOf",
                "\n  - /export/pageBg: must be string"
            )
        );
    }
}
