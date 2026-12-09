//! Standalone target: Input and Editor share a process-global binding registry.

#[path = "support/editor_host.rs"]
mod editor_host;

use std::sync::Mutex;

use pi_tui::Input;
use pi_tui::keybindings::{KeybindingsManager, set_keybindings, tui_keybindings};

const BACKWARD: &[&str] = &["\x7f", "\x1b[127;2u", "\x1b[27;2;127~"];
const FORWARD: &[&str] = &["\x1b[3~", "\x04", "\x1b[3;2~", "\x1b[3$"];
const TEXT: &str = "a😀e\u{301}d";
const POSITION_CURSOR: &[&str] = &["\x05", "\x1b[D", "\x1b[D"];
static REGISTRY: Mutex<()> = Mutex::new(());

fn assert_edit(key: &str, expected: &str) {
    let mut input = Input::new(Default::default());
    input.set_value(TEXT);
    for &data in POSITION_CURSOR {
        input.handle_input(data);
    }
    input.handle_input(key);
    assert_eq!(input.get_value(), expected, "Input {key:?}");
    if expected != TEXT {
        input.handle_input("\x1f");
        assert_eq!(input.get_value(), TEXT);
    }

    let (mut editor, _) = editor_host::editor();
    editor.set_text(format!("first\n{TEXT}"));
    for &data in POSITION_CURSOR {
        editor_host::send(&mut editor, data);
    }
    editor_host::send(&mut editor, key);
    assert_eq!(editor.get_text(), format!("first\n{expected}"), "Editor {key:?}");
    if expected != TEXT {
        editor_host::send(&mut editor, "\x1f");
        assert_eq!(editor.get_text(), format!("first\n{TEXT}"));
    }
}

#[test]
fn default_character_deletion_aliases_remove_one_grapheme_and_support_undo() {
    let _guard = REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    set_keybindings(KeybindingsManager::new(tui_keybindings(), Vec::new()));
    for &key in BACKWARD {
        assert_edit(key, "ae\u{301}d");
    }
    for &key in FORWARD {
        assert_edit(key, "a😀d");
    }
}

#[test]
fn configured_character_deletion_replaces_all_default_aliases_in_both_components() {
    let _guard = REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    set_keybindings(KeybindingsManager::new(
        tui_keybindings(),
        vec![
            ("tui.editor.deleteCharBackward".into(), vec!["ctrl+g".into()]),
            ("tui.editor.deleteCharForward".into(), vec!["ctrl+q".into()]),
        ],
    ));
    assert_edit("\x07", "ae\u{301}d");
    assert_edit("\x11", "a😀d");
    for &key in BACKWARD.iter().chain(FORWARD) {
        assert_edit(key, TEXT);
    }
}

const LEGACY_NEWLINES: &[&str] = &["\x1b\r", "\x1b[13;2~", "\n"];

fn text_after(key: &str) -> String {
    let (mut editor, _) = editor_host::editor();
    editor.set_text("ab");
    editor_host::send(&mut editor, key);
    editor.get_text().to_utf8_lossy()
}

#[test]
fn legacy_newline_encodings_follow_the_newline_binding() {
    let _guard = REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    set_keybindings(KeybindingsManager::new(tui_keybindings(), Vec::new()));
    for &key in LEGACY_NEWLINES {
        assert_eq!(text_after(key), "ab\n", "default binding, {key:?}");
    }

    set_keybindings(KeybindingsManager::new(
        tui_keybindings(),
        vec![("tui.input.newLine".into(), vec!["Shift+Enter".into(), "CTRL+J".into()])],
    ));
    for &key in LEGACY_NEWLINES {
        assert_eq!(text_after(key), "ab\n", "mixed-case binding, {key:?}");
    }

    for user in [Vec::new(), vec!["f4".into()]] {
        set_keybindings(KeybindingsManager::new(
            tui_keybindings(),
            vec![("tui.input.newLine".into(), user.clone())],
        ));
        for &key in LEGACY_NEWLINES {
            assert!(!text_after(key).contains('\n'), "newLine = {user:?}, {key:?}");
        }
    }
    assert_eq!(text_after("\x1bOS"), "ab\n", "the configured F4 inserts the newline");
}
