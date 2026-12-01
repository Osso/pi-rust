use pi_js_compat::{js_format, js_json::JsString};
use pi_tui::components::text::Text;
use pi_tui::tui::{ComponentRef, component};

use super::super::theme::{ThemeColor, with_theme};

pub(super) fn option_row(label: impl Into<JsString>, is_selected: bool, is_current: bool) -> ComponentRef {
    with_theme(|theme| {
        let prefix = if is_selected {
            theme.fg(ThemeColor::Accent, "→ ")
        } else {
            JsString::from("  ")
        };
        let label_color = if is_selected {
            ThemeColor::Accent
        } else {
            ThemeColor::Text
        };
        let label = theme.fg(label_color, label);
        let checkmark = if is_current {
            theme.fg(ThemeColor::Success, " ✓")
        } else {
            JsString::default()
        };
        component(Text::new(js_format!("{}{}{}", prefix, label, checkmark), 1, 0))
    })
}
