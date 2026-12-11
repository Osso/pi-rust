//! TUI kitty image placement, resize, shrink, and redraw logs.

use super::*;

#[test]
fn clears_reserved_kitty_image_rows_before_drawing_appended_placements() {
    with_kitty_caps(|| {
        let (terminal, handle) = concrete(40, 10);
        let tui = TUI::new(handle);
        let (child, state) = test_component(&["before"]);
        tui.add_child(child);
        tui.start().unwrap();
        wait(&tui, &terminal);
        terminal.borrow_mut().clear_writes();

        let image = kitty(2, 2, None);
        set_lines_owned(
            &state,
            vec![JsString::from("before"), image.clone(), JsString::default()],
        );
        tui.request_render(false);
        wait(&tui, &terminal);

        let writes = terminal.borrow().writes();
        assert!(
            writes.contains(&(JsString::from("\x1b[2K\r\n\x1b[2K\x1b[1A") + &image + "\x1b[1B")),
            "reserved rows should be cleared before the image placement is drawn: {writes:?}"
        );
        assert!(
            !writes.contains(&(image.clone() + "\r\n\x1b[2K")),
            "reserved row clears must not run after the image placement is drawn"
        );

        terminal.borrow_mut().clear_writes();
        terminal.borrow_mut().resize(40, 10);
        wait(&tui, &terminal);
        let resize_writes = terminal.borrow().writes();
        assert!(
            resize_writes.contains(&(JsString::from("\x1b[2K\r\n\x1b[2K\x1b[1A") + &image + "\x1b[1B")),
            "same-size viewport repaint must clear every reserved image row before drawing: {resize_writes:?}"
        );
        assert!(!resize_writes.contains("\x1b[2J"));
        tui.stop().unwrap();
    });
}

#[test]
fn falls_back_to_full_redraw_when_kitty_image_is_taller_than_the_screen() {
    with_kitty_caps(|| {
        let (terminal, handle) = concrete(40, 2);
        let tui = TUI::new(handle);
        let (child, state) = test_component(&["before"]);
        tui.add_child(child);
        tui.start().unwrap();
        wait(&tui, &terminal);
        let redraws_before = tui.full_redraws();
        terminal.borrow_mut().clear_writes();

        let image = kitty(3, 3, None);
        set_lines_owned(
            &state,
            vec![
                JsString::from("before"),
                image,
                JsString::default(),
                JsString::default(),
                JsString::from("after"),
            ],
        );
        tui.request_render(false);
        wait(&tui, &terminal);

        assert!(tui.full_redraws() > redraws_before);
        assert!(terminal.borrow().writes().contains("\x1b[2J"));
        tui.stop().unwrap();
    });
}

#[test]
fn appended_kitty_image_scrolls_without_a_full_redraw() {
    with_kitty_caps(|| {
        let (terminal, handle) = concrete(40, 5);
        let tui = TUI::new(handle);
        let (child, state) = test_component(&["l0", "l1", "l2", "l3", "l4"]);
        tui.add_child(child);
        tui.start().unwrap();
        wait(&tui, &terminal);
        let redraws_before = tui.full_redraws();
        terminal.borrow_mut().clear_writes();

        let image = kitty(3, 3, None);
        set_lines_owned(
            &state,
            vec![
                JsString::from("l0"),
                JsString::from("l1"),
                JsString::from("l2"),
                JsString::from("l3"),
                JsString::from("l4"),
                image.clone(),
                JsString::default(),
                JsString::default(),
                JsString::from("after"),
            ],
        );
        tui.request_render(false);
        wait(&tui, &terminal);

        let writes = terminal.borrow().writes();
        assert_eq!(tui.full_redraws(), redraws_before);
        assert!(!writes.contains("\x1b[2J"));
        assert!(!writes.contains("\x1b[3J"));
        assert!(writes.contains(&(JsString::from("\x1b[2K\r\n\x1b[2K\r\n\x1b[2K\x1b[2A") + &image + "\x1b[2B")));
        let viewport = terminal.borrow().viewport();
        assert_eq!(viewport.first().map(String::as_str), Some("l4"));
        assert_eq!(viewport.last().map(String::as_str), Some("after"));

        set_lines_owned(
            &state,
            vec![
                JsString::from("l0"),
                JsString::from("l1"),
                JsString::from("l2"),
                JsString::from("l3"),
                JsString::from("l4"),
                image,
                JsString::default(),
                JsString::default(),
                JsString::from("after"),
                JsString::from("more"),
            ],
        );
        tui.request_render(false);
        wait(&tui, &terminal);
        assert_eq!(tui.full_redraws(), redraws_before);
        assert_eq!(terminal.borrow().viewport().last().map(String::as_str), Some("more"));
        tui.stop().unwrap();
    });
}

#[test]
fn reserves_kitty_image_rows_before_drawing_during_full_redraw_fallbacks() {
    with_kitty_caps(|| {
        let (terminal, handle) = concrete(40, 5);
        let tui = TUI::new(handle);
        let (child, state) = test_component(&["l0", "l1", "l2", "l3", "l4"]);
        tui.add_child(child);
        tui.start().unwrap();
        wait(&tui, &terminal);
        let redraws_before = tui.full_redraws();
        terminal.borrow_mut().clear_writes();

        let image = kitty(3, 3, None);
        set_lines_owned(
            &state,
            vec![
                JsString::from("l0"),
                JsString::from("l1"),
                JsString::from("l2"),
                JsString::from("l3"),
                JsString::from("l4"),
                image.clone(),
                JsString::default(),
                JsString::default(),
                JsString::from("after"),
            ],
        );
        tui.request_render(true);
        wait(&tui, &terminal);

        let writes = terminal.borrow().writes();
        assert!(tui.full_redraws() > redraws_before);
        assert!(
            writes.contains(&(JsString::from("\r\n\r\n\x1b[2A") + &image + "\x1b[2B")),
            "full redraw should reserve visible image rows: {writes:?}"
        );
        assert!(!writes.contains(&(image + "\r\n\x1b[0m")));
        tui.stop().unwrap();
    });
}

#[test]
fn does_not_use_cursor_up_placement_for_kitty_images_taller_than_the_viewport() {
    with_kitty_caps(|| {
        let (terminal, handle) = concrete(40, 5);
        let tui = TUI::new(handle);
        let (child, state) = test_component(&["before"]);
        tui.add_child(child);
        tui.start().unwrap();
        wait(&tui, &terminal);
        terminal.borrow_mut().clear_writes();

        let image = kitty(6, 6, None);
        let mut lines = vec![JsString::from("before"), image.clone()];
        lines.extend(std::iter::repeat_n(JsString::default(), 5));
        lines.push(JsString::from("after"));
        set_lines_owned(&state, lines);
        tui.request_render(true);
        wait(&tui, &terminal);

        let writes = terminal.borrow().writes();
        assert!(writes.contains(&image));
        assert!(!writes.contains(&(JsString::from("\x1b[5A") + &image)));
        tui.stop().unwrap();
    });
}

#[test]
fn deletes_changed_image_ids_before_drawing_moved_placements() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (child, state) = test_component(&["top"]);
    tui.add_child(child);
    let old_image = kitty(2, 2, Some(42));
    set_lines_owned(&state, vec![JsString::from("top"), old_image]);
    tui.start().unwrap();
    wait(&tui, &terminal);
    terminal.borrow_mut().clear_writes();

    let new_image = kitty(2, 1, Some(42));
    set_lines_owned(&state, vec![new_image.clone(), JsString::default()]);
    tui.request_render(false);
    wait(&tui, &terminal);

    let writes = terminal.borrow().writes();
    let delete = delete_kitty_image(42);
    let delete_index = writes.find(&delete).expect("old image should be deleted");
    let draw_index = writes.find(&new_image).expect("new image should be drawn");
    assert!(delete_index < draw_index);
    tui.stop().unwrap();
}

#[test]
fn redraws_image_lines_when_an_earlier_reserved_image_row_changes() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (child, state) = test_component(&[""]);
    tui.add_child(child);
    let image = kitty(2, 2, Some(88));
    set_lines_owned(&state, vec![JsString::default(), image.clone()]);
    tui.start().unwrap();
    wait(&tui, &terminal);
    terminal.borrow_mut().clear_writes();

    set_lines_owned(&state, vec![JsString::from("covered"), image.clone()]);
    tui.request_render(false);
    wait(&tui, &terminal);

    let writes = terminal.borrow().writes();
    let delete = delete_kitty_image(88);
    let delete_index = writes.find(&delete).expect("image should be deleted");
    let draw_index = writes.find(&image).expect("image should be redrawn");
    assert!(delete_index < draw_index);
    assert!(!writes.contains("\x1b[2J"));
    tui.stop().unwrap();
}

#[test]
fn deletes_previously_rendered_image_ids_during_full_redraws() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (child, state) = test_component(&[]);
    tui.add_child(child);
    set_lines_owned(&state, vec![kitty(2, 2, Some(77))]);
    tui.start().unwrap();
    wait(&tui, &terminal);
    terminal.borrow_mut().clear_writes();

    set_lines(&state, &["plain text"]);
    tui.request_render(true);
    wait(&tui, &terminal);

    let writes = terminal.borrow().writes();
    let delete = delete_kitty_image(77);
    let delete_index = writes.find(&delete).expect("previous image should be deleted");
    let clear_index = writes.find("\x1b[2J").expect("screen should be cleared");
    assert!(delete_index < clear_index);
    tui.stop().unwrap();
}

#[test]
fn triggers_full_render_when_terminal_height_changes() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    tui.set_termux_session(false);
    let (child, _state) = test_component(&["Line 0", "Line 1", "Line 2"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let initial_redraws = tui.full_redraws();

    terminal.borrow_mut().resize(40, 15);
    wait(&tui, &terminal);

    assert!(tui.full_redraws() > initial_redraws);
    assert!(terminal.borrow().viewport()[0].contains("Line 0"));
    tui.stop().unwrap();
}

#[test]
fn skips_full_rerender_on_height_changes_in_termux() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    tui.set_termux_session(true);
    let lines: Vec<String> = (0..20).map(|index| format!("Line {index}")).collect();
    let (child, state) = test_component(&[]);
    set_lines_owned(&state, lines);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);
    terminal.borrow_mut().clear_writes();
    let initial_redraws = tui.full_redraws();

    for height in [15, 8, 14, 11] {
        terminal.borrow_mut().resize(40, height);
        wait(&tui, &terminal);
    }
    assert_eq!(tui.full_redraws(), initial_redraws);
    let writes = terminal.borrow().writes();
    assert!(!writes.contains("\x1b[2J"));
    assert!(!writes.contains("\x1b[3J"));
    assert!(
        terminal.borrow().viewport().join("\n").contains("Line 19"),
        "latest content remains visible: {:?}",
        terminal.borrow().viewport()
    );
    tui.stop().unwrap();
}

#[test]
fn draws_kitty_image_when_empty_termux_frame_grows() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    tui.set_termux_session(true);
    tui.start().unwrap();
    wait(&tui, &terminal);
    terminal.borrow_mut().clear_writes();

    let image = kitty(2, 2, Some(42));
    let (child, state) = test_component(&[]);
    set_lines_owned(&state, vec![image.clone(), JsString::default()]);
    tui.add_child(child);
    terminal.borrow_mut().resize(40, 12);
    wait(&tui, &terminal);

    let writes = terminal.borrow().writes();
    let placement = JsString::from("\x1b[2K\r\n\x1b[2K\x1b[1A") + &image + "\x1b[1B";
    assert!(
        writes.contains(&placement),
        "expected two-row Kitty placement: {writes:?}"
    );
    assert!(!writes.contains("\x1b_Ga=d,"), "no old image to delete: {writes:?}");
    assert!(
        !writes.contains("\x1b[2J"),
        "Termux height change cleared the screen: {writes:?}"
    );
    tui.stop().unwrap();
}

#[test]
fn triggers_full_render_when_terminal_width_changes() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (child, _state) = test_component(&["Line 0", "Line 1", "Line 2"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let initial_redraws = tui.full_redraws();

    terminal.borrow_mut().resize(60, 10);
    wait(&tui, &terminal);

    assert!(tui.full_redraws() > initial_redraws);
    tui.stop().unwrap();
}

#[test]
fn clears_empty_rows_when_content_shrinks_significantly() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    tui.set_clear_on_shrink(true);
    let (child, state) = test_component(&["Line 0", "Line 1", "Line 2", "Line 3", "Line 4", "Line 5"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let initial_redraws = tui.full_redraws();

    set_lines(&state, &["Line 0", "Line 1"]);
    tui.request_render(false);
    wait(&tui, &terminal);

    assert!(tui.full_redraws() > initial_redraws);
    let viewport = terminal.borrow().viewport();
    assert_eq!(viewport[0], "Line 0");
    assert_eq!(viewport[1], "Line 1");
    assert_eq!(viewport[2].trim(), "");
    assert_eq!(viewport[3].trim(), "");
    tui.stop().unwrap();
}

#[test]
fn handles_shrink_to_single_line_and_empty() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    tui.set_clear_on_shrink(true);
    let (child, state) = test_component(&["Line 0", "Line 1", "Line 2", "Line 3"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);

    set_lines(&state, &["Only line"]);
    tui.request_render(false);
    wait(&tui, &terminal);
    let viewport = terminal.borrow().viewport();
    assert_eq!(viewport[0], "Only line");
    assert_eq!(viewport[1].trim(), "");

    set_lines(&state, &[]);
    tui.request_render(false);
    wait(&tui, &terminal);
    let viewport = terminal.borrow().viewport();
    assert_eq!(viewport[0].trim(), "");
    assert_eq!(viewport[1].trim(), "");
    tui.stop().unwrap();
}

#[test]
fn tracks_cursor_when_content_shrinks_with_unchanged_remaining_lines() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (child, state) = test_component(&["Line 0", "Line 1", "Line 2", "Line 3", "Line 4"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);

    set_lines(&state, &["Line 0", "Line 1", "Line 2"]);
    tui.request_render(false);
    wait(&tui, &terminal);

    set_lines(&state, &["Line 0", "CHANGED", "Line 2"]);
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(terminal.borrow().viewport()[1], "CHANGED");
    tui.stop().unwrap();
}

#[test]
fn appends_after_a_shrink_without_another_full_redraw() {
    let (terminal, handle) = concrete(20, 5);
    let tui = TUI::new(handle);
    let (child, state) = test_component(&[]);
    set_lines_owned(&state, (0..8).map(|index| format!("Line {index}")).collect());
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let initial_redraws = tui.full_redraws();

    set_lines(&state, &["Line 0", "Line 1"]);
    tui.request_render(false);
    wait(&tui, &terminal);
    assert_eq!(tui.full_redraws(), initial_redraws);
    let redraws_after_shrink = tui.full_redraws();

    set_lines(&state, &["Line 0", "Line 1", "Line 2"]);
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(tui.full_redraws(), redraws_after_shrink);
    assert_eq!(terminal.borrow().viewport(), vec!["Line 0", "Line 1", "Line 2", "", ""]);
    tui.stop().unwrap();
}

#[test]
fn clears_stale_content_when_max_lines_rendered_was_inflated() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (chat, chat_state) = test_component(&[]);
    let (editor, editor_state) = test_component(&[]);
    tui.add_child(chat);
    tui.add_child(editor);

    let long_chat: Vec<String> = (0..15).map(|index| format!("Chat {index}")).collect();
    let short_chat: Vec<String> = (0..12).map(|index| format!("Chat {index}")).collect();
    let editor_lines = ["Editor 0", "Editor 1", "Editor 2"];
    let selector_lines: Vec<String> = (0..8).map(|index| format!("Selector {index}")).collect();

    set_lines_owned(&chat_state, long_chat);
    set_lines(&editor_state, &editor_lines);
    tui.start().unwrap();
    wait(&tui, &terminal);

    set_lines_owned(&editor_state, selector_lines);
    tui.request_render(false);
    wait(&tui, &terminal);

    set_lines(&editor_state, &editor_lines);
    tui.request_render(false);
    wait(&tui, &terminal);

    let redraws_before_switch = tui.full_redraws();
    set_lines_owned(&chat_state, short_chat);
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(tui.full_redraws(), redraws_before_switch);
    assert_eq!(
        terminal.borrow().viewport(),
        vec![
            "Chat 5", "Chat 6", "Chat 7", "Chat 8", "Chat 9", "Chat 10", "Chat 11", "Editor 0", "Editor 1", "Editor 2"
        ]
    );
    tui.stop().unwrap();
}

#[test]
fn writes_redraw_logs_to_the_provided_directory() {
    let log_dir = std::env::temp_dir().join(format!(
        "pi-tui-log-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&log_dir).unwrap();
    {
        let (terminal, handle) = concrete(40, 10);
        let tui = TUI::with_options(handle, None, Some(log_dir.clone()));
        tui.set_debug_redraw(true);
        let (child, _state) = test_component(&["test"]);
        tui.add_child(child);
        tui.start().unwrap();
        wait(&tui, &terminal);
        tui.stop().unwrap();
    }
    let contents = std::fs::read_to_string(log_dir.join("pi-debug.log")).unwrap();
    assert!(contents.contains("fullRender: first render"));
    let stamp = contents.trim_start_matches('[').split(']').next().expect("timestamp");
    assert!(
        stamp.len() == 24 && stamp.ends_with('Z') && stamp.as_bytes()[10] == b'T',
        "expected new Date().toISOString(): {contents}"
    );
    let _ = std::fs::remove_dir_all(log_dir);
}

#[test]
fn crash_logs_use_iso_timestamps() {
    let log_dir = std::env::temp_dir().join(format!(
        "pi-tui-crash-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&log_dir).unwrap();
    let (terminal, handle) = concrete(10, 5);
    let tui = TUI::with_options(handle, None, Some(log_dir.clone()));
    let (child, state) = test_component(&["short"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);
    state.borrow_mut().set_lines(&["this line is wider than ten cells"]);
    tui.request_render(false);
    let error = tui.flush_pending().unwrap_err();
    assert_eq!(error.name, "Error");
    assert!(
        error
            .message
            .starts_with("Rendered line 0 exceeds terminal width (33 > 10).")
    );
    let contents = std::fs::read_to_string(log_dir.join("pi-crash.log")).unwrap();
    let stamp = contents
        .strip_prefix("Crash at ")
        .and_then(|rest| rest.split('\n').next())
        .expect("crash timestamp");
    assert!(
        stamp.len() == 24 && stamp.ends_with('Z') && stamp.as_bytes()[10] == b'T',
        "expected new Date().toISOString(): {contents}"
    );
    let _ = std::fs::remove_dir_all(log_dir);
}
