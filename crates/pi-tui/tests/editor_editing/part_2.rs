//! Editor undo, character jump, and grapheme edits.

use super::*;

#[test]
fn does_nothing_when_undo_stack_is_empty() {
    let (mut editor, _) = editor();
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "");
}

#[test]
fn coalesces_consecutive_word_characters_into_one_undo_unit() {
    let (mut editor, _) = typed("hello world");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "");
}

#[test]
fn undoes_spaces_one_at_a_time() {
    let (mut editor, _) = typed("hello  ");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello ");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "");
}

#[test]
fn undoes_newlines_and_signals_next_word_to_capture_state() {
    let (mut editor, _) = typed("hello\nworld");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello\n");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "");
}

#[test]
fn undoes_backspace() {
    let (mut editor, _) = typed("hello");
    send(&mut editor, "\x7f");
    assert_eq!(editor.get_text(), "hell");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello");
}

#[test]
fn undoes_forward_delete() {
    let (mut editor, _) = typed("hello");
    send(&mut editor, "\x01");
    send(&mut editor, "\x1b[C");
    send(&mut editor, "\x1b[3~");
    assert_eq!(editor.get_text(), "hllo");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello");
}

#[test]
fn undoes_ctrl_w_delete_word_backward() {
    let (mut editor, _) = typed("hello world");
    send(&mut editor, "\x17");
    assert_eq!(editor.get_text(), "hello ");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello world");
}

#[test]
fn undoes_ctrl_k_delete_to_line_end() {
    let (mut editor, _) = typed("hello world");
    send(&mut editor, "\x01");
    for _ in 0..6 {
        send(&mut editor, "\x1b[C");
    }
    send(&mut editor, "\x0b");
    assert_eq!(editor.get_text(), "hello ");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello world");
    send(&mut editor, "|");
    assert_eq!(editor.get_text(), "hello |world");
}

#[test]
fn undoes_ctrl_u_delete_to_line_start() {
    let (mut editor, _) = typed("hello world");
    send(&mut editor, "\x01");
    for _ in 0..6 {
        send(&mut editor, "\x1b[C");
    }
    send(&mut editor, "\x15");
    assert_eq!(editor.get_text(), "world");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello world");
}

#[test]
fn undoes_yank() {
    let (mut editor, _) = typed("hello ");
    send(&mut editor, "\x17");
    send(&mut editor, "\x19");
    assert_eq!(editor.get_text(), "hello ");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "");
}

#[test]
fn undoes_single_line_paste_atomically() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    send(&mut editor, "\x01");
    for _ in 0..5 {
        send(&mut editor, "\x1b[C");
    }
    send(&mut editor, "\x1b[200~beep boop\x1b[201~");
    assert_eq!(editor.get_text(), "hellobeep boop world");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello world");
    send(&mut editor, "|");
    assert_eq!(editor.get_text(), "hello| world");
}

#[test]
fn decodes_csi_u_ctrl_letter_sequences_inside_bracketed_paste() {
    let (mut editor, _) = editor();
    send(&mut editor, "\x1b[200~line1\x1b[106;5uline2\x1b[106;5uline3\x1b[201~");
    assert_eq!(editor.get_text(), "line1\nline2\nline3");
}

#[test]
fn undoes_multiline_paste_atomically() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    send(&mut editor, "\x01");
    for _ in 0..5 {
        send(&mut editor, "\x1b[C");
    }
    send(&mut editor, "\x1b[200~line1\nline2\nline3\x1b[201~");
    assert_eq!(editor.get_text(), "helloline1\nline2\nline3 world");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello world");
    send(&mut editor, "|");
    assert_eq!(editor.get_text(), "hello| world");
}

#[test]
fn undoes_insert_text_at_cursor_atomically() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    send(&mut editor, "\x01");
    for _ in 0..5 {
        send(&mut editor, "\x1b[C");
    }
    editor.insert_text_at_cursor("/tmp/image.png");
    assert_eq!(editor.get_text(), "hello/tmp/image.png world");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello world");
    send(&mut editor, "|");
    assert_eq!(editor.get_text(), "hello| world");
}

#[test]
fn insert_text_at_cursor_handles_multiline_text() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    send(&mut editor, "\x01");
    for _ in 0..5 {
        send(&mut editor, "\x1b[C");
    }
    editor.insert_text_at_cursor("line1\nline2\nline3");
    assert_eq!(editor.get_text(), "helloline1\nline2\nline3 world");
    assert_eq!(cursor(&editor), (2, 5));
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello world");
}

#[test]
fn insert_text_at_cursor_normalizes_crlf_and_cr_line_endings() {
    let (mut editor, _) = editor();
    editor.set_text("");
    editor.insert_text_at_cursor("a\r\nb\r\nc");
    assert_eq!(editor.get_text(), "a\nb\nc");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "");
    editor.insert_text_at_cursor("x\ry\rz");
    assert_eq!(editor.get_text(), "x\ny\nz");
}

#[test]
fn undoes_set_text_to_empty_string() {
    let (mut editor, _) = typed("hello world");
    editor.set_text("");
    assert_eq!(editor.get_text(), "");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello world");
}

#[test]
fn clears_undo_stack_on_submit() {
    let (mut editor, _) = typed("hello");
    let submitted = std::rc::Rc::new(std::cell::RefCell::new(JsString::default()));
    let value = std::rc::Rc::clone(&submitted);
    editor.on_submit = Some(std::rc::Rc::new(move |text| {
        *value.borrow_mut() = text.clone();
    }));
    send(&mut editor, "\r");
    assert_eq!(*submitted.borrow(), "hello");
    assert_eq!(editor.get_text(), "");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "");
}

#[test]
fn exits_history_browsing_mode_on_undo() {
    let (mut editor, _) = typed("world");
    editor.add_to_history("hello");
    send(&mut editor, "\x17");
    assert_eq!(editor.get_text(), "");
    send(&mut editor, "\x1b[A");
    assert_eq!(editor.get_text(), "hello");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "world");
}

#[test]
fn undo_restores_to_pre_history_state_even_after_multiple_history_navigations() {
    let (mut editor, _) = typed("current");
    editor.add_to_history("first");
    editor.add_to_history("second");
    editor.add_to_history("third");
    send(&mut editor, "\x17");
    assert_eq!(editor.get_text(), "");
    send(&mut editor, "\x1b[A");
    assert_eq!(editor.get_text(), "third");
    send(&mut editor, "\x1b[A");
    assert_eq!(editor.get_text(), "second");
    send(&mut editor, "\x1b[A");
    assert_eq!(editor.get_text(), "first");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "current");
}

#[test]
fn cursor_movement_starts_new_undo_unit() {
    let (mut editor, _) = typed("hello world");
    for _ in 0..5 {
        send(&mut editor, "\x1b[D");
    }
    send(&mut editor, "l");
    send(&mut editor, "o");
    send(&mut editor, "l");
    assert_eq!(editor.get_text(), "hello lolworld");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello world");
    send(&mut editor, "|");
    assert_eq!(editor.get_text(), "hello |world");
}

#[test]
fn no_op_delete_operations_do_not_push_undo_snapshots() {
    let (mut editor, _) = typed("hello");
    send(&mut editor, "\x17");
    assert_eq!(editor.get_text(), "");
    send(&mut editor, "\x17");
    send(&mut editor, "\x17");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "hello");
}

#[test]
fn jumps_forward_to_first_occurrence_of_character_on_same_line() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    send(&mut editor, "\x01");
    send(&mut editor, "\x1d");
    send(&mut editor, "o");
    assert_eq!(cursor(&editor), (0, 4));
}

#[test]
fn jumps_forward_to_next_occurrence_after_cursor() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    send(&mut editor, "\x01");
    for _ in 0..4 {
        send(&mut editor, "\x1b[C");
    }
    send(&mut editor, "\x1d");
    send(&mut editor, "o");
    assert_eq!(cursor(&editor), (0, 7));
}

#[test]
fn jumps_forward_across_multiple_lines() {
    let (mut editor, _) = editor();
    editor.set_text("abc\ndef\nghi");
    send(&mut editor, "\x1b[A");
    send(&mut editor, "\x1b[A");
    send(&mut editor, "\x01");
    send(&mut editor, "\x1d");
    send(&mut editor, "g");
    assert_eq!(cursor(&editor), (2, 0));
}

#[test]
fn jumps_backward_to_first_occurrence_before_cursor_on_same_line() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    assert_eq!(cursor(&editor), (0, 11));
    send(&mut editor, "\x1b\x1d");
    send(&mut editor, "o");
    assert_eq!(cursor(&editor), (0, 7));
}

#[test]
fn jumps_backward_across_multiple_lines() {
    let (mut editor, _) = editor();
    editor.set_text("abc\ndef\nghi");
    assert_eq!(cursor(&editor), (2, 3));
    send(&mut editor, "\x1b\x1d");
    send(&mut editor, "a");
    assert_eq!(cursor(&editor), (0, 0));
}

#[test]
fn does_nothing_when_character_is_not_found_forward() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    send(&mut editor, "\x01");
    send(&mut editor, "\x1d");
    send(&mut editor, "z");
    assert_eq!(cursor(&editor), (0, 0));
}

#[test]
fn does_nothing_when_character_is_not_found_backward() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    assert_eq!(cursor(&editor), (0, 11));
    send(&mut editor, "\x1b\x1d");
    send(&mut editor, "z");
    assert_eq!(cursor(&editor), (0, 11));
}

#[test]
fn jump_is_case_sensitive() {
    let (mut editor, _) = editor();
    editor.set_text("Hello World");
    send(&mut editor, "\x01");
    send(&mut editor, "\x1d");
    send(&mut editor, "h");
    assert_eq!(cursor(&editor), (0, 0));
    send(&mut editor, "\x1d");
    send(&mut editor, "W");
    assert_eq!(cursor(&editor), (0, 6));
}

#[test]
fn cancels_jump_mode_when_ctrl_bracket_is_pressed_again() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    send(&mut editor, "\x01");
    send(&mut editor, "\x1d");
    send(&mut editor, "\x1d");
    send(&mut editor, "o");
    assert_eq!(editor.get_text(), "ohello world");
}

#[test]
fn cancels_jump_mode_on_escape_and_processes_the_escape() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    send(&mut editor, "\x01");
    send(&mut editor, "\x1d");
    send(&mut editor, "\x1b");
    assert_eq!(cursor(&editor), (0, 0));
    send(&mut editor, "o");
    assert_eq!(editor.get_text(), "ohello world");
}

#[test]
fn cancels_backward_jump_mode_when_ctrl_alt_bracket_is_pressed_again() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    assert_eq!(cursor(&editor), (0, 11));
    send(&mut editor, "\x1b\x1d");
    send(&mut editor, "\x1b\x1d");
    send(&mut editor, "o");
    assert_eq!(editor.get_text(), "hello worldo");
}

#[test]
fn jump_searches_for_special_characters() {
    let (mut editor, _) = editor();
    editor.set_text("foo(bar) = baz;");
    send(&mut editor, "\x01");
    send(&mut editor, "\x1d");
    send(&mut editor, "(");
    assert_eq!(cursor(&editor), (0, 3));
    send(&mut editor, "\x1d");
    send(&mut editor, "=");
    assert_eq!(cursor(&editor), (0, 9));
}

#[test]
fn jump_handles_empty_text_gracefully() {
    let (mut editor, _) = editor();
    editor.set_text("");
    send(&mut editor, "\x1d");
    send(&mut editor, "x");
    assert_eq!(cursor(&editor), (0, 0));
}

#[test]
fn jump_resets_last_action() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    send(&mut editor, "\x01");
    send(&mut editor, "x");
    assert_eq!(editor.get_text(), "xhello world");
    send(&mut editor, "\x1d");
    send(&mut editor, "o");
    send(&mut editor, "Y");
    assert_eq!(editor.get_text(), "xhellYo world");
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "xhello world");
}

#[test]
fn focusable_trait_tracks_focus() {
    let (mut editor, _) = editor();
    assert!(!editor.focused());
    editor.set_focused(true);
    assert!(editor.focused());
}

#[test]
fn cursor_stays_out_of_regional_indicators_joined_by_edits() {
    for (text, keys) in [
        ("🇺x🇸", vec!["\x01", "\x1b[C", "\x1b[3~"]),
        ("🇺x🇸", vec!["\x05", "\x1b[D", "\x7f"]),
        ("🇺\n🇸", vec!["\x1b[A", "\x05", "\x1b[3~"]),
        ("🇺\n🇸", vec!["\x1b[A", "\x05", "\x0b"]),
        ("🇺\n🇸", vec!["\x1b[A", "\x05", "\x1bd"]),
    ] {
        let (mut editor, _) = editor();
        editor.set_text(text);
        for key in keys {
            send(&mut editor, key);
        }
        send(&mut editor, "a");
        assert_eq!(editor.get_text(), "a🇺🇸", "{text:?}");
    }
}

#[test]
fn typed_regional_indicator_joins_the_following_grapheme_at_its_start() {
    let (mut editor, _) = editor();
    editor.set_text("🇸");
    send(&mut editor, "\x01");
    send(&mut editor, "🇺");
    send(&mut editor, "a");
    assert_eq!(editor.get_text(), "a🇺🇸");
}

#[test]
fn backward_character_jump_skips_the_character_at_line_start() {
    let (mut editor, _) = editor();
    editor.set_text("ax\nax");
    send(&mut editor, "\x01");
    assert_eq!(cursor(&editor), (1, 0));
    send(&mut editor, "\x1b\x1d");
    send(&mut editor, "a");
    assert_eq!(cursor(&editor), (0, 0));
}

#[test]
fn backspace_cancels_jump_mode_and_deletes_before_the_cursor() {
    let (mut editor, _) = editor();
    editor.set_text("hello world");
    send(&mut editor, "\x1d");
    send(&mut editor, "\x7f");
    assert_eq!(editor.get_text(), "hello worl");
    send(&mut editor, "o");
    assert_eq!(editor.get_text(), "hello worlo");
}

#[test]
fn yank_pop_replaces_a_yank_that_joined_the_next_regional_indicator() {
    let (mut editor, _) = editor();
    for key in ["z", "\x15", "🇺", "\x15", "🇸", "\x01"] {
        send(&mut editor, key);
    }
    send(&mut editor, "\x19");
    assert_eq!(editor.get_text(), "🇺🇸");
    send(&mut editor, "\x1by");
    assert_eq!(editor.get_text(), "z🇸");
}

#[test]
fn custom_theme_border_color_is_used() {
    let (host, _) = editor_host::fake_host(24);
    let mut theme = EditorTheme::plain();
    theme.border_color = std::rc::Rc::new(|text| JsString::from("\x1b[35m") + text + "\x1b[39m");
    let mut editor =
        pi_tui::components::editor::Editor::new(host, theme, pi_tui::components::editor::EditorOptions::default());
    let lines = editor.render(10);
    assert!(lines[0].starts_with("\x1b[35m─\x1b[39m"));
}
