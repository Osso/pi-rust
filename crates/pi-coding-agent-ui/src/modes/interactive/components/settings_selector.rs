//! Ported from `coding-agent/src/modes/interactive/components/settings-selector.ts`.

use std::cell::{Cell, RefCell, RefMut};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::types::Transport;
use pi_js_compat::{
    js_format,
    js_json::{JsString, JsValue},
    number::{js_number_to_string, parse_int},
};
use pi_tui::components::settings_list::{SettingItem, SettingsList, SettingsListOptions, SubmenuDone};
use pi_tui::tui::{ComponentRef, Container, component};
use pi_tui::{Component, SelectItem, SelectList, SelectListLayoutOptions, Spacer, Text};

use crate::core::http_dispatcher::{HTTP_IDLE_TIMEOUT_CHOICES, format_http_idle_timeout_ms};
use crate::core::settings_manager::{DefaultProjectTrust, MermaidRenderingMode, Settings, TreeFilterMode};
use crate::modes::interactive::components::dynamic_border::dynamic_border;
use crate::modes::interactive::components::keybinding_hints::key_display_text;
use crate::modes::interactive::theme::{
    TerminalTheme, ThemeColor, get_select_list_theme, get_settings_list_theme, parse_auto_theme_setting,
};

mod items;
mod submenus;
mod theme_submenu;
use items::{base_items, insert_editor_and_terminal_settings, insert_image_settings};
pub use submenus::{SelectSubmenu, WarningSettingsSubmenu};
pub use theme_submenu::ThemeSubmenu;

const SETTINGS_SUBMENU_SELECT_LIST_LAYOUT: SelectListLayoutOptions = SelectListLayoutOptions {
    min_primary_column_width: Some(12),
    max_primary_column_width: Some(32),
    truncate_primary: None,
};

fn default_project_trust_label(value: DefaultProjectTrust) -> &'static str {
    match value {
        DefaultProjectTrust::Ask => "Ask",
        DefaultProjectTrust::Always => "Always trust",
        DefaultProjectTrust::Never => "Never trust",
    }
}

fn default_project_trust_from_label(label: &JsString) -> Option<DefaultProjectTrust> {
    let Ok(label) = label.to_utf8() else {
        return None;
    };
    match label.as_str() {
        "Ask" => Some(DefaultProjectTrust::Ask),
        "Always trust" => Some(DefaultProjectTrust::Always),
        "Never trust" => Some(DefaultProjectTrust::Never),
        _ => None,
    }
}

fn default_project_trust_labels() -> Vec<JsString> {
    [
        DefaultProjectTrust::Ask,
        DefaultProjectTrust::Always,
        DefaultProjectTrust::Never,
    ]
    .into_iter()
    .map(|value| default_project_trust_label(value).into())
    .collect()
}

/// Steering queue mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteeringMode {
    All,
    OneAtATime,
}

impl SteeringMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::OneAtATime => "one-at-a-time",
        }
    }

    fn parse(value: &JsString) -> Option<Self> {
        let Ok(value) = value.to_utf8() else {
            return None;
        };
        match value.as_str() {
            "all" => Some(Self::All),
            "one-at-a-time" => Some(Self::OneAtATime),
            _ => None,
        }
    }
}

/// Follow-up queue mode.
pub type FollowUpMode = SteeringMode;

/// `onThemePreview`.
pub type ThemePreviewFn = Rc<dyn Fn(&JsString)>;

/// Submenu selection-change callback.
pub type SelectionChangeFn = Rc<dyn Fn(&JsString)>;

/// Theme submenu completion callback (`done(selectedValue?)`).
pub type ThemeDoneFn = Rc<dyn Fn(Option<&JsString>)>;

/// SettingsList change callback.
pub type SettingsChangeHandler = Rc<dyn Fn(&JsString, &JsString)>;

/// Settings shown by the selector.
pub struct SettingsConfig {
    pub auto_compact: bool,
    pub show_images: bool,
    pub image_width_cells: f64,
    pub auto_resize_images: bool,
    pub block_images: bool,
    pub enable_skill_commands: bool,
    pub steering_mode: SteeringMode,
    pub follow_up_mode: FollowUpMode,
    pub transport: Transport,
    pub http_idle_timeout_ms: f64,
    pub thinking_level: ThinkingLevel,
    pub available_thinking_levels: Vec<ThinkingLevel>,
    pub current_theme: JsString,
    pub terminal_theme: TerminalTheme,
    pub available_themes: Vec<JsString>,
    pub hide_thinking_block: bool,
    pub mermaid_rendering_mode: MermaidRenderingMode,
    pub hide_tool_output: bool,
    pub hide_coordination_messages: bool,
    pub collapse_changelog: bool,
    pub enable_install_telemetry: bool,
    pub double_escape_action: crate::core::settings_manager::DoubleEscapeAction,
    pub tree_filter_mode: TreeFilterMode,
    pub show_hardware_cursor: bool,
    pub editor_padding_x: f64,
    pub output_pad: u8,
    pub autocomplete_max_visible: f64,
    pub quiet_startup: bool,
    pub default_project_trust: DefaultProjectTrust,
    pub clear_on_shrink: bool,
    pub show_terminal_progress: bool,
    pub warnings: Settings,
}

/// Callbacks for every setting.
pub struct SettingsCallbacks {
    pub on_auto_compact_change: Rc<dyn Fn(bool)>,
    pub on_show_images_change: Rc<dyn Fn(bool)>,
    pub on_image_width_cells_change: Rc<dyn Fn(f64)>,
    pub on_auto_resize_images_change: Rc<dyn Fn(bool)>,
    pub on_block_images_change: Rc<dyn Fn(bool)>,
    pub on_enable_skill_commands_change: Rc<dyn Fn(bool)>,
    pub on_steering_mode_change: Rc<dyn Fn(SteeringMode)>,
    pub on_follow_up_mode_change: Rc<dyn Fn(FollowUpMode)>,
    pub on_transport_change: Rc<dyn Fn(Transport)>,
    pub on_http_idle_timeout_ms_change: Rc<dyn Fn(f64)>,
    pub on_thinking_level_change: Rc<dyn Fn(ThinkingLevel)>,
    pub on_theme_change: Rc<dyn Fn(&JsString)>,
    pub on_theme_preview: Option<ThemePreviewFn>,
    pub on_hide_thinking_block_change: Rc<dyn Fn(bool)>,
    pub on_mermaid_rendering_mode_change: Rc<dyn Fn(MermaidRenderingMode)>,
    pub on_hide_tool_output_change: Rc<dyn Fn(bool)>,
    pub on_hide_coordination_messages_change: Rc<dyn Fn(bool)>,
    pub on_collapse_changelog_change: Rc<dyn Fn(bool)>,
    pub on_enable_install_telemetry_change: Rc<dyn Fn(bool)>,
    pub on_double_escape_action_change: Rc<dyn Fn(crate::core::settings_manager::DoubleEscapeAction)>,
    pub on_tree_filter_mode_change: Rc<dyn Fn(TreeFilterMode)>,
    pub on_show_hardware_cursor_change: Rc<dyn Fn(bool)>,
    pub on_editor_padding_x_change: Rc<dyn Fn(f64)>,
    pub on_output_pad_change: Rc<dyn Fn(u8)>,
    pub on_autocomplete_max_visible_change: Rc<dyn Fn(f64)>,
    pub on_quiet_startup_change: Rc<dyn Fn(bool)>,
    pub on_default_project_trust_change: Rc<dyn Fn(DefaultProjectTrust)>,
    pub on_clear_on_shrink_change: Rc<dyn Fn(bool)>,
    pub on_show_terminal_progress_change: Rc<dyn Fn(bool)>,
    pub on_warnings_change: Rc<dyn Fn(Settings)>,
    /// Called after a row change to report its save. Returns true when a trusted project setting
    /// overrides the row, so the row keeps showing the value that applies.
    pub after_row_change: Rc<dyn Fn(&JsString) -> bool>,
    pub on_cancel: Rc<dyn Fn()>,
}

fn bool_value(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn bool_values() -> Vec<JsString> {
    vec!["true".into(), "false".into()]
}

fn transport_name(transport: Transport) -> &'static str {
    match transport {
        Transport::Sse => "sse",
        Transport::Websocket => "websocket",
        Transport::WebsocketCached => "websocket-cached",
        Transport::Auto => "auto",
    }
}

fn parse_transport(value: &JsString) -> Option<Transport> {
    let Ok(value) = value.to_utf8() else {
        return None;
    };
    match value.as_str() {
        "sse" => Some(Transport::Sse),
        "websocket" => Some(Transport::Websocket),
        "websocket-cached" => Some(Transport::WebsocketCached),
        "auto" => Some(Transport::Auto),
        _ => None,
    }
}

fn double_escape_name(action: crate::core::settings_manager::DoubleEscapeAction) -> &'static str {
    use crate::core::settings_manager::DoubleEscapeAction;
    match action {
        DoubleEscapeAction::Fork => "fork",
        DoubleEscapeAction::Tree => "tree",
        DoubleEscapeAction::None => "none",
    }
}

fn parse_double_escape(value: &JsString) -> Option<crate::core::settings_manager::DoubleEscapeAction> {
    use crate::core::settings_manager::DoubleEscapeAction;
    let Ok(value) = value.to_utf8() else {
        return None;
    };
    match value.as_str() {
        "fork" => Some(DoubleEscapeAction::Fork),
        "tree" => Some(DoubleEscapeAction::Tree),
        "none" => Some(DoubleEscapeAction::None),
        _ => None,
    }
}

fn tree_filter_name(mode: TreeFilterMode) -> &'static str {
    match mode {
        TreeFilterMode::Default => "default",
        TreeFilterMode::NoTools => "no-tools",
        TreeFilterMode::UserOnly => "user-only",
        TreeFilterMode::LabeledOnly => "labeled-only",
        TreeFilterMode::All => "all",
    }
}

fn parse_tree_filter(value: &JsString) -> Option<TreeFilterMode> {
    let Ok(value) = value.to_utf8() else {
        return None;
    };
    match value.as_str() {
        "default" => Some(TreeFilterMode::Default),
        "no-tools" => Some(TreeFilterMode::NoTools),
        "user-only" => Some(TreeFilterMode::UserOnly),
        "labeled-only" => Some(TreeFilterMode::LabeledOnly),
        "all" => Some(TreeFilterMode::All),
        _ => None,
    }
}

/// Main settings selector.
pub struct SettingsSelectorComponent {
    container: Container,
    settings_list: Rc<RefCell<SettingsList>>,
    /// Rows changed by the current input whose value a project setting overrides.
    overridden_rows: Rc<RefCell<Vec<JsString>>>,
}

impl SettingsSelectorComponent {
    pub fn new(config: SettingsConfig, callbacks: Rc<SettingsCallbacks>) -> Self {
        let supports_images = pi_tui::terminal_image::get_capabilities().images.is_some();
        let follow_up_key = key_display_text("app.message.followUp");
        let current_warnings = Rc::new(RefCell::new(config.warnings.clone()));

        let mut items = base_items(&config, &callbacks, &follow_up_key, current_warnings);

        insert_image_settings(&mut items, &config, supports_images);
        insert_editor_and_terminal_settings(&mut items, &config);

        let overridden_rows = Rc::new(RefCell::new(Vec::new()));
        let settings_list = SettingsList::new(
            items,
            10,
            get_settings_list_theme(),
            build_change_handler(callbacks.clone(), overridden_rows.clone()),
            callbacks.on_cancel.clone(),
            SettingsListOptions { enable_search: true },
        );
        let settings_list = Rc::new(RefCell::new(settings_list));
        Self {
            container: Container::with_children(vec![
                component(dynamic_border()),
                settings_list.clone(),
                component(dynamic_border()),
            ]),
            settings_list,
            overridden_rows,
        }
    }

    pub fn get_settings_list_mut(&mut self) -> RefMut<'_, SettingsList> {
        self.settings_list.borrow_mut()
    }
}

impl Component for SettingsSelectorComponent {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }

    fn handle_input(&mut self, data: &JsString) {
        let mut settings_list = self.settings_list.borrow_mut();
        let values_before = overridable_row_values(&settings_list);
        settings_list.handle_input(data);
        for id in self.overridden_rows.take() {
            if let Some((_, value)) = values_before.iter().find(|(row, _)| *row == id) {
                settings_list.update_value(id, value.clone());
            }
        }
    }

    fn invalidate(&mut self) {
        self.container.invalidate();
    }

    fn as_container(&self) -> Option<&Container> {
        Some(&self.container)
    }
}

macro_rules! inherit_container {
    ($($type:ty),+ $(,)?) => { $(
        impl Deref for $type {
            type Target = Container;
            fn deref(&self) -> &Container { &self.container }
        }
        impl DerefMut for $type {
            fn deref_mut(&mut self) -> &mut Container { &mut self.container }
        }
    )+ };
}
inherit_container!(
    SelectSubmenu,
    WarningSettingsSubmenu,
    ThemeSubmenu,
    SettingsSelectorComponent
);

/// Values of the project-overridable rows, before an input changes one of them.
fn overridable_row_values(settings_list: &SettingsList) -> Vec<(JsString, JsString)> {
    ROW_SETTINGS_KEYS
        .iter()
        .filter_map(|(id, _)| {
            let id = JsString::from(*id);
            settings_list.value(&id).map(|value| (id, value))
        })
        .collect()
}

/// The settings-file key path behind each row that a trusted project file can override.
pub const ROW_SETTINGS_KEYS: &[(&str, &[&str])] = &[
    ("autocompact", &["compaction", "enabled"]),
    ("show-images", &["terminal", "showImages"]),
    ("image-width-cells", &["terminal", "imageWidthCells"]),
    ("auto-resize-images", &["images", "autoResize"]),
    ("block-images", &["images", "blockImages"]),
    ("skill-commands", &["enableSkillCommands"]),
    ("transport", &["transport"]),
    ("http-idle-timeout", &["httpIdleTimeoutMs"]),
    ("hide-thinking", &["hideThinkingBlock"]),
    ("mermaid-rendering", &["markdown", "mermaid"]),
    ("hide-tool-output", &["hideToolOutput"]),
    ("hide-coordination-messages", &["hideCoordinationMessages"]),
    ("collapse-changelog", &["collapseChangelog"]),
    ("quiet-startup", &["quietStartup"]),
    ("install-telemetry", &["enableInstallTelemetry"]),
    ("default-project-trust", &["defaultProjectTrust"]),
    ("double-escape-action", &["doubleEscapeAction"]),
    ("tree-filter-mode", &["treeFilterMode"]),
    ("show-hardware-cursor", &["showHardwareCursor"]),
    ("editor-padding", &["editorPaddingX"]),
    ("output-padding", &["outputPad"]),
    ("autocomplete-max-visible", &["autocompleteMaxVisible"]),
    ("clear-on-shrink", &["terminal", "clearOnShrink"]),
    ("terminal-progress", &["terminal", "showTerminalProgress"]),
    ("theme", &["theme"]),
];

fn build_change_handler(
    callbacks: Rc<SettingsCallbacks>,
    overridden_rows: Rc<RefCell<Vec<JsString>>>,
) -> SettingsChangeHandler {
    Rc::new(move |row: &JsString, new_value: &JsString| {
        apply_row_change(&callbacks, row, new_value);
        if (callbacks.after_row_change)(row) {
            overridden_rows.borrow_mut().push(row.clone());
        }
    })
}

fn apply_row_change(callbacks: &SettingsCallbacks, id: &JsString, new_value: &JsString) {
    let Ok(id) = id.to_utf8() else {
        return;
    };
    if let Some(callback) = boolean_row_callback(callbacks, id.as_str()) {
        callback(new_value == "true");
        return;
    }
    match id.as_str() {
        "image-width-cells" => (callbacks.on_image_width_cells_change)(parse_int(new_value.units(), 10)),
        "steering-mode" => apply_parsed(SteeringMode::parse(new_value), &callbacks.on_steering_mode_change),
        "follow-up-mode" => apply_parsed(SteeringMode::parse(new_value), &callbacks.on_follow_up_mode_change),
        "transport" => apply_parsed(parse_transport(new_value), &callbacks.on_transport_change),
        "http-idle-timeout" => apply_parsed(
            parse_http_idle_timeout_ms(new_value),
            &callbacks.on_http_idle_timeout_ms_change,
        ),
        "mermaid-rendering" => (callbacks.on_mermaid_rendering_mode_change)(mermaid_mode(new_value)),
        "default-project-trust" => apply_parsed(
            default_project_trust_from_label(new_value),
            &callbacks.on_default_project_trust_change,
        ),
        "double-escape-action" => apply_parsed(
            parse_double_escape(new_value),
            &callbacks.on_double_escape_action_change,
        ),
        "tree-filter-mode" => apply_parsed(parse_tree_filter(new_value), &callbacks.on_tree_filter_mode_change),
        "editor-padding" => (callbacks.on_editor_padding_x_change)(parse_int(new_value.units(), 10)),
        "output-padding" => (callbacks.on_output_pad_change)(if new_value == "0" { 0 } else { 1 }),
        "autocomplete-max-visible" => {
            (callbacks.on_autocomplete_max_visible_change)(parse_int(new_value.units(), 10));
        }
        "theme" => (callbacks.on_theme_change)(new_value),
        _ => {}
    }
}

fn parse_http_idle_timeout_ms(label: &JsString) -> Option<f64> {
    let timeout = HTTP_IDLE_TIMEOUT_CHOICES.iter().find(|(choice, _)| label == *choice);
    timeout.map(|(_, ms)| *ms as f64)
}

fn apply_parsed<T>(value: Option<T>, callback: &Rc<dyn Fn(T)>) {
    if let Some(value) = value {
        callback(value);
    }
}

fn boolean_row_callback<'a>(callbacks: &'a SettingsCallbacks, id: &str) -> Option<&'a dyn Fn(bool)> {
    let callback = match id {
        "autocompact" => &callbacks.on_auto_compact_change,
        "show-images" => &callbacks.on_show_images_change,
        "auto-resize-images" => &callbacks.on_auto_resize_images_change,
        "block-images" => &callbacks.on_block_images_change,
        "skill-commands" => &callbacks.on_enable_skill_commands_change,
        "hide-thinking" => &callbacks.on_hide_thinking_block_change,
        "hide-tool-output" => &callbacks.on_hide_tool_output_change,
        "hide-coordination-messages" => &callbacks.on_hide_coordination_messages_change,
        "collapse-changelog" => &callbacks.on_collapse_changelog_change,
        "quiet-startup" => &callbacks.on_quiet_startup_change,
        "install-telemetry" => &callbacks.on_enable_install_telemetry_change,
        "show-hardware-cursor" => &callbacks.on_show_hardware_cursor_change,
        "clear-on-shrink" => &callbacks.on_clear_on_shrink_change,
        "terminal-progress" => &callbacks.on_show_terminal_progress_change,
        _ => return None,
    };
    Some(callback.as_ref())
}

fn mermaid_mode(value: &JsString) -> MermaidRenderingMode {
    if value == "off" {
        MermaidRenderingMode::Off
    } else if value == "final" {
        MermaidRenderingMode::Final
    } else {
        MermaidRenderingMode::Streaming
    }
}
