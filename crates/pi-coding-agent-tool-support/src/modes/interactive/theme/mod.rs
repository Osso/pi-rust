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
// Color Utilities
// ============================================================================

fn hex_to_rgb(hex: &JsString) -> Result<(f64, f64, f64), ThemeError> {
    let mut cleaned = hex.clone();
    if let Some(index) = cleaned.find('#') {
        cleaned.replace_range(index..index + 1, "");
    }
    let is_six_hex_digits = cleaned.len() == 6
        && cleaned
            .units()
            .iter()
            .all(|unit| matches!(*unit, 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66));
    if !is_six_hex_digits {
        return Err(ThemeError::InvalidHexColor(hex.into()));
    }
    let channel = |start: usize| parse_int(&cleaned.units()[start..start + 2], 16);
    Ok((channel(0), channel(2), channel(4)))
}

const CUBE_VALUES: [f64; 6] = [0.0, 95.0, 135.0, 175.0, 215.0, 255.0];

fn gray_values() -> [f64; 24] {
    std::array::from_fn(|index| 8.0 + index as f64 * 10.0)
}

fn find_closest_cube_index(value: f64) -> usize {
    let mut min_dist = f64::INFINITY;
    let mut min_idx = 0;
    for (index, cube) in CUBE_VALUES.iter().enumerate() {
        let dist = (value - cube).abs();
        if dist < min_dist {
            min_dist = dist;
            min_idx = index;
        }
    }
    min_idx
}

fn find_closest_gray_index(gray: f64) -> usize {
    let values = gray_values();
    let mut min_dist = f64::INFINITY;
    let mut min_idx = 0;
    for (index, value) in values.iter().enumerate() {
        let dist = (gray - value).abs();
        if dist < min_dist {
            min_dist = dist;
            min_idx = index;
        }
    }
    min_idx
}

fn color_distance(left: (f64, f64, f64), right: (f64, f64, f64)) -> f64 {
    let dr = left.0 - right.0;
    let dg = left.1 - right.1;
    let db = left.2 - right.2;
    dr * dr * 0.299 + dg * dg * 0.587 + db * db * 0.114
}

fn rgb_to_256(r: f64, g: f64, b: f64) -> i64 {
    let r_idx = find_closest_cube_index(r);
    let g_idx = find_closest_cube_index(g);
    let b_idx = find_closest_cube_index(b);
    let cube = (CUBE_VALUES[r_idx], CUBE_VALUES[g_idx], CUBE_VALUES[b_idx]);
    let cube_index = 16 + 36 * r_idx as i64 + 6 * g_idx as i64 + b_idx as i64;
    let cube_dist = color_distance((r, g, b), cube);

    let gray = pi_js_compat::number::math_round(0.299 * r + 0.587 * g + 0.114 * b);
    let gray_idx = find_closest_gray_index(gray);
    let gray_value = gray_values()[gray_idx];
    let gray_index = 232 + gray_idx as i64;
    let gray_dist = color_distance((r, g, b), (gray_value, gray_value, gray_value));

    let spread = r.max(g).max(b) - r.min(g).min(b);
    if spread < 10.0 && gray_dist < cube_dist {
        return gray_index;
    }
    cube_index
}

fn hex_to_256(hex: &JsString) -> Result<i64, ThemeError> {
    let (r, g, b) = hex_to_rgb(hex)?;
    Ok(rgb_to_256(r, g, b))
}

fn fg_ansi(color: &ColorValue, mode: ColorMode) -> Result<String, ThemeError> {
    match color {
        ColorValue::Text(text) if text.is_empty() => Ok("\x1b[39m".to_owned()),
        ColorValue::Index(index) => Ok(format!(
            "\x1b[38;5;{}m",
            pi_js_compat::number::js_number_to_string(*index)
        )),
        ColorValue::Text(text) if text.starts_with('#') => match mode {
            ColorMode::Truecolor => {
                let (r, g, b) = hex_to_rgb(text)?;
                Ok(format!("\x1b[38;2;{r};{g};{b}m"))
            }
            ColorMode::Color256 => Ok(format!("\x1b[38;5;{}m", hex_to_256(text)?)),
        },
        ColorValue::Text(text) => Err(ThemeError::InvalidColorValue(text.into())),
    }
}

fn bg_ansi(color: &ColorValue, mode: ColorMode) -> Result<String, ThemeError> {
    match color {
        ColorValue::Text(text) if text.is_empty() => Ok("\x1b[49m".to_owned()),
        ColorValue::Index(index) => Ok(format!(
            "\x1b[48;5;{}m",
            pi_js_compat::number::js_number_to_string(*index)
        )),
        ColorValue::Text(text) if text.starts_with('#') => match mode {
            ColorMode::Truecolor => {
                let (r, g, b) = hex_to_rgb(text)?;
                Ok(format!("\x1b[48;2;{r};{g};{b}m"))
            }
            ColorMode::Color256 => Ok(format!("\x1b[48;5;{}m", hex_to_256(text)?)),
        },
        ColorValue::Text(text) => Err(ThemeError::InvalidColorValue(text.into())),
    }
}

fn color_value_from_json(value: &Value) -> ColorValue {
    match value {
        Value::Number(number) => ColorValue::Index(*number),
        Value::String(text) => ColorValue::Text(text.clone()),
        _ => ColorValue::Text(JsString::default()),
    }
}

fn resolve_var_refs(value: &Value, vars: &JsObject, visited: &mut HashSet<JsString>) -> Result<ColorValue, ThemeError> {
    let resolved = color_value_from_json(value);
    let reference = match &resolved {
        ColorValue::Text(text) if !text.is_empty() && !text.starts_with('#') => text.clone(),
        _ => return Ok(resolved),
    };
    if visited.contains(&reference) {
        return Err(ThemeError::CircularVariableReference(reference));
    }
    let Some(target) = vars.get(&reference) else {
        return Err(ThemeError::VariableReferenceNotFound(reference));
    };
    visited.insert(reference);
    resolve_var_refs(target, vars, visited)
}

fn resolve_theme_colors(colors: &JsObject, vars: &JsObject) -> Result<Vec<(JsString, ColorValue)>, ThemeError> {
    pi_js_compat::js_json::object_entries_lossless(colors)
        .into_iter()
        .map(|(key, value)| {
            let resolved = resolve_var_refs(value, vars, &mut HashSet::new())?;
            Ok((key.clone(), resolved))
        })
        .collect()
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

#[derive(Default)]
struct ThemeState {
    builtin: Option<JsObject>,
    registered: indexmap::IndexMap<JsString, Arc<Theme>>,
    current_theme_name: Option<JsString>,
    global_theme: Option<Arc<Theme>>,
    on_theme_change: Option<Rc<dyn Fn()>>,
    watcher: Option<notify::RecommendedWatcher>,
    watcher_task: Option<tokio::task::JoinHandle<()>>,
    reload_timer: Option<tokio::task::JoinHandle<()>>,
}

thread_local! {
    static STATE: RefCell<ThemeState> = RefCell::new(ThemeState::default());
}

fn with_state<R>(f: impl FnOnce(&mut ThemeState) -> R) -> R {
    STATE.with(|state| f(&mut state.borrow_mut()))
}

// ============================================================================
// Global Theme Instance
// ============================================================================

/// Theme lookup used by components. An uninitialized theme reaches the
/// process-level uncaught error handler.
pub fn current_theme() -> Arc<Theme> {
    try_current_theme()
        .unwrap_or_else(|error| crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message()))
}

/// Fallible [`current_theme`]: `Err` when `initTheme` has not installed a theme.
pub fn try_current_theme() -> Result<Arc<Theme>, ThemeError> {
    with_state(|state| state.global_theme.clone()).ok_or(ThemeError::NotInitialized)
}

/// Non-panicking [`current_theme`] for callers that surface the error.
pub fn current_theme_if_initialized() -> Option<Arc<Theme>> {
    with_state(|state| state.global_theme.clone())
}

/// Run `f` with the global theme.
pub fn with_theme<R>(f: impl FnOnce(&Theme) -> R) -> R {
    let theme = current_theme();
    f(&theme)
}

/// Replace the registered theme set.
pub fn set_registered_themes(themes: Vec<Arc<Theme>>) -> Result<(), ThemeError> {
    with_state(|state| state.registered.clear());
    for theme in themes {
        let Some(name) = theme.name.clone().filter(|name| !name.is_empty()) else {
            continue;
        };
        assert_theme_name_is_valid(&name)?;
        with_state(|state| state.registered.insert(name, theme));
    }
    Ok(())
}

fn set_global_theme(theme: Arc<Theme>) {
    with_state(|state| state.global_theme = Some(theme));
}

/// Initialize the global theme, falling back to `dark` on load failure.
///
/// If loading the fallback fails too (e.g. missing built-in themes),
/// return that error to the caller.
pub fn init_theme(theme_name: Option<&JsString>, enable_watcher: bool) -> Result<(), ThemeError> {
    let name = theme_name
        .cloned()
        .unwrap_or_else(|| get_default_theme().as_str().into());
    with_state(|state| state.current_theme_name = Some(name.clone()));
    let initialized = load_theme(&name, None).and_then(|theme| {
        set_global_theme(theme);
        if enable_watcher {
            start_theme_watcher()?;
        }
        Ok(())
    });
    if initialized.is_err() {
        with_state(|state| state.current_theme_name = Some("dark".into()));
        let dark = load_theme(&"dark".into(), None)?;
        set_global_theme(dark);
    }
    Ok(())
}

/// Result of [`set_theme`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetThemeResult {
    pub success: bool,
    pub error: Option<JsString>,
}

/// Switch the global theme, falling back to `dark` and reporting the failure.
///
/// If loading the dark fallback fails, return that error to the caller.
pub fn set_theme(name: &JsString, enable_watcher: bool) -> Result<SetThemeResult, ThemeError> {
    with_state(|state| state.current_theme_name = Some(name.to_owned()));
    let result = crate::utils::uncaught::catch_panics(|| {
        let theme = load_theme(name, None)?;
        set_global_theme(theme);
        if enable_watcher {
            start_theme_watcher()?;
        }
        let callback = with_state(|state| state.on_theme_change.clone());
        if let Some(callback) = callback {
            callback();
        }
        Ok::<_, ThemeError>(())
    });
    let error = match result {
        Ok(Ok(())) => {
            return Ok(SetThemeResult {
                success: true,
                error: None,
            });
        }
        Ok(Err(error)) => error.message(),
        Err(error) => caught_theme_error_message(error.as_ref()),
    };
    with_state(|state| state.current_theme_name = Some("dark".into()));
    let dark = load_theme(&"dark".into(), None)?;
    set_global_theme(dark);
    Ok(SetThemeResult {
        success: false,
        error: Some(error),
    })
}

fn caught_theme_error_message(error: &(dyn std::any::Any + Send)) -> JsString {
    if let Some(error) = error.downcast_ref::<pi_js_compat::node_error::NativeNodeError>() {
        return error.message.clone();
    }
    if let Some(error) = error.downcast_ref::<crate::utils::uncaught::UncaughtError>() {
        return error.message.clone();
    }
    if let Some(message) = error.downcast_ref::<String>() {
        return message.into();
    }
    if let Some(message) = error.downcast_ref::<&str>() {
        return (*message).into();
    }
    crate::utils::uncaught::format_uncaught(error)
}

/// Use an in-memory theme instance; stops the file watcher.
pub fn set_theme_instance(theme: Arc<Theme>) {
    set_global_theme(theme);
    with_state(|state| state.current_theme_name = Some("<in-memory>".into()));
    stop_theme_watcher();
    let callback = with_state(|state| state.on_theme_change.clone());
    if let Some(callback) = callback {
        callback();
    }
}

pub fn on_theme_change(callback: Rc<dyn Fn()>) {
    with_state(|state| state.on_theme_change = Some(callback));
}

fn start_theme_watcher() -> Result<(), ThemeError> {
    stop_theme_watcher();

    let Some(watched_theme_name) = with_state(|state| state.current_theme_name.clone()) else {
        return Ok(());
    };
    if watched_theme_name == "dark" || watched_theme_name == "light" {
        return Ok(());
    }

    let registered_source_path = with_state(|state| {
        state
            .registered
            .get(&watched_theme_name)
            .and_then(|theme| theme.source_path.clone())
    });
    let (theme_file, theme_directory, watched_file_name) = if let Some(theme_file) = registered_source_path {
        let theme_path = PathBuf::from(encode_node_utf8(&theme_file));
        let Some(file_name) = theme_path.file_name() else {
            return Ok(());
        };
        let theme_directory = theme_path
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        (
            theme_file,
            theme_directory,
            pi_js_compat::node_fs::decode_node_path(file_name),
        )
    } else {
        let custom_themes_dir = get_custom_themes_dir()?;
        let watched_file_name = watched_theme_name.clone() + ".json";
        let theme_file = custom_themes_dir.clone() + "/" + &watched_file_name;
        let theme_directory = PathBuf::from(encode_node_utf8(&custom_themes_dir));
        (theme_file, theme_directory, watched_file_name)
    };
    if !exists_sync(&theme_file) {
        return Ok(());
    }

    let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
    let errors = sender.clone();
    let watcher = watch_with_error_handler(
        &theme_directory,
        move |_event, filename| {
            let _ = sender.send(ThemeWatchEvent::File(filename));
        },
        move || {
            let _ = errors.send(ThemeWatchEvent::Error);
        },
    );
    let task = tokio::task::spawn_local(async move {
        while let Some(event) = events.recv().await {
            match event {
                ThemeWatchEvent::Error => with_state(|state| close_watcher(state.watcher.take())),
                ThemeWatchEvent::File(filename) => {
                    if !is_current_theme(&watched_theme_name) {
                        continue;
                    }
                    if let Some(filename) = filename
                        && filename
                            .file_name()
                            .map(pi_js_compat::node_fs::decode_node_path)
                            .as_ref()
                            != Some(&watched_file_name)
                    {
                        continue;
                    }
                    schedule_theme_reload(&watched_theme_name, &theme_file);
                }
            }
        }
    });
    with_state(|state| {
        state.watcher = watcher;
        state.watcher_task = Some(task);
    });
    Ok(())
}

enum ThemeWatchEvent {
    File(Option<PathBuf>),
    Error,
}

fn is_current_theme(name: &JsString) -> bool {
    with_state(|state| state.current_theme_name.as_ref() == Some(name))
}

fn schedule_theme_reload(watched_name: &JsString, theme_file: &JsString) {
    with_state(|state| {
        if let Some(timer) = state.reload_timer.take() {
            timer.abort();
        }
    });
    let watched_name = watched_name.clone();
    let theme_file = theme_file.clone();
    let timer = tokio::task::spawn_local(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        with_state(|state| state.reload_timer = None);
        if !is_current_theme(&watched_name) || !exists_sync(&theme_file) {
            return;
        }
        crate::utils::uncaught::swallow_panics(|| reload_watched_theme(watched_name, &theme_file));
    });
    with_state(|state| state.reload_timer = Some(timer));
}

fn reload_watched_theme(watched_name: JsString, theme_file: &JsString) {
    let Ok(reloaded_theme) = load_theme_from_path(theme_file, None) else {
        return;
    };
    let theme = Arc::new(reloaded_theme);
    let callback = with_state(|state| {
        state.registered.insert(watched_name, theme.clone());
        state.global_theme = Some(theme);
        state.on_theme_change.clone()
    });
    if let Some(callback) = callback {
        callback();
    }
}

pub fn stop_theme_watcher() {
    with_state(|state| {
        if let Some(timer) = state.reload_timer.take() {
            timer.abort();
        }
        if let Some(task) = state.watcher_task.take() {
            task.abort();
        }
        close_watcher(state.watcher.take());
    });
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
