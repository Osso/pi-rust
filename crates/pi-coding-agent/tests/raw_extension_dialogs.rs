use std::{cell::RefCell, rc::Rc};

use pi_coding_agent::modes::interactive::components::{
    extension_editor::{ExtensionEditorComponent, ExtensionEditorHost},
    extension_input::{ExtensionInputComponent, ExtensionInputOptions},
    extension_selector::{ExtensionSelectorComponent, ExtensionSelectorOptions},
    settings_selector::SelectSubmenu,
};
use pi_js_compat::js_json::JsString;
use pi_tui::tui::Component;

fn initialize_theme() {
    use pi_coding_agent::modes::interactive::theme::{
        ColorMode, ColorValue, REQUIRED_COLORS, Theme, set_theme_instance,
    };
    let colors: Vec<_> = REQUIRED_COLORS
        .iter()
        .map(|name| (JsString::from(*name), ColorValue::Index(0.0)))
        .collect();
    let theme = Theme::new(&colors, &colors, ColorMode::Color256, None, None).unwrap();
    set_theme_instance(std::sync::Arc::new(theme));
}

struct EditorHost;

impl pi_tui::components::editor::EditorHost for EditorHost {
    fn terminal_rows(&self) -> usize {
        24
    }
    fn request_render(&self) {}
    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        Rc::new(Self)
    }
}
impl pi_tui::components::editor::EditorFixedCell for EditorHost {
    fn place(&self, _: i64, _: i64) {}
    fn clear(&self) {}
    fn update(&self, _: &JsString) -> bool {
        false
    }
}
impl ExtensionEditorHost for EditorHost {
    fn suspend(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        panic!("external editor not requested")
    }
    fn resume(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        panic!("external editor not requested")
    }
    fn request_forced_render(&self) {}
}

#[test]
fn settings_submenu_retains_raw_title_options_and_selection_callback() {
    initialize_theme();
    for raw in [
        JsString::from_utf16(vec![0xd800]),
        JsString::from_utf16(vec![0xdc00]),
        JsString::from("😀"),
    ] {
        let values = Rc::new(RefCell::new(Vec::new()));
        let selected = Rc::clone(&values);
        let mut submenu = SelectSubmenu::new(
            &raw,
            &raw,
            vec![pi_tui::SelectItem::new(&raw, &raw)],
            &raw,
            Rc::new(move |value| selected.borrow_mut().push(value.clone())),
            Rc::new(|| {}),
            None,
        );
        assert!(submenu.render(40).iter().any(|line| line.contains(&raw)));
        submenu.handle_input(&"\r".into());
        assert_eq!(*values.borrow(), vec![raw]);
    }
}

#[test]
fn extension_editor_preserves_raw_prefill_and_submission() {
    initialize_theme();
    for raw in [
        JsString::from_utf16(vec![0xd800]),
        JsString::from_utf16(vec![0xdc00]),
        JsString::from("😀"),
    ] {
        let submitted = Rc::new(RefCell::new(Vec::new()));
        let output = Rc::clone(&submitted);
        let mut editor = ExtensionEditorComponent::new(
            Rc::new(EditorHost),
            pi_coding_agent::core::keybindings::KeybindingsManager::new(Default::default(), None),
            &raw,
            Some(&raw),
            Rc::new(move |value| output.borrow_mut().push(value)),
            Rc::new(|| {}),
            pi_coding_agent::modes::interactive::components::extension_editor::ExtensionEditorOptions {
                editor: Default::default(),
                external_editor_command: Some("unused".into()),
            },
        );
        assert!(editor.render(40).iter().any(|line| line.contains(&raw)));
        editor.handle_input(&"\r".into());
        assert_eq!(*submitted.borrow(), vec![raw]);
    }
}

#[test]
fn extension_dialogs_preserve_native_titles_options_and_submitted_values() {
    initialize_theme();
    for raw in [
        JsString::from_utf16(vec![0xd800]),
        JsString::from_utf16(vec![0xdc00]),
        JsString::from("😀"),
    ] {
        let submitted = Rc::new(RefCell::new(Vec::new()));
        let selected = Rc::clone(&submitted);
        let mut selector = ExtensionSelectorComponent::new(
            &raw,
            vec![raw.clone()],
            Rc::new(move |value| selected.borrow_mut().push(value)),
            Rc::new(|| {}),
            ExtensionSelectorOptions::default(),
        );
        assert_eq!(selector.base_title(), &raw);
        assert!(selector.render(40).iter().any(|line| line.contains(&raw)));
        selector.handle_input(&JsString::from("\r"));
        assert_eq!(*submitted.borrow(), vec![raw.clone()]);
        selector.invalidate();
        assert!(selector.render(40).iter().any(|line| line.contains(&raw)));

        let input_result = Rc::clone(&submitted);
        let mut input = ExtensionInputComponent::new(
            &raw,
            None,
            Rc::new(move |value| input_result.borrow_mut().push(value)),
            Rc::new(|| {}),
            ExtensionInputOptions::default(),
        );
        assert_eq!(input.base_title(), &raw);
        input.handle_input(&raw);
        input.handle_input(&JsString::from("\r"));
        assert_eq!(*submitted.borrow(), vec![raw.clone(), raw.clone()]);
        assert!(input.render(40).iter().any(|line| line.contains(&raw)));
    }
}

/// The TUI focuses dialogs through `Component::as_focusable_mut`; the extension input must pass
/// focus to its inner input, which then emits the hardware cursor marker (IME positioning).
#[test]
fn extension_input_receives_tui_focus_and_shows_the_cursor_marker() {
    initialize_theme();
    let input: Rc<RefCell<dyn Component>> = Rc::new(RefCell::new(ExtensionInputComponent::new(
        &JsString::from("Name"),
        None,
        Rc::new(|_| {}),
        Rc::new(|| {}),
        ExtensionInputOptions::default(),
    )));

    input
        .borrow_mut()
        .as_focusable_mut()
        .expect("extension input is focusable")
        .set_focused(true);

    let lines = input.borrow_mut().render(40);
    assert!(lines.iter().any(|line| line.contains(pi_tui::tui::CURSOR_MARKER)));
}

/// Frozen extension-selector.ts:112-117: Down on an empty list and Enter on an empty option string
/// select nothing.
#[test]
fn extension_selector_ignores_empty_lists_and_empty_option_strings() {
    initialize_theme();
    let selected = Rc::new(RefCell::new(Vec::<JsString>::new()));
    let captured = Rc::clone(&selected);
    let mut empty = ExtensionSelectorComponent::new(
        &JsString::from("Pick"),
        Vec::new(),
        Rc::new(move |value| captured.borrow_mut().push(value)),
        Rc::new(|| {}),
        ExtensionSelectorOptions::default(),
    );
    empty.handle_input(&JsString::from("j"));
    empty.handle_input(&JsString::from("\r"));

    let captured = Rc::clone(&selected);
    let mut blank = ExtensionSelectorComponent::new(
        &JsString::from("Pick"),
        vec![JsString::default(), JsString::from("real")],
        Rc::new(move |value| captured.borrow_mut().push(value)),
        Rc::new(|| {}),
        ExtensionSelectorOptions::default(),
    );
    blank.handle_input(&JsString::from("\r"));
    blank.handle_input(&JsString::from("j"));
    blank.handle_input(&JsString::from("\r"));

    assert_eq!(*selected.borrow(), vec![JsString::from("real")]);
}
