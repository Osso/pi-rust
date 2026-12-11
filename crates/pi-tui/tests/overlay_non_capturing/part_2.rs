//! Non-capturing overlay focus restore, no-ops, and visual order.

use super::*;

#[test]
fn set_focus_null_explicitly_clears_visible_overlay_restore() {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);
    let (overlay, overlay_state, overlay_focus) = overlay_component(&["OVERLAY"]);
    tui.add_child(test_component(&[]).0);
    tui.start().unwrap();
    tui.show_overlay(overlay, None);
    tui.set_focus(None);
    send(&tui, &terminal, "x");
    wait(&tui, &terminal);
    assert!(inputs(&overlay_state).is_empty());
    assert!(!overlay_focus.get());
    tui.stop().unwrap();
}

#[test]
fn blocked_replacement_set_focus_null_resumes_the_visible_overlay() {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);
    let (replacement, replacement_state, _replacement_focus) = overlay_component(&["REPLACEMENT"]);
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    {
        let tui = Rc::clone(&tui);
        set_input_handler(&replacement_state, move |data| {
            if data == "\r" {
                tui.set_focus(None);
            }
        });
    }
    {
        let tui = Rc::clone(&tui);
        let replacement = replacement.clone();
        set_input_handler(&overlay_state, move |data| {
            if data == "b" {
                tui.set_focus(Some(replacement.clone()));
            }
        });
    }
    tui.add_child(test_component(&[]).0);
    tui.start().unwrap();
    tui.show_overlay(overlay, None);
    send(&tui, &terminal, "b");
    wait(&tui, &terminal);
    send(&tui, &terminal, "\r");
    send(&tui, &terminal, "x");
    wait(&tui, &terminal);
    assert_eq!(inputs(&replacement_state), vec!["\r".to_string()]);
    assert_eq!(inputs(&overlay_state), vec!["b".to_string(), "x".to_string()]);
    tui.stop().unwrap();
}

#[test]
fn temporarily_invisible_focused_overlay_falls_back_without_losing_restore_eligibility() {
    let f = fixture();
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    let visible = Rc::new(std::cell::Cell::new(true));
    let visibility = Rc::clone(&visible);
    f.tui.show_overlay(
        overlay,
        Some(OverlayOptions {
            visible: Some(Rc::new(move |_, _| visibility.get())),
            ..Default::default()
        }),
    );
    f.tui.set_focus(Some(f.editor.clone()));
    visible.set(false);
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&f.editor_state), vec!["x".to_string()]);
    assert!(inputs(&overlay_state).is_empty());
    visible.set(true);
    send(&f.tui, &f.terminal, "y");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&f.editor_state), vec!["x".to_string()]);
    assert_eq!(inputs(&overlay_state), vec!["y".to_string()]);
    f.tui.stop().unwrap();
}

#[test]
fn temporarily_invisible_focused_overlay_with_null_pre_focus_restores_when_visible_again() {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    let visible = Rc::new(std::cell::Cell::new(true));
    let visibility = Rc::clone(&visible);
    tui.add_child(test_component(&[]).0);
    tui.start().unwrap();
    tui.show_overlay(
        overlay,
        Some(OverlayOptions {
            visible: Some(Rc::new(move |_, _| visibility.get())),
            ..Default::default()
        }),
    );
    visible.set(false);
    send(&tui, &terminal, "x");
    wait(&tui, &terminal);
    assert!(inputs(&overlay_state).is_empty());
    visible.set(true);
    send(&tui, &terminal, "y");
    wait(&tui, &terminal);
    assert_eq!(inputs(&overlay_state), vec!["y".to_string()]);
    tui.stop().unwrap();
}

#[test]
fn cyclic_overlay_pre_focus_ancestry_does_not_hang_focus_changes() {
    let f = fixture();
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    f.tui.set_focus(Some(overlay.clone()));
    let handle = f.tui.show_overlay(overlay, Some(non_capturing_options()));
    handle.focus();
    f.tui.set_focus(Some(f.editor.clone()));
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&f.editor_state), vec!["x".to_string()]);
    assert!(inputs(&overlay_state).is_empty());
    f.tui.stop().unwrap();
}

#[test]
fn handle_input_restores_the_focus_order_top_overlay_after_base_focus_steal() {
    let f = fixture();
    let (lower, lower_state, _lower_focus) = overlay_component(&["LOWER"]);
    let (upper, upper_state, _upper_focus) = overlay_component(&["UPPER"]);
    let lower_handle = f.tui.show_overlay(lower, None);
    f.tui.show_overlay(upper, None);
    lower_handle.focus();
    f.tui.set_focus(Some(f.editor.clone()));
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&lower_state), vec!["x".to_string()]);
    assert!(inputs(&upper_state).is_empty());
    assert!(inputs(&f.editor_state).is_empty());
    f.tui.stop().unwrap();
}

#[test]
fn hide_overlay_does_not_reassign_focus_when_topmost_overlay_is_non_capturing() {
    let f = fixture();
    let (capturing, _capturing_state, capturing_focus) = overlay_component(&["CAP"]);
    let (non_capturing_overlay, _nc_state, _nc_focus) = overlay_component(&["NC"]);
    f.tui.show_overlay(capturing, None);
    f.tui.show_overlay(non_capturing_overlay, Some(non_capturing_options()));
    assert!(capturing_focus.get());
    f.tui.hide_overlay();
    wait(&f.tui, &f.terminal);
    assert!(capturing_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn multiple_capturing_and_non_capturing_overlays_restore_focus_through_removals() {
    let f = fixture();
    let (c1, _c1_state, c1_focus) = overlay_component(&["C1"]);
    let (n1, _n1_state, _n1_focus) = overlay_component(&["N1"]);
    let (c2, _c2_state, c2_focus) = overlay_component(&["C2"]);
    let (n2, _n2_state, _n2_focus) = overlay_component(&["N2"]);
    let c1_handle = f.tui.show_overlay(c1, None);
    f.tui.show_overlay(n1, Some(non_capturing_options()));
    let c2_handle = f.tui.show_overlay(c2, None);
    f.tui.show_overlay(n2, Some(non_capturing_options()));
    assert!(c2_focus.get());
    c2_handle.hide();
    wait(&f.tui, &f.terminal);
    assert!(c1_focus.get());
    c1_handle.hide();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn capturing_overlay_unfocus_on_topmost_capturing_overlay_falls_back_to_pre_focus() {
    let f = fixture();
    let (capturing, _capturing_state, capturing_focus) = overlay_component(&["CAP"]);
    let handle = f.tui.show_overlay(capturing, None);
    assert!(capturing_focus.get());
    handle.unfocus();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!capturing_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn focus_on_hidden_overlay_is_a_no_op() {
    let f = fixture();
    let (overlay, _overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    let handle = f.tui.show_overlay(overlay, Some(non_capturing_options()));
    handle.set_hidden(true);
    handle.focus();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!handle.is_focused());
    f.tui.stop().unwrap();
}

#[test]
fn focus_after_hide_is_a_no_op() {
    let f = fixture();
    let (overlay, _overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    let handle = f.tui.show_overlay(overlay, Some(non_capturing_options()));
    handle.hide();
    handle.focus();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!handle.is_focused());
    f.tui.stop().unwrap();
}

#[test]
fn unfocus_when_overlay_does_not_have_focus_is_a_no_op() {
    let f = fixture();
    let (overlay, _overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    let handle = f.tui.show_overlay(overlay, Some(non_capturing_options()));
    handle.unfocus();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!handle.is_focused());
    f.tui.stop().unwrap();
}

#[test]
fn unfocus_with_null_pre_focus_clears_focus_and_does_not_route_input_back_to_overlay() {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    tui.add_child(test_component(&[]).0);
    tui.start().unwrap();
    let overlay_handle = tui.show_overlay(overlay, None);
    assert!(overlay_handle.is_focused());
    overlay_handle.unfocus();
    assert!(!overlay_handle.is_focused());
    send(&tui, &terminal, "x");
    wait(&tui, &terminal);
    assert!(inputs(&overlay_state).is_empty());
    assert!(!overlay_handle.is_focused());
    tui.stop().unwrap();
}

#[test]
fn toggle_focus_between_non_capturing_overlays_then_unfocus_returns_to_editor() {
    let f = fixture();
    let (a, _a_state, a_focus) = overlay_component(&["A"]);
    let (b, _b_state, b_focus) = overlay_component(&["B"]);
    let a_handle = f.tui.show_overlay(a, Some(non_capturing_options()));
    let b_handle = f.tui.show_overlay(b, Some(non_capturing_options()));
    a_handle.focus();
    b_handle.focus();
    a_handle.focus();
    a_handle.unfocus();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!a_focus.get());
    assert!(!b_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn explicit_unfocus_target_supports_cycling_between_three_overlays_and_editor() {
    let f = fixture();
    let (a, a_state, _a_focus) = overlay_component(&["A"]);
    let (b, b_state, _b_focus) = overlay_component(&["B"]);
    let (c, c_state, _c_focus) = overlay_component(&["C"]);
    let a_handle = f.tui.show_overlay(a, None);
    let b_handle = f.tui.show_overlay(b, None);
    let c_handle = f.tui.show_overlay(c, None);

    a_handle.focus();
    send(&f.tui, &f.terminal, "a");
    wait(&f.tui, &f.terminal);
    b_handle.focus();
    send(&f.tui, &f.terminal, "b");
    wait(&f.tui, &f.terminal);
    c_handle.focus();
    send(&f.tui, &f.terminal, "c");
    wait(&f.tui, &f.terminal);
    c_handle.unfocus_to(Some(f.editor.clone()));
    send(&f.tui, &f.terminal, "e");
    wait(&f.tui, &f.terminal);
    a_handle.focus();
    send(&f.tui, &f.terminal, "A");
    wait(&f.tui, &f.terminal);
    a_handle.unfocus_to(Some(f.editor.clone()));
    send(&f.tui, &f.terminal, "E");
    wait(&f.tui, &f.terminal);

    assert_eq!(inputs(&a_state), vec!["a".to_string(), "A".to_string()]);
    assert_eq!(inputs(&b_state), vec!["b".to_string()]);
    assert_eq!(inputs(&c_state), vec!["c".to_string()]);
    assert_eq!(inputs(&f.editor_state), vec!["e".to_string(), "E".to_string()]);
    assert!(f.editor_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn explicit_null_unfocus_target_clears_focus_without_restoring_overlays() {
    let (terminal, handle) = concrete(80, 24);
    let tui = TUI::new(handle);
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    tui.add_child(test_component(&[]).0);
    tui.start().unwrap();
    let overlay_handle = tui.show_overlay(overlay, None);
    overlay_handle.unfocus_to(None);
    send(&tui, &terminal, "x");
    wait(&tui, &terminal);
    assert!(inputs(&overlay_state).is_empty());
    assert!(!overlay_handle.is_focused());
    tui.stop().unwrap();
}

#[test]
fn hiding_focused_overlay_falls_back_to_next_visual_frontmost_overlay() {
    let f = fixture();
    let (a, a_state, _a_focus) = overlay_component(&["A"]);
    let (b, b_state, _b_focus) = overlay_component(&["B"]);
    let (c, c_state, _c_focus) = overlay_component(&["C"]);
    let a_handle = f.tui.show_overlay(a, None);
    let b_handle = f.tui.show_overlay(b, None);
    f.tui.show_overlay(c, None);
    a_handle.focus();
    b_handle.focus();
    b_handle.set_hidden(true);
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&a_state), vec!["x".to_string()]);
    assert!(inputs(&b_state).is_empty());
    assert!(inputs(&c_state).is_empty());
    f.tui.stop().unwrap();
}

#[test]
fn focus_on_already_focused_overlay_bumps_visual_order() {
    let (terminal, handle) = concrete(20, 6);
    let tui = TUI::new(handle);
    tui.add_child(test_component(&[]).0);
    tui.start().unwrap();
    let (a, _a_state) = test_component(&["A"]);
    let (b, _b_state) = test_component(&["B"]);
    let (c, _c_state) = test_component(&["C"]);
    let a_handle = tui.show_overlay(a, Some(positioned(0.0, 0.0, 1.0)));
    tui.show_overlay(b, Some(positioned(0.0, 0.0, 1.0)));
    a_handle.focus();
    tui.show_overlay(c, Some(positioned(0.0, 0.0, 1.0)));
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('C'));
    a_handle.focus();
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('A'));
    assert!(a_handle.is_focused());
    tui.stop().unwrap();
}

#[test]
fn default_rendering_order_for_overlapping_overlays_follows_creation_order() {
    let (terminal, handle) = concrete(20, 6);
    let tui = TUI::new(handle);
    tui.add_child(test_component(&[]).0);
    tui.start().unwrap();
    let (a, _a_state) = test_component(&["A"]);
    let (b, _b_state) = test_component(&["B"]);
    tui.show_overlay(a, Some(positioned(0.0, 0.0, 1.0)));
    tui.show_overlay(b, Some(positioned(0.0, 0.0, 1.0)));
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('B'));
    tui.stop().unwrap();
}

#[test]
fn focus_on_lower_overlay_renders_it_on_top() {
    let (terminal, handle) = concrete(20, 6);
    let tui = TUI::new(handle);
    tui.add_child(test_component(&[]).0);
    tui.start().unwrap();
    let (a, _a_state) = test_component(&["A"]);
    let (b, _b_state) = test_component(&["B"]);
    let lower = tui.show_overlay(a, Some(positioned(0.0, 0.0, 1.0)));
    tui.show_overlay(b, Some(positioned(0.0, 0.0, 1.0)));
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('B'));
    lower.focus();
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('A'));
    tui.hide_overlay();
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('B'));
    tui.stop().unwrap();
}

#[test]
fn focusing_middle_overlay_places_it_on_top_while_preserving_others_relative_order() {
    let (terminal, handle) = concrete(20, 6);
    let tui = TUI::new(handle);
    tui.add_child(test_component(&[]).0);
    tui.start().unwrap();
    let (a, _a_state) = test_component(&["A"]);
    let (b, _b_state) = test_component(&["B"]);
    let (c, _c_state) = test_component(&["C"]);
    tui.show_overlay(a, Some(positioned(0.0, 0.0, 1.0)));
    let middle = tui.show_overlay(b, Some(positioned(0.0, 0.0, 1.0)));
    let top = tui.show_overlay(c, Some(positioned(0.0, 0.0, 1.0)));
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('C'));
    middle.focus();
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('B'));
    middle.hide();
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('C'));
    top.hide();
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('A'));
    tui.stop().unwrap();
}

#[test]
fn capturing_overlay_hidden_and_shown_again_renders_on_top_after_unhide() {
    let (terminal, handle) = concrete(20, 6);
    let tui = TUI::new(handle);
    tui.add_child(test_component(&[]).0);
    tui.start().unwrap();
    let (a, _a_state) = test_component(&["A"]);
    let (b, _b_state) = test_component(&["B"]);
    let (c, _c_state) = test_component(&["C"]);
    tui.show_overlay(a, Some(positioned(0.0, 0.0, 1.0)));
    let capturing = tui.show_overlay(
        b,
        Some(OverlayOptions {
            row: Some(SizeValue::Absolute(0.0)),
            col: Some(SizeValue::Absolute(0.0)),
            width: Some(SizeValue::Absolute(1.0)),
            ..Default::default()
        }),
    );
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('B'));
    capturing.set_hidden(true);
    tui.show_overlay(c, Some(positioned(0.0, 0.0, 1.0)));
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('C'));
    capturing.set_hidden(false);
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('B'));
    tui.stop().unwrap();
}

#[test]
fn unfocus_does_not_change_visual_order_until_another_overlay_is_focused() {
    let (terminal, handle) = concrete(20, 6);
    let tui = TUI::new(handle);
    tui.add_child(test_component(&[]).0);
    tui.start().unwrap();
    let (a, _a_state) = test_component(&["A"]);
    let (b, _b_state) = test_component(&["B"]);
    let a_handle = tui.show_overlay(a, Some(positioned(0.0, 0.0, 1.0)));
    let b_handle = tui.show_overlay(b, Some(positioned(0.0, 0.0, 1.0)));
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('B'));
    a_handle.focus();
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('A'));
    a_handle.unfocus();
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('A'));
    b_handle.focus();
    tui.request_render(true);
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0].chars().next(), Some('B'));
    tui.stop().unwrap();
}
