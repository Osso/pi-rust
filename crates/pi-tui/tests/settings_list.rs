use pi_js_compat::js_json::JsString;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};

use pi_tui::components::settings_list::{SettingItem, SettingsList, SettingsListOptions, SettingsListTheme};
use pi_tui::keybindings::{KeybindingsManager, get_keybindings, set_keybindings, tui_keybindings};
use pi_tui::tui::Component;
use pi_tui::utils::visible_width;

static KEYBINDINGS_TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock_keybindings() -> MutexGuard<'static, ()> {
    KEYBINDINGS_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

struct RestoreKeybindings(KeybindingsManager);

impl Drop for RestoreKeybindings {
    fn drop(&mut self) {
        set_keybindings(self.0.clone());
    }
}

fn items() -> Vec<SettingItem> {
    vec![SettingItem {
        id: "tui-mode".into(),
        label: "TUI mode".into(),
        description: None,
        current_value: "regular".into(),
        values: Some(vec!["regular".into(), "fullscreen".into()]),
        submenu: None,
    }]
}

fn list(changes: Rc<RefCell<Vec<(JsString, JsString)>>>, enable_search: bool) -> SettingsList {
    SettingsList::new(
        items(),
        10,
        SettingsListTheme::plain("> "),
        Rc::new(move |id: &JsString, value: &JsString| {
            changes.borrow_mut().push((id.into(), value.into()));
        }),
        Rc::new(|| {}),
        SettingsListOptions { enable_search },
    )
}

#[test]
fn preserves_spaces_in_search_and_activates_space_before_a_query() {
    let _lock = lock_keybindings();
    let changes = Rc::new(RefCell::new(Vec::new()));
    let change_sink = Rc::clone(&changes);
    let mut list = SettingsList::new(
        vec![
            SettingItem {
                id: "ui-mode".into(),
                label: "UI mode".into(),
                description: None,
                current_value: "regular".into(),
                values: Some(vec!["regular".into(), "fullscreen".into()]),
                submenu: None,
            },
            SettingItem {
                id: "steering-mode".into(),
                label: "Steering mode".into(),
                description: None,
                current_value: "all".into(),
                values: Some(vec!["all".into(), "one-at-a-time".into()]),
                submenu: None,
            },
        ],
        10,
        SettingsListTheme::plain("> "),
        Rc::new(move |id: &JsString, value: &JsString| {
            change_sink.borrow_mut().push((id.clone(), value.clone()));
        }),
        Rc::new(|| {}),
        SettingsListOptions { enable_search: true },
    );

    list.handle_input(&JsString::from(" "));
    assert_eq!(*changes.borrow(), vec![("ui-mode".into(), "fullscreen".into())]);
    list.handle_input(&JsString::from("mode steering"));
    assert!(list.render(80)[0].contains("mode steering"));
    list.handle_input(&JsString::from("\r"));

    assert_eq!(
        *changes.borrow(),
        vec![
            ("ui-mode".into(), "fullscreen".into()),
            ("steering-mode".into(), "one-at-a-time".into()),
        ]
    );
}

#[test]
fn truncates_empty_state_and_description_to_narrow_widths() {
    let mut empty = SettingsList::new(
        Vec::new(),
        5,
        SettingsListTheme::plain("> "),
        Rc::new(|_, _| {}),
        Rc::new(|| {}),
        SettingsListOptions::default(),
    );
    assert!(empty.render(10).iter().all(|line| visible_width(line) <= 10));

    let mut list = SettingsList::new(
        vec![SettingItem {
            id: "compact".into(),
            label: "Compact".into(),
            description: Some("Compact description".into()),
            current_value: "true".into(),
            values: None,
            submenu: None,
        }],
        5,
        SettingsListTheme::plain("> "),
        Rc::new(|_, _| {}),
        Rc::new(|| {}),
        SettingsListOptions::default(),
    );
    let lines = list.render(1);
    assert!(lines.iter().all(|line| visible_width(line) <= 1));
    let text = lines
        .iter()
        .map(|line| String::from_utf16_lossy(line.units()))
        .collect::<String>();
    assert!(text.contains("Compact"));
}

#[test]
fn pages_searchable_settings_and_keeps_selection_when_caret_moves() {
    let _lock = lock_keybindings();
    let settings = (1..=12)
        .map(|index| SettingItem {
            id: format!("item-{index}").into(),
            label: format!("Item {index}").into(),
            description: None,
            current_value: "on".into(),
            values: None,
            submenu: None,
        })
        .collect();
    let mut list = SettingsList::new(
        settings,
        5,
        SettingsListTheme::plain("> "),
        Rc::new(|_, _| {}),
        Rc::new(|| {}),
        SettingsListOptions { enable_search: true },
    );

    list.handle_input(&JsString::from("\x1b[6~"));
    assert_eq!(list.selected_index(), 5);
    list.handle_input(&JsString::from("\x1b[6~"));
    list.handle_input(&JsString::from("\x1b[6~"));
    assert_eq!(list.selected_index(), 11);
    list.handle_input(&JsString::from("\x1b[5~"));
    assert_eq!(list.selected_index(), 6);

    let changes = Rc::new(RefCell::new(Vec::new()));
    let change_sink = Rc::clone(&changes);
    let mut list = SettingsList::new(
        vec![
            SettingItem {
                id: "thinking".into(),
                label: "Hide thinking".into(),
                description: None,
                current_value: "false".into(),
                values: Some(vec!["false".into(), "true".into()]),
                submenu: None,
            },
            SettingItem {
                id: "tool-output".into(),
                label: "Hide tool output".into(),
                description: None,
                current_value: "false".into(),
                values: Some(vec!["false".into(), "true".into()]),
                submenu: None,
            },
        ],
        5,
        SettingsListTheme::plain("> "),
        Rc::new(move |id: &JsString, value: &JsString| {
            change_sink.borrow_mut().push((id.clone(), value.clone()));
        }),
        Rc::new(|| {}),
        SettingsListOptions { enable_search: true },
    );
    list.handle_input(&JsString::from("hide"));
    list.handle_input(&JsString::from("\x1b[B"));
    list.handle_input(&JsString::from("\x1b[D"));
    list.handle_input(&JsString::from("\r"));
    assert_eq!(*changes.borrow(), vec![("tool-output".into(), "true".into())]);
}

#[test]
fn cancel_binding_on_space_precedes_setting_activation() {
    let _lock = lock_keybindings();
    let previous = get_keybindings();
    let _restore = RestoreKeybindings(previous);
    set_keybindings(KeybindingsManager::new(
        tui_keybindings(),
        vec![("tui.select.cancel".into(), vec!["space".into()])],
    ));

    let changes = Rc::new(RefCell::new(Vec::new()));
    let cancelled = Rc::new(RefCell::new(false));
    let cancelled_callback = Rc::clone(&cancelled);
    let mut list = SettingsList::new(
        items(),
        10,
        SettingsListTheme::plain("> "),
        Rc::new({
            let changes = Rc::clone(&changes);
            move |id: &JsString, value: &JsString| changes.borrow_mut().push((id.clone(), value.clone()))
        }),
        Rc::new(move || *cancelled_callback.borrow_mut() = true),
        SettingsListOptions { enable_search: true },
    );

    list.handle_input(&JsString::from(" "));

    assert!(*cancelled.borrow());
    assert!(changes.borrow().is_empty());
}

#[test]
fn clips_wide_labels_before_aligning_setting_values() {
    let mut list = SettingsList::new(
        vec![
            SettingItem {
                id: "short".into(),
                label: "Short".into(),
                description: None,
                current_value: "enabled".into(),
                values: None,
                submenu: None,
            },
            SettingItem {
                id: "wide".into(),
                label: "界".repeat(17).into(),
                description: None,
                current_value: "disabled".into(),
                values: None,
                submenu: None,
            },
        ],
        5,
        SettingsListTheme::plain("> "),
        Rc::new(|_, _| {}),
        Rc::new(|| {}),
        SettingsListOptions::default(),
    );
    let lines = list.render(80);
    let value_column = |line: &JsString, value: &str| {
        let index = line.find(value).expect("setting value is present");
        visible_width(line.slice(0, index))
    };

    assert_eq!(value_column(&lines[0], "enabled"), value_column(&lines[1], "disabled"));
}
