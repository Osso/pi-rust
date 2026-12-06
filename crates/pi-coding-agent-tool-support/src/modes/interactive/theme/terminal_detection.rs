//! Automatic light/dark theme settings and terminal background detection.

use super::*;

/// Terminal background classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalTheme {
    Dark,
    Light,
}

impl TerminalTheme {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

/// Parsed `<light>/<dark>` automatic theme setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoThemeSetting {
    pub light_theme: JsString,
    pub dark_theme: JsString,
}

pub fn parse_auto_theme_setting(theme_setting: Option<&JsString>) -> Option<AutoThemeSetting> {
    let theme_setting = theme_setting?;
    if theme_setting.is_empty() {
        return None;
    }
    let slash_index = theme_setting.find('/')?;
    if theme_setting.slice(slash_index + 1, theme_setting.len()).contains('/') {
        return None;
    }
    let light_theme = theme_setting.slice(0, slash_index).trim();
    let dark_theme = theme_setting.slice(slash_index + 1, theme_setting.len()).trim();
    if light_theme.is_empty() || dark_theme.is_empty() {
        return None;
    }
    Some(AutoThemeSetting {
        light_theme,
        dark_theme,
    })
}

pub fn resolve_theme_setting(theme_setting: Option<&JsString>, terminal_theme: TerminalTheme) -> Option<JsString> {
    if let Some(auto_theme) = parse_auto_theme_setting(theme_setting) {
        return Some(match terminal_theme {
            TerminalTheme::Light => auto_theme.light_theme,
            TerminalTheme::Dark => auto_theme.dark_theme,
        });
    }
    let theme_setting = theme_setting?;
    if theme_setting.contains('/') {
        return None;
    }
    Some(theme_setting.to_owned())
}

/// Where the detected terminal theme came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeDetectionSource {
    TerminalBackground,
    ColorFgBg,
    Fallback,
}

impl ThemeDetectionSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TerminalBackground => "terminal background",
            Self::ColorFgBg => "COLORFGBG",
            Self::Fallback => "fallback",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeDetectionConfidence {
    High,
    Low,
}

impl ThemeDetectionConfidence {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Low => "low",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalThemeDetection {
    pub theme: TerminalTheme,
    pub source: ThemeDetectionSource,
    pub detail: String,
    pub confidence: ThemeDetectionConfidence,
}

/// Query failure for `queryTerminalBackgroundColor`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeQueryError(pub String);

impl std::fmt::Display for ThemeQueryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ThemeQueryError {}

/// Terminal background detector (`queryTerminalBackgroundColor`).
pub trait TerminalBackgroundThemeDetector {
    fn query_terminal_background_color(&self, timeout: Duration) -> Result<Option<RgbColor>, ThemeQueryError>;
}

/// Detector with the optional color-scheme query.
pub trait TerminalAutoThemeDetector: TerminalBackgroundThemeDetector {
    fn query_terminal_color_scheme(
        &self,
        _timeout: Duration,
    ) -> Option<Result<Option<TerminalTheme>, ThemeQueryError>> {
        None
    }
}

fn get_color_fg_bg_background_index(colorfgbg: &str) -> Option<i64> {
    let parts: Vec<&str> = colorfgbg.split(';').collect();
    for part in parts.iter().rev() {
        let background = parse_int(&part.trim().encode_utf16().collect::<Vec<_>>(), 10);
        if background.fract() == 0.0 && (0.0..=255.0).contains(&background) {
            return Some(background as i64);
        }
    }
    None
}

fn get_rgb_color_luminance((r, g, b): (f64, f64, f64)) -> f64 {
    let to_linear = |channel: f64| {
        let value = channel / 255.0;
        if value <= 0.03928 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * to_linear(r) + 0.7152 * to_linear(g) + 0.0722 * to_linear(b)
}

fn get_ansi_color_luminance(index: i64) -> f64 {
    let hex = ansi256_to_hex(index as f64).expect("terminal color index is within the ANSI palette");
    get_rgb_color_luminance(hex_to_rgb(&hex.into()).expect("ANSI palette colors are valid hex"))
}

pub fn get_theme_for_rgb_color(rgb: RgbColor) -> TerminalTheme {
    if get_rgb_color_luminance((rgb.r, rgb.g, rgb.b)) >= 0.5 {
        TerminalTheme::Light
    } else {
        TerminalTheme::Dark
    }
}

pub fn detect_terminal_background_from_env(env: &BTreeMap<String, String>) -> TerminalThemeDetection {
    let colorfgbg = env.get("COLORFGBG").map(String::as_str).unwrap_or_default();
    if let Some(background) = get_color_fg_bg_background_index(colorfgbg) {
        return TerminalThemeDetection {
            theme: if get_ansi_color_luminance(background) >= 0.5 {
                TerminalTheme::Light
            } else {
                TerminalTheme::Dark
            },
            source: ThemeDetectionSource::ColorFgBg,
            detail: format!("background color index {background}"),
            confidence: ThemeDetectionConfidence::High,
        };
    }
    TerminalThemeDetection {
        theme: TerminalTheme::Dark,
        source: ThemeDetectionSource::Fallback,
        detail: "no terminal background hint found".to_owned(),
        confidence: ThemeDetectionConfidence::Low,
    }
}

pub fn detect_terminal_background_theme(
    ui: &dyn TerminalBackgroundThemeDetector,
    timeout: Duration,
    env: &BTreeMap<String, String>,
) -> TerminalThemeDetection {
    if let Ok(Some(rgb)) = ui.query_terminal_background_color(timeout) {
        return TerminalThemeDetection {
            theme: get_theme_for_rgb_color(rgb),
            source: ThemeDetectionSource::TerminalBackground,
            detail: format!(
                "OSC 11 background rgb({}, {}, {})",
                pi_js_compat::number::js_number_to_string(rgb.r),
                pi_js_compat::number::js_number_to_string(rgb.g),
                pi_js_compat::number::js_number_to_string(rgb.b)
            ),
            confidence: ThemeDetectionConfidence::High,
        };
    }
    detect_terminal_background_from_env(env)
}

pub fn detect_terminal_theme_for_auto(
    ui: &dyn TerminalAutoThemeDetector,
    timeout: Duration,
    env: &BTreeMap<String, String>,
) -> TerminalTheme {
    if let Some(Ok(Some(theme))) = ui.query_terminal_color_scheme(timeout) {
        return theme;
    }
    detect_terminal_background_theme(ui, timeout, env).theme
}

/// Default theme from `COLORFGBG`, defaulting to dark.
pub fn get_default_theme() -> TerminalTheme {
    detect_terminal_background_from_env(&process_env()).theme
}

fn process_env() -> BTreeMap<String, String> {
    pi_js_compat::process_env::vars().into_iter().collect()
}
