//! Building the settings list items from the current configuration.

use super::*;

fn insert_after(items: &mut Vec<SettingItem>, after_id: &str, item: SettingItem) {
    if let Some(index) = items.iter().position(|existing| existing.id == after_id) {
        items.insert(index + 1, item);
    }
}

pub(super) fn base_items(
    config: &SettingsConfig,
    callbacks: &Rc<SettingsCallbacks>,
    follow_up_key: &JsString,
    current_warnings: Rc<RefCell<Settings>>,
) -> Vec<SettingItem> {
    let callbacks_for_warnings = callbacks.clone();
    let callbacks_for_thinking = callbacks.clone();
    let callbacks_for_theme = callbacks.clone();
    let config_available_themes = config.available_themes.clone();
    let terminal_theme = config.terminal_theme;
    let current_theme = config.current_theme.clone();
    let thinking_levels = config.available_thinking_levels.clone();
    let mut items = primary_settings(config, follow_up_key);
    items.extend([
        SettingItem {
            id: "warnings".into(),
            label: "Warnings".into(),
            description: Some("Enable or disable individual warnings".into()),
            current_value: "configure".into(),
            values: None,
            submenu: Some(Rc::new(move |_current: &JsString, done: SubmenuDone| {
                let warnings = current_warnings.borrow().clone();
                let on_change = callbacks_for_warnings.on_warnings_change.clone();
                component(WarningSettingsSubmenu::new(
                    &warnings,
                    Rc::new({
                        let current_warnings = current_warnings.clone();
                        move |warnings| {
                            *current_warnings.borrow_mut() = warnings.clone();
                            on_change(warnings);
                        }
                    }),
                    {
                        let done = done.clone();
                        Rc::new(move || done(None))
                    },
                ))
            })),
        },
        SettingItem {
            id: "thinking".into(),
            label: "Thinking level".into(),
            description: Some("Reasoning depth for thinking-capable models".into()),
            current_value: config.thinking_level.as_str().into(),
            values: None,
            submenu: Some(Rc::new(move |current_value: &JsString, done: SubmenuDone| {
                let options: Vec<SelectItem> = thinking_levels
                    .iter()
                    .map(|level| {
                        SelectItem::new(level.as_str(), level.as_str())
                            .with_description(super::super::thinking_selector::level_description(*level))
                    })
                    .collect();
                let on_change = callbacks_for_thinking.on_thinking_level_change.clone();
                let done_for_select = done.clone();
                let thinking_levels = thinking_levels.clone();
                component(SelectSubmenu::new(
                    "Thinking Level",
                    "Select reasoning depth for thinking-capable models",
                    options,
                    current_value,
                    Rc::new(move |value: &JsString| {
                        if let Some(level) = thinking_levels.iter().find(|level| value == level.as_str()) {
                            on_change(*level);
                            done_for_select(Some(value.into()));
                        }
                    }),
                    {
                        let done = done.clone();
                        Rc::new(move || done(None))
                    },
                    None,
                ))
            })),
        },
        SettingItem {
            id: "theme".into(),
            label: "Theme".into(),
            description: Some("Color theme for the interface".into()),
            current_value: current_theme,
            values: None,
            submenu: Some(Rc::new(move |current_value: &JsString, done: SubmenuDone| {
                let callbacks = callbacks_for_theme.clone();
                let on_done = done.clone();
                let submenu = ThemeSubmenu::new(
                    current_value,
                    terminal_theme,
                    config_available_themes.clone(),
                    callbacks,
                    Rc::new(move |value: Option<&JsString>| on_done(value.cloned())),
                );
                component(submenu)
            })),
        },
    ]);
    items
}

fn primary_settings(config: &SettingsConfig, follow_up_key: &JsString) -> Vec<SettingItem> {
    let mut items = Vec::from(queue_mode_settings(config, follow_up_key));
    items.extend(transport_settings(config));
    items.extend(display_settings(config));
    items.extend(startup_settings(config));
    items.extend(navigation_settings(config));
    items
}

fn queue_mode_settings(config: &SettingsConfig, follow_up_key: &JsString) -> [SettingItem; 3] {
    [
        boolean_setting("autocompact", "Auto-compact", "Automatically compact context when it gets too large", config.auto_compact),
        SettingItem {
            id: "steering-mode".into(),
            label: "Steering mode".into(),
            description: Some(
                "Enter while streaming queues steering messages. 'one-at-a-time': deliver one, wait for response. 'all': deliver all at once."
                    .into(),
            ),
            current_value: config.steering_mode.as_str().into(),
            values: Some(vec!["one-at-a-time".into(), "all".into()]),
            submenu: None,
        },
        SettingItem {
            id: "follow-up-mode".into(),
            label: "Follow-up mode".into(),
            description: Some(js_format!(
                "{} queues follow-up messages until agent stops. 'one-at-a-time': deliver one, wait for response. 'all': deliver all at once.", follow_up_key
            )),
            current_value: config.follow_up_mode.as_str().into(),
            values: Some(vec!["one-at-a-time".into(), "all".into()]),
            submenu: None,
        },
    ]
}

fn transport_settings(config: &SettingsConfig) -> [SettingItem; 2] {
    [
        SettingItem {
            id: "transport".into(),
            label: "Transport".into(),
            description: Some("Preferred transport for providers that support multiple transports".into()),
            current_value: transport_name(config.transport).into(),
            values: Some(vec![
                "sse".into(),
                "websocket".into(),
                "websocket-cached".into(),
                "auto".into(),
            ]),
            submenu: None,
        },
        SettingItem {
            id: "http-idle-timeout".into(),
            label: "HTTP idle timeout".into(),
            description: Some(
                "Maximum idle gap while waiting for HTTP headers or body chunks. Disable for local models that pause longer than five minutes."
                    .into(),
            ),
            current_value: format_http_idle_timeout_ms(config.http_idle_timeout_ms).into(),
            values: Some(
                HTTP_IDLE_TIMEOUT_CHOICES
                    .iter()
                    .map(|(label, _)| (*label).into())
                    .collect(),
            ),
            submenu: None,
        },
    ]
}

fn display_settings(config: &SettingsConfig) -> [SettingItem; 4] {
    [
        boolean_setting(
            "hide-thinking",
            "Hide thinking",
            "Hide thinking blocks in assistant responses",
            config.hide_thinking_block,
        ),
        SettingItem {
            id: "mermaid-rendering".into(),
            label: "Mermaid diagrams".into(),
            description: Some("Render Mermaid code blocks as Unicode diagrams".into()),
            current_value: config.mermaid_rendering_mode.as_str().into(),
            values: Some(vec!["off".into(), "final".into(), "streaming".into()]),
            submenu: None,
        },
        boolean_setting(
            "hide-tool-output",
            "Hide tool output",
            "Hide tool results, Bash commands, and Pyrun code; these tools keep only their name and timing",
            config.hide_tool_output,
        ),
        boolean_setting(
            "hide-coordination-messages",
            "Hide coordination messages",
            "Hide mailbox notices and broadcasts in chat and queued previews; delivery stays unchanged",
            config.hide_coordination_messages,
        ),
    ]
}

fn startup_settings(config: &SettingsConfig) -> [SettingItem; 3] {
    [
        boolean_setting(
            "collapse-changelog",
            "Collapse changelog",
            "Show condensed changelog after updates",
            config.collapse_changelog,
        ),
        boolean_setting(
            "quiet-startup",
            "Quiet startup",
            "Disable verbose printing at startup",
            config.quiet_startup,
        ),
        boolean_setting(
            "install-telemetry",
            "Install telemetry",
            "Send an anonymous version/update ping after changelog-detected updates",
            config.enable_install_telemetry,
        ),
    ]
}

fn navigation_settings(config: &SettingsConfig) -> [SettingItem; 3] {
    [
        SettingItem {
            id: "default-project-trust".into(),
            label: "Default project trust".into(),
            description: Some(
                "Fallback behavior when no extension or saved trust decision decides project trust".into(),
            ),
            current_value: default_project_trust_label(config.default_project_trust).into(),
            values: Some(default_project_trust_labels()),
            submenu: None,
        },
        SettingItem {
            id: "double-escape-action".into(),
            label: "Double-escape action".into(),
            description: Some("Action when pressing Escape twice with empty editor".into()),
            current_value: double_escape_name(config.double_escape_action).into(),
            values: Some(vec!["tree".into(), "fork".into(), "none".into()]),
            submenu: None,
        },
        SettingItem {
            id: "tree-filter-mode".into(),
            label: "Tree filter mode".into(),
            description: Some("Default filter when opening /tree".into()),
            current_value: tree_filter_name(config.tree_filter_mode).into(),
            values: Some(string_values(&TREE_FILTER_MODE_NAMES)),
            submenu: None,
        },
    ]
}

pub(super) fn insert_editor_and_terminal_settings(items: &mut Vec<SettingItem>, config: &SettingsConfig) {
    insert_after(
        items,
        "block-images",
        boolean_setting(
            "skill-commands",
            "Skill commands",
            "Register skills as /skill:name commands",
            config.enable_skill_commands,
        ),
    );
    insert_after(
        items,
        "skill-commands",
        boolean_setting(
            "show-hardware-cursor",
            "Show hardware cursor",
            "Show the terminal cursor while still positioning it for IME support",
            config.show_hardware_cursor,
        ),
    );
    insert_after(
        items,
        "show-hardware-cursor",
        SettingItem {
            id: "editor-padding".into(),
            label: "Editor padding".into(),
            description: Some("Horizontal padding for input editor (0-3)".into()),
            current_value: js_number_to_string(config.editor_padding_x).into(),
            values: Some(vec!["0".into(), "1".into(), "2".into(), "3".into()]),
            submenu: None,
        },
    );
    insert_after(
        items,
        "editor-padding",
        SettingItem {
            id: "output-padding".into(),
            label: "Output padding".into(),
            description: Some("Horizontal padding for user messages, assistant messages, and thinking".into()),
            current_value: js_format!("{}", config.output_pad),
            values: Some(vec!["0".into(), "1".into()]),
            submenu: None,
        },
    );
    insert_after(
        items,
        "output-padding",
        SettingItem {
            id: "autocomplete-max-visible".into(),
            label: "Autocomplete max items".into(),
            description: Some("Max visible items in autocomplete dropdown (3-20)".into()),
            current_value: js_number_to_string(config.autocomplete_max_visible).into(),
            values: Some(vec![
                "3".into(),
                "5".into(),
                "7".into(),
                "10".into(),
                "15".into(),
                "20".into(),
            ]),
            submenu: None,
        },
    );
    insert_after(
        items,
        "autocomplete-max-visible",
        boolean_setting(
            "clear-on-shrink",
            "Clear on shrink",
            "Clear empty rows when content shrinks (may cause flicker)",
            config.clear_on_shrink,
        ),
    );
    insert_after(
        items,
        "clear-on-shrink",
        boolean_setting(
            "terminal-progress",
            "Terminal progress",
            "Show OSC 9;4 progress indicators in the terminal tab bar",
            config.show_terminal_progress,
        ),
    );
}

pub(super) fn insert_image_settings(items: &mut Vec<SettingItem>, config: &SettingsConfig, supports_images: bool) {
    if supports_images {
        items.insert(
            1,
            boolean_setting(
                "show-images",
                "Show images",
                "Render images inline in terminal",
                config.show_images,
            ),
        );
        items.insert(
            2,
            SettingItem {
                id: "image-width-cells".into(),
                label: "Image width".into(),
                description: Some("Preferred inline image width in terminal cells".into()),
                current_value: js_number_to_string(config.image_width_cells).into(),
                values: Some(vec!["60".into(), "80".into(), "120".into()]),
                submenu: None,
            },
        );
    }
    let auto_resize_index = if supports_images { 3 } else { 1 };
    items.insert(
        auto_resize_index,
        boolean_setting(
            "auto-resize-images",
            "Auto-resize images",
            "Resize large images to 2000x2000 max for better model compatibility",
            config.auto_resize_images,
        ),
    );
    insert_after(
        items,
        "auto-resize-images",
        boolean_setting(
            "block-images",
            "Block images",
            "Prevent images from being sent to LLM providers",
            config.block_images,
        ),
    );
}

const TREE_FILTER_MODE_NAMES: [&str; 5] = ["default", "no-tools", "user-only", "labeled-only", "all"];

fn string_values(values: &[&str]) -> Vec<JsString> {
    values.iter().map(|value| JsString::from(*value)).collect()
}

fn boolean_setting(id: &str, label: &str, description: &str, value: bool) -> SettingItem {
    SettingItem {
        id: id.into(),
        label: label.into(),
        description: Some(description.into()),
        current_value: bool_value(value).into(),
        values: Some(bool_values()),
        submenu: None,
    }
}
