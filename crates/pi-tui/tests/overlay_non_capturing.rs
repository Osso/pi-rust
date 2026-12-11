use crate::shared_components as components;
use crate::shared_virtual_terminal as virtual_terminal;

use pi_js_compat::js_json::JsString;
use std::cell::RefCell;
use std::rc::Rc;

use components::{TestState, container, focusable_component, inputs, test_component};
use pi_tui::TUI;
use pi_tui::tui::{ComponentRef, OverlayOptions, SizeValue, TuiExt};
use virtual_terminal::{VirtualTerminal, concrete};

fn wait<T: TuiExt>(tui: &Rc<T>, terminal: &Rc<RefCell<VirtualTerminal>>) {
    tui.flush_pending().unwrap();
    terminal.borrow_mut().flush();
}

fn send<T: TuiExt>(tui: &Rc<T>, terminal: &Rc<RefCell<VirtualTerminal>>, data: &str) {
    terminal.borrow_mut().send_input(data);
    tui.process_events();
}

fn non_capturing_options() -> OverlayOptions {
    OverlayOptions {
        non_capturing: true,
        ..Default::default()
    }
}

fn positioned(row: f64, col: f64, width: f64) -> OverlayOptions {
    OverlayOptions {
        row: Some(SizeValue::Absolute(row)),
        col: Some(SizeValue::Absolute(col)),
        width: Some(SizeValue::Absolute(width)),
        non_capturing: true,
        ..Default::default()
    }
}

fn set_input_handler(state: &Rc<RefCell<TestState>>, handler: impl Fn(&JsString) + 'static) {
    state.borrow_mut().on_input = Some(Rc::new(handler));
}

struct Fixture {
    terminal: Rc<RefCell<VirtualTerminal>>,
    tui: Rc<TUI>,
    editor: ComponentRef,
    editor_state: Rc<RefCell<TestState>>,
    editor_focus: Rc<std::cell::Cell<bool>>,
}

fn fixture() -> Fixture {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);
    let (editor, editor_state, editor_focus) = focusable_component(&["EDITOR"]);
    tui.add_child(test_component(&[]).0);
    tui.set_focus(Some(editor.clone()));
    tui.start().unwrap();
    Fixture {
        terminal,
        tui,
        editor,
        editor_state,
        editor_focus,
    }
}

fn overlay_component(lines: &[&str]) -> (ComponentRef, Rc<RefCell<TestState>>, Rc<std::cell::Cell<bool>>) {
    focusable_component(lines)
}

#[path = "overlay_non_capturing/part_1.rs"]
mod part_1;

#[path = "overlay_non_capturing/part_2.rs"]
mod part_2;
