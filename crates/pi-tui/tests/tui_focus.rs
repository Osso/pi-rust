use crate::shared_components as components;
use crate::shared_virtual_terminal as virtual_terminal;

use pi_js_compat::js_json::JsString;
use std::cell::RefCell;
use std::rc::Rc;

use components::{focusable_component, inputs, render_count, set_lines, test_component};
use pi_tui::TUI;
use pi_tui::root_compositor::{RootCompositor, RootCompositorOptions, RootLayoutEntry};
use pi_tui::tui::{TuiExt, TuiInputListenerResult, component};
use virtual_terminal::{VirtualTerminal, concrete};

const FOCUS_IN: &str = "\x1b[I";
const FOCUS_OUT: &str = "\x1b[O";

fn wait<T: TuiExt>(tui: &Rc<T>, terminal: &Rc<RefCell<VirtualTerminal>>) {
    tui.flush_pending().unwrap();
    terminal.borrow_mut().flush();
}

fn send<T: TuiExt>(tui: &Rc<T>, terminal: &Rc<RefCell<VirtualTerminal>>, data: &str) {
    terminal.borrow_mut().send_input(data);
    tui.process_events();
}

fn writes_contain(terminal: &Rc<RefCell<VirtualTerminal>>, sequence: &str) -> bool {
    let units = sequence.encode_utf16().collect::<Vec<_>>();
    terminal
        .borrow()
        .writes()
        .units()
        .windows(units.len())
        .any(|window| window == units)
}

#[test]
fn root_compositor_children_remain_mounted_during_focus_changes() {
    let (_terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (first, _, first_focused) = focusable_component(&[]);
    let (second, _, second_focused) = focusable_component(&[]);
    let (overlay, _, overlay_focused) = focusable_component(&[]);
    let compositor = RootCompositor::new(RootCompositorOptions {
        get_height: Rc::new(|| 10),
        flow: Vec::new(),
        bottom: vec![
            RootLayoutEntry::new(first.clone()),
            RootLayoutEntry::new(second.clone()),
        ],
    });

    tui.add_child(component(compositor));
    tui.show_overlay(overlay, None);
    tui.set_focus(Some(first));
    tui.set_focus(Some(second));

    assert!(!first_focused.get());
    assert!(second_focused.get());
    assert!(!overlay_focused.get());
}

#[test]
fn does_not_enable_or_disable_terminal_focus_reporting() {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);

    tui.start().unwrap();
    tui.start().unwrap();
    wait(&tui, &terminal);
    tui.stop().unwrap();
    tui.stop().unwrap();

    assert!(!writes_contain(&terminal, "\x1b[?1004h"));
    assert!(!writes_contain(&terminal, "\x1b[?1004l"));
}

#[test]
fn focus_reports_do_not_defer_rendering() {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);
    let (component, state) = test_component(&["initial"]);
    tui.add_child(component);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let focused_render_count = render_count(&state);

    send(&tui, &terminal, FOCUS_OUT);
    set_lines(&state, &["stale", "state"]);
    tui.request_render(false);
    set_lines(&state, &["latest", "state"]);
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(render_count(&state), focused_render_count + 1);
    assert_eq!(
        &terminal.borrow_mut().flush_and_get_viewport()[..2],
        ["latest", "state"]
    );

    send(&tui, &terminal, FOCUS_IN);
    wait(&tui, &terminal);
    assert_eq!(render_count(&state), focused_render_count + 1);
    tui.stop().unwrap();
}

#[test]
fn focus_reports_do_not_cancel_a_queued_forced_render() {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);
    let (component, state) = test_component(&["initial"]);
    tui.add_child(component);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let focused_render_count = render_count(&state);

    let redraws_before_force = tui.full_redraws();
    set_lines(&state, &["forced while hidden"]);
    tui.request_render(true);
    send(&tui, &terminal, FOCUS_OUT);
    wait(&tui, &terminal);

    assert_eq!(render_count(&state), focused_render_count + 1);
    assert_eq!(tui.full_redraws(), redraws_before_force + 1);
    assert_eq!(
        &terminal.borrow_mut().flush_and_get_viewport()[..1],
        ["forced while hidden"]
    );

    send(&tui, &terminal, FOCUS_IN);
    wait(&tui, &terminal);
    assert_eq!(render_count(&state), focused_render_count + 1);
    assert_eq!(tui.full_redraws(), redraws_before_force + 1);
    tui.stop().unwrap();
}

#[test]
fn focus_reports_do_not_defer_state_before_stop_and_restart() {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);
    let (component, state) = test_component(&["initial"]);
    tui.add_child(component);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let initial_render_count = render_count(&state);

    send(&tui, &terminal, FOCUS_OUT);
    set_lines(&state, &["updated while hidden"]);
    tui.request_render(false);
    wait(&tui, &terminal);
    assert_eq!(render_count(&state), initial_render_count + 1);

    tui.stop().unwrap();
    tui.start().unwrap();
    wait(&tui, &terminal);

    assert_eq!(render_count(&state), initial_render_count + 2);
    assert_eq!(
        &terminal.borrow_mut().flush_and_get_viewport()[..1],
        ["updated while hidden"]
    );
    tui.stop().unwrap();
}

#[test]
fn renders_state_requested_while_stopped_after_restart() {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);
    let (component, state) = test_component(&["initial"]);
    tui.add_child(component);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let initial_render_count = render_count(&state);

    tui.stop().unwrap();
    set_lines(&state, &["updated while stopped"]);
    tui.request_render(false);
    tui.start().unwrap();
    wait(&tui, &terminal);

    assert_eq!(render_count(&state), initial_render_count + 1);
    assert_eq!(
        &terminal.borrow_mut().flush_and_get_viewport()[..1],
        ["updated while stopped"]
    );
    tui.stop().unwrap();
}

#[test]
fn consumes_focus_events_instead_of_forwarding_them_to_the_focused_component() {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);
    let (component, state, _focus) = focusable_component(&["initial"]);
    tui.add_child(component.clone());
    tui.set_focus(Some(component));
    tui.start().unwrap();
    wait(&tui, &terminal);

    let listener_inputs: Rc<RefCell<Vec<JsString>>> = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&listener_inputs);
    tui.add_input_listener(Rc::new(move |data: &JsString| {
        recorded.borrow_mut().push(data.clone());
        TuiInputListenerResult::default()
    }));

    send(&tui, &terminal, FOCUS_OUT);
    send(&tui, &terminal, FOCUS_IN);
    send(&tui, &terminal, "x");

    assert_eq!(*listener_inputs.borrow(), vec!["x".to_string()]);
    assert_eq!(inputs(&state), vec!["x".to_string()]);
    tui.stop().unwrap();
}
