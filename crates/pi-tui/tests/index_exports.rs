//! Package-root export contracts (`packages/tui/src/index.ts`).
//!
//! The `Key` map and the `Marked` facade are compared against the pinned
//! TypeScript module through the shared oracle.

use crate::shared_virtual_terminal as virtual_terminal;

#[test]
fn frozen_root_tui_constructs_and_renders() {
    use pi_tui::tui::TuiExt;
    let (terminal, handle) = virtual_terminal::concrete(20, 5);
    let tui = pi_tui::TUI::new(handle);
    tui.add_child(pi_tui::tui::component(pi_tui::Text::new("root", 0, 0)));
    tui.start().unwrap();
    tui.flush_pending().unwrap();
    assert!(terminal.borrow().viewport().iter().any(|line| line.trim() == "root"));
    tui.stop().unwrap();
}

#[test]
fn pinned_root_helpers_are_exported() {
    let plain = pi_js_compat::js_json::JsString::from("plain");
    let kitty_a = pi_js_compat::js_json::JsString::from("\x1b[97u");

    assert_eq!(pi_tui::decode_typed_text(&plain), Some("plain".into()));
    assert_eq!(pi_tui::decode_typed_text(&kitty_a), Some("a".into()));
    assert_eq!(pi_tui::canonical_key_id("Shift+CTRL+x"), "ctrl+shift+x");

    let _: Option<pi_tui::FlowRenderRegionLayout> = None;
    let _: Option<pi_tui::RootFlowLayout> = None;
    let _: Option<pi_tui::RootLayoutRect> = None;
}
