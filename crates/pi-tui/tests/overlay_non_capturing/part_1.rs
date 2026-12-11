//! Non-capturing overlay focus transfer and input redirection.

use super::*;

#[test]
fn non_capturing_overlay_preserves_focus_on_creation() {
    let f = fixture();
    let (overlay, _state, focus) = overlay_component(&["OVERLAY"]);
    f.tui.show_overlay(overlay, Some(non_capturing_options()));
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn focus_transfers_focus_to_the_overlay() {
    let f = fixture();
    let (overlay, _state, focus) = overlay_component(&["OVERLAY"]);
    let handle = f.tui.show_overlay(overlay, Some(non_capturing_options()));
    handle.focus();
    wait(&f.tui, &f.terminal);
    assert!(!f.editor_focus.get());
    assert!(focus.get());
    assert!(handle.is_focused());
    f.tui.stop().unwrap();
}

#[test]
fn unfocus_restores_previous_focus() {
    let f = fixture();
    let (overlay, _state, focus) = overlay_component(&["OVERLAY"]);
    let handle = f.tui.show_overlay(overlay, Some(non_capturing_options()));
    handle.focus();
    handle.unfocus();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!focus.get());
    assert!(!handle.is_focused());
    f.tui.stop().unwrap();
}

#[test]
fn set_hidden_false_on_non_capturing_overlay_does_not_auto_focus() {
    let f = fixture();
    let (overlay, _state, focus) = overlay_component(&["OVERLAY"]);
    let handle = f.tui.show_overlay(overlay, Some(non_capturing_options()));
    handle.set_hidden(true);
    handle.set_hidden(false);
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn hide_when_overlay_is_not_focused_does_not_change_focus() {
    let f = fixture();
    let (overlay, _state, _focus) = overlay_component(&["OVERLAY"]);
    let handle = f.tui.show_overlay(overlay, Some(non_capturing_options()));
    handle.hide();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn hide_when_focused_restores_focus() {
    let f = fixture();
    let (overlay, _state, focus) = overlay_component(&["OVERLAY"]);
    let handle = f.tui.show_overlay(overlay, Some(non_capturing_options()));
    handle.focus();
    handle.hide();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn capturing_overlay_removed_with_non_capturing_below_restores_focus_to_editor() {
    let f = fixture();
    let (non_capturing, _nc_state, nc_focus) = overlay_component(&["NC"]);
    let (capturing, _cap_state, cap_focus) = overlay_component(&["CAP"]);
    f.tui.show_overlay(non_capturing, Some(non_capturing_options()));
    let handle = f.tui.show_overlay(capturing, None);
    assert!(cap_focus.get());
    handle.hide();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!nc_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn sub_overlay_cleanup_then_hide_overlay_restores_focus_and_input_to_editor() {
    let f = fixture();
    let (timer, _timer_state, timer_focus) = overlay_component(&["TIMER"]);
    let (controller, controller_state, controller_focus) = overlay_component(&["CTRL"]);
    let timer_handle = f.tui.show_overlay(timer, Some(non_capturing_options()));
    f.tui.show_overlay(controller, None);
    assert!(controller_focus.get());
    assert!(!f.editor_focus.get());
    timer_handle.hide();
    f.tui.hide_overlay();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!controller_focus.get());
    assert!(!timer_focus.get());
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&f.editor_state), vec!["x".to_string()]);
    assert!(inputs(&controller_state).is_empty());
    f.tui.stop().unwrap();
}

#[test]
fn removed_focused_child_overlay_does_not_become_parent_overlay_fallback() {
    let f = fixture();
    let (child, _child_state, _child_focus) = overlay_component(&["CHILD"]);
    let (parent, _parent_state, _parent_focus) = overlay_component(&["PARENT"]);
    let child_handle = f.tui.show_overlay(child, Some(non_capturing_options()));
    child_handle.focus();
    let parent_handle = f.tui.show_overlay(parent, None);
    assert!(parent_handle.is_focused());
    child_handle.hide();
    parent_handle.hide();
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&f.editor_state), vec!["x".to_string()]);
    assert!(f.editor_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn microtask_deferred_sub_overlay_pattern_restores_focus() {
    let f = fixture();
    let (timer, _timer_state, timer_focus) = overlay_component(&["TIMER"]);
    let (controller, controller_state, controller_focus) = overlay_component(&["CTRL"]);
    let timer_handle = f.tui.show_overlay(timer, Some(non_capturing_options()));
    f.tui.show_overlay(controller, None);
    wait(&f.tui, &f.terminal);
    assert!(controller_focus.get());
    assert!(!f.editor_focus.get());

    timer_handle.hide();
    f.tui.hide_overlay();
    wait(&f.tui, &f.terminal);
    assert!(f.editor_focus.get());
    assert!(!controller_focus.get());
    assert!(!timer_focus.get());

    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&f.editor_state), vec!["x".to_string()]);
    assert!(inputs(&controller_state).is_empty());
    f.tui.stop().unwrap();
}

#[test]
fn handle_input_redirection_skips_non_capturing_overlays_when_focused_overlay_becomes_invisible() {
    let f = fixture();
    let (fallback, fallback_state, fallback_focus) = overlay_component(&["FALLBACK"]);
    let (non_capturing_overlay, nc_state, _nc_focus) = overlay_component(&["NC"]);
    let (primary, primary_state, _primary_focus) = overlay_component(&["PRIMARY"]);
    let visible = Rc::new(std::cell::Cell::new(true));
    let visibility = Rc::clone(&visible);
    f.tui.show_overlay(fallback, None);
    f.tui.show_overlay(non_capturing_overlay, Some(non_capturing_options()));
    f.tui.show_overlay(
        primary,
        Some(OverlayOptions {
            visible: Some(Rc::new(move |_, _| visibility.get())),
            ..Default::default()
        }),
    );
    visible.set(false);
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert!(inputs(&primary_state).is_empty());
    assert!(inputs(&nc_state).is_empty());
    assert_eq!(inputs(&fallback_state), vec!["x".to_string()]);
    assert!(fallback_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn active_base_focus_replacement_receives_close_input_before_overlay_restore() {
    let f = fixture();
    let (replacement, replacement_state, _replacement_focus) = overlay_component(&["REPLACEMENT"]);
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    {
        let tui = Rc::clone(&f.tui);
        let replacement = replacement.clone();
        set_input_handler(&overlay_state, move |data| {
            if data == "b" {
                tui.set_focus(Some(replacement.clone()));
            }
        });
    }
    {
        let tui = Rc::clone(&f.tui);
        let editor = f.editor.clone();
        set_input_handler(&replacement_state, move |data| {
            if data == "\r" {
                tui.set_focus(Some(editor.clone()));
            }
        });
    }
    f.tui.show_overlay(overlay, None);
    send(&f.tui, &f.terminal, "b");
    wait(&f.tui, &f.terminal);
    assert!(_replacement_focus.get());

    send(&f.tui, &f.terminal, "\r");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&replacement_state), vec!["\r".to_string()]);
    assert_eq!(inputs(&overlay_state), vec!["b".to_string()]);
    assert!(_overlay_focus.get());

    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&overlay_state), vec!["b".to_string(), "x".to_string()]);
    f.tui.stop().unwrap();
}

#[test]
fn active_replacement_still_receives_input_when_it_is_another_overlay_pre_focus() {
    let f = fixture();
    let (replacement, replacement_state, replacement_focus) = overlay_component(&["REPLACEMENT"]);
    let (passive, _passive_state, _passive_focus) = overlay_component(&["PASSIVE"]);
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    {
        let tui = Rc::clone(&f.tui);
        let replacement = replacement.clone();
        set_input_handler(&overlay_state, move |data| {
            if data == "b" {
                tui.set_focus(Some(replacement.clone()));
            }
        });
    }
    {
        let tui = Rc::clone(&f.tui);
        let editor = f.editor.clone();
        set_input_handler(&replacement_state, move |data| {
            if data == "\r" {
                tui.set_focus(Some(editor.clone()));
            }
        });
    }
    f.tui.set_focus(Some(replacement.clone()));
    f.tui.show_overlay(passive, Some(non_capturing_options()));
    f.tui.set_focus(Some(f.editor.clone()));
    f.tui.show_overlay(overlay, None);
    send(&f.tui, &f.terminal, "b");
    wait(&f.tui, &f.terminal);
    assert!(replacement_focus.get());

    send(&f.tui, &f.terminal, "1");
    send(&f.tui, &f.terminal, "\r");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&replacement_state), vec!["1".to_string(), "\r".to_string()]);
    assert_eq!(inputs(&overlay_state), vec!["b".to_string()]);
    f.tui.stop().unwrap();
}

#[test]
fn blocked_replacement_can_move_focus_internally_before_overlay_restore() {
    let f = fixture();
    let (base, base_component) = container();
    let (editor, _editor_state, _editor_focus) = overlay_component(&["EDITOR"]);
    let (first, first_state, _first_focus) = overlay_component(&["FIRST"]);
    let (second, second_state, _second_focus) = overlay_component(&["SECOND"]);
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    base.borrow_mut().add_child(editor.clone());
    base.borrow_mut().add_child(first.clone());
    base.borrow_mut().add_child(second.clone());
    f.tui.add_child(base_component);
    f.tui.set_focus(Some(editor.clone()));
    {
        let tui = Rc::clone(&f.tui);
        let first = first.clone();
        set_input_handler(&overlay_state, move |data| {
            if data == "b" {
                tui.set_focus(Some(first.clone()));
            }
        });
    }
    {
        let tui = Rc::clone(&f.tui);
        let second = second.clone();
        set_input_handler(&first_state, move |data| {
            if data == "n" {
                tui.set_focus(Some(second.clone()));
            }
        });
    }
    {
        let tui = Rc::clone(&f.tui);
        let base = Rc::clone(&base);
        let editor = editor.clone();
        set_input_handler(&second_state, move |data| {
            if data == "\r" {
                base.borrow_mut().clear();
                base.borrow_mut().add_child(editor.clone());
                tui.set_focus(Some(editor.clone()));
            }
        });
    }
    f.tui.show_overlay(overlay, None);
    send(&f.tui, &f.terminal, "b");
    wait(&f.tui, &f.terminal);
    send(&f.tui, &f.terminal, "n");
    wait(&f.tui, &f.terminal);
    send(&f.tui, &f.terminal, "2");
    send(&f.tui, &f.terminal, "\r");
    wait(&f.tui, &f.terminal);

    assert_eq!(inputs(&overlay_state), vec!["b".to_string()]);
    assert_eq!(inputs(&first_state), vec!["n".to_string()]);
    assert_eq!(inputs(&second_state), vec!["2".to_string(), "\r".to_string()]);
    assert!(_overlay_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn removed_replacement_restores_overlay_even_when_overlay_pre_focus_differs() {
    let f = fixture();
    let (base, base_component) = container();
    let (editor, _editor_state, _editor_focus) = overlay_component(&["EDITOR"]);
    let (palette, _palette_state, _palette_focus) = overlay_component(&["PALETTE"]);
    let (replacement, replacement_state, _replacement_focus) = overlay_component(&["REPLACEMENT"]);
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    base.borrow_mut().add_child(editor.clone());
    base.borrow_mut().add_child(palette.clone());
    base.borrow_mut().add_child(replacement.clone());
    f.tui.add_child(base_component);
    f.tui.set_focus(Some(palette.clone()));
    {
        let tui = Rc::clone(&f.tui);
        let replacement = replacement.clone();
        set_input_handler(&overlay_state, move |data| {
            if data == "b" {
                tui.set_focus(Some(replacement.clone()));
            }
        });
    }
    {
        let tui = Rc::clone(&f.tui);
        let base = Rc::clone(&base);
        let editor = editor.clone();
        set_input_handler(&replacement_state, move |data| {
            if data == "\r" {
                base.borrow_mut().clear();
                base.borrow_mut().add_child(editor.clone());
                tui.set_focus(Some(editor.clone()));
            }
        });
    }
    f.tui.show_overlay(overlay, None);
    send(&f.tui, &f.terminal, "b");
    wait(&f.tui, &f.terminal);
    send(&f.tui, &f.terminal, "\r");
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);

    assert_eq!(inputs(&overlay_state), vec!["b".to_string(), "x".to_string()]);
    assert_eq!(inputs(&replacement_state), vec!["\r".to_string()]);
    assert!(_overlay_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn unfocus_target_releases_a_blocked_overlay_while_replacement_remains_focused() {
    let f = fixture();
    let (fallback, fallback_state, _fallback_focus) = overlay_component(&["FALLBACK"]);
    let (target, target_state, _target_focus) = overlay_component(&["TARGET"]);
    let (replacement, replacement_state, replacement_focus) = overlay_component(&["REPLACEMENT"]);
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    {
        let tui = Rc::clone(&f.tui);
        let fallback = fallback.clone();
        set_input_handler(&replacement_state, move |data| {
            if data == "\r" {
                tui.set_focus(Some(fallback.clone()));
            }
        });
    }
    let overlay_handle = f.tui.show_overlay(overlay, None);
    {
        let tui = Rc::clone(&f.tui);
        let replacement = replacement.clone();
        let handle = overlay_handle;
        let target = target.clone();
        set_input_handler(&overlay_state, move |data| {
            if data == "b" {
                tui.set_focus(Some(replacement.clone()));
                handle.unfocus_to(Some(target.clone()));
            }
        });
    }
    send(&f.tui, &f.terminal, "b");
    wait(&f.tui, &f.terminal);
    assert!(replacement_focus.get());
    send(&f.tui, &f.terminal, "\r");
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);

    assert_eq!(inputs(&overlay_state), vec!["b".to_string()]);
    assert_eq!(inputs(&replacement_state), vec!["\r".to_string()]);
    assert!(inputs(&fallback_state).is_empty());
    assert_eq!(inputs(&target_state), vec!["x".to_string()]);
    f.tui.stop().unwrap();
}

#[test]
fn handle_input_restores_focus_to_a_visible_focused_overlay_after_base_focus_steal() {
    let f = fixture();
    let (replacement, _replacement_state, _replacement_focus) = overlay_component(&["REPLACEMENT"]);
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    f.tui.show_overlay(overlay, None);
    assert!(_overlay_focus.get());
    f.tui.set_focus(Some(replacement));
    f.tui.set_focus(Some(f.editor.clone()));
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&overlay_state), vec!["x".to_string()]);
    assert!(inputs(&f.editor_state).is_empty());
    f.tui.stop().unwrap();
}

#[test]
fn handle_input_restores_explicitly_focused_raw_sub_overlay_after_base_focus_steal() {
    let f = fixture();
    let (controller, controller_state, _controller_focus) = overlay_component(&["CONTROLLER"]);
    let (sub_overlay, sub_state, _sub_focus) = overlay_component(&["SUB"]);
    f.tui.show_overlay(controller, None);
    let sub_handle = f.tui.show_overlay(sub_overlay, Some(non_capturing_options()));
    sub_handle.focus();
    f.tui.set_focus(Some(f.editor.clone()));
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&sub_state), vec!["x".to_string()]);
    assert!(inputs(&controller_state).is_empty());
    assert!(inputs(&f.editor_state).is_empty());
    f.tui.stop().unwrap();
}

#[test]
fn passive_non_capturing_overlay_does_not_regain_input_after_base_focus() {
    let f = fixture();
    let (passive, passive_state, _passive_focus) = overlay_component(&["PASSIVE"]);
    f.tui.show_overlay(passive, Some(non_capturing_options()));
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&f.editor_state), vec!["x".to_string()]);
    assert!(inputs(&passive_state).is_empty());
    assert!(f.editor_focus.get());
    f.tui.stop().unwrap();
}

#[test]
fn explicitly_focused_non_capturing_overlay_regains_input_after_base_focus_steal() {
    let f = fixture();
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["NC"]);
    let handle = f.tui.show_overlay(overlay, Some(non_capturing_options()));
    handle.focus();
    f.tui.set_focus(Some(f.editor.clone()));
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&overlay_state), vec!["x".to_string()]);
    assert!(inputs(&f.editor_state).is_empty());
    f.tui.stop().unwrap();
}

#[test]
fn unfocus_prevents_a_visible_overlay_from_regaining_input() {
    let f = fixture();
    let (overlay, overlay_state, _overlay_focus) = overlay_component(&["OVERLAY"]);
    let handle = f.tui.show_overlay(overlay, None);
    handle.unfocus();
    send(&f.tui, &f.terminal, "x");
    wait(&f.tui, &f.terminal);
    assert_eq!(inputs(&f.editor_state), vec!["x".to_string()]);
    assert!(inputs(&overlay_state).is_empty());
    assert!(f.editor_focus.get());
    f.tui.stop().unwrap();
}
