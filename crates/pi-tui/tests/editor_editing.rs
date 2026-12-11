//! Ported from `packages/tui/test/editor.test.ts` (`public state accessors`,
//! `Backslash+Enter`, `Kitty CSI-u`, `Unicode text editing`, `Kill ring`,
//! `Undo`, `Character jump`).
use pi_js_compat::js_json::JsString;
use pi_tui::tui::Component;

use crate::shared_editor_host as editor_host;

use editor_host::{cursor, editor, send};
use pi_tui::components::editor::EditorTheme;
use pi_tui::tui::Focusable;

fn typed(
    text: &str,
) -> (
    pi_tui::components::editor::Editor,
    std::rc::Rc<std::cell::RefCell<editor_host::FakeHostState>>,
) {
    let (mut editor, state) = editor();
    for ch in text.chars() {
        send(&mut editor, ch.to_string());
    }
    (editor, state)
}

#[path = "editor_editing/part_1.rs"]
mod part_1;

#[path = "editor_editing/part_2.rs"]
mod part_2;
