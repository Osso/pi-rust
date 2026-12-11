//! TUI differential line rendering and viewport repaint.

use super::*;

#[test]
fn first_render_writes_all_lines() {
    let (terminal, handle) = concrete(20, 5);
    let tui = TUI::new(handle);
    let (child, _state) = test_component(&["one", "two"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);

    assert_eq!(terminal.borrow().viewport(), vec!["one", "two", "", "", ""]);
    tui.stop().unwrap();
}

#[test]
fn changing_middle_line_redraws_only_that_line() {
    let (terminal, handle) = concrete(20, 5);
    let tui = TuiRenderer::new(handle);
    let (child, state) = test_component(&["Header", "Working...", "Footer"]);
    tui.add_child(child.clone());
    tui.start().unwrap();
    wait(&tui, &terminal);
    terminal.borrow_mut().clear_writes();

    set_lines(&state, &["Header", "Working |", "Footer"]);
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(
        terminal.borrow().viewport(),
        vec!["Header", "Working |", "Footer", "", ""]
    );
    let writes = terminal.borrow().writes();
    assert!(writes.starts_with("\x1b[?2026h"));
    assert!(writes.contains("Working |"));
    assert!(!writes.contains("Header"));
    tui.stop().unwrap();
}

#[test]
fn spinner_frames_update_only_the_middle_line() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (child, state) = test_component(&["Header", "Working...", "Footer"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);

    for frame in ["|", "/", "-", "\\"] {
        set_lines(&state, &["Header", &format!("Working {frame}"), "Footer"]);
        tui.request_render(false);
        wait(&tui, &terminal);
        let viewport = terminal.borrow().viewport();
        assert_eq!(viewport[0], "Header");
        assert_eq!(viewport[1], format!("Working {frame}"));
        assert_eq!(viewport[2], "Footer");
    }
    tui.stop().unwrap();
}

#[test]
fn resets_styles_after_each_rendered_line() {
    let (terminal, handle) = concrete(20, 6);
    let tui = TUI::new(handle);
    let (child, _state) = test_component(&["\x1b[3mItalic", "Plain"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);

    assert!(!terminal.borrow().cell_italic(1, 0));
    tui.stop().unwrap();
}

#[test]
fn strips_stale_cursor_markers_from_rendered_lines() {
    let (terminal, handle) = concrete(20, 5);
    terminal.borrow_mut().set_capture_cursor_writes(true);
    let tui = TUI::new(handle);
    let first = format!("first{}", pi_tui::tui::CURSOR_MARKER);
    let second = format!("second{}", pi_tui::tui::CURSOR_MARKER);
    let (child, _state) = test_component(&[&first, &second]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);

    let writes = terminal.borrow().writes();
    assert!(writes.find(pi_tui::tui::CURSOR_MARKER).is_none());
    tui.stop().unwrap();
}

#[test]
fn renders_first_line_change_and_keeps_rest() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (child, state) = test_component(&["Line 0", "Line 1", "Line 2", "Line 3"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);

    set_lines(&state, &["CHANGED", "Line 1", "Line 2", "Line 3"]);
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(
        &terminal.borrow().viewport()[..4],
        ["CHANGED", "Line 1", "Line 2", "Line 3"]
    );
    tui.stop().unwrap();
}

#[test]
fn renders_last_line_change_and_keeps_rest() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (child, state) = test_component(&["Line 0", "Line 1", "Line 2", "Line 3"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);

    set_lines(&state, &["Line 0", "Line 1", "Line 2", "CHANGED"]);
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(
        &terminal.borrow().viewport()[..4],
        ["Line 0", "Line 1", "Line 2", "CHANGED"]
    );
    tui.stop().unwrap();
}

#[test]
fn renders_non_adjacent_line_changes() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (child, state) = test_component(&["Line 0", "Line 1", "Line 2", "Line 3", "Line 4"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);

    set_lines(&state, &["Line 0", "CHANGED 1", "Line 2", "CHANGED 3", "Line 4"]);
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(
        &terminal.borrow().viewport()[..5],
        ["Line 0", "CHANGED 1", "Line 2", "CHANGED 3", "Line 4"]
    );
    tui.stop().unwrap();
}

#[test]
fn handles_transition_to_empty_and_back() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (child, state) = test_component(&["Line 0", "Line 1", "Line 2"]);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);
    assert_eq!(terminal.borrow().viewport()[0], "Line 0");

    set_lines(&state, &[]);
    tui.request_render(false);
    wait(&tui, &terminal);

    set_lines(&state, &["New Line 0", "New Line 1"]);
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(&terminal.borrow().viewport()[..2], ["New Line 0", "New Line 1"]);
    tui.stop().unwrap();
}

#[test]
fn repaints_only_the_viewport_when_deleted_lines_move_it_upward() {
    let (terminal, handle) = concrete(20, 5);
    let tui = TUI::new(handle);
    let initial: Vec<String> = (0..12).map(|index| format!("Line {index}")).collect();
    let (child, state) = test_component(&[]);
    set_lines_owned(&state, initial);
    tui.add_child(child);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let initial_redraws = tui.full_redraws();

    set_lines_owned(&state, (0..7).map(|index| format!("Line {index}")).collect());
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(tui.full_redraws(), initial_redraws);
    assert_eq!(
        terminal.borrow().viewport(),
        vec!["Line 2", "Line 3", "Line 4", "Line 5", "Line 6"]
    );
    tui.stop().unwrap();
}

#[test]
fn renders_keyboard_input_without_waiting_for_a_throttled_frame() {
    let (terminal, handle) = concrete(40, 10);
    let tui = TUI::new(handle);
    let (child, state) = test_component(&["initial"]);
    tui.add_child(child.clone());
    tui.set_focus(Some(child));
    tui.start().unwrap();
    tui.render_now(false).unwrap();
    let renders_before = render_count(&state);

    state.borrow_mut().on_input = Some(Rc::new({
        let state = Rc::clone(&state);
        move |data: &JsString| {
            state.borrow_mut().lines = vec![data.clone()];
        }
    }));
    tui.request_render(false);
    terminal.borrow_mut().send_input("first");
    terminal.borrow_mut().send_input("second");
    terminal.borrow_mut().send_input("typed");
    tui.flush_pending().unwrap();

    assert_eq!(render_count(&state), renders_before + 1);
    assert_eq!(state.borrow().lines, vec!["typed".to_string()]);
    tui.stop().unwrap();
}

#[test]
fn renders_chat_growth_before_the_editor_without_clearing_scrollback() {
    let (terminal, handle) = concrete(20, 5);
    let tui = TUI::new(handle);
    let (chat, chat_state) = test_component(&["history 0", "history 1", "history 2", "history 3"]);
    let (editor, _editor_state) = test_component(&["editor", "footer"]);
    tui.add_child(chat);
    tui.add_child(editor);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let initial_redraws = tui.full_redraws();
    terminal.borrow_mut().clear_writes();

    let mut lines = chat_state.borrow().lines.clone();
    lines.push("incoming update".into());
    chat_state.borrow_mut().lines = lines;
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(tui.full_redraws(), initial_redraws);
    let writes = terminal.borrow().writes();
    assert!(!writes.contains("\x1b[2J"));
    assert!(!writes.contains("\x1b[3J"));
    assert_eq!(
        terminal.borrow().viewport(),
        vec!["history 2", "history 3", "incoming update", "editor", "footer"]
    );
    assert_eq!(&terminal.borrow().scroll_buffer()[..2], ["history 0", "history 1"]);
    tui.stop().unwrap();
}

#[test]
fn keeps_rows_once_in_scrollback_when_rows_are_inserted_above_viewport() {
    let (terminal, handle) = concrete(20, 5);
    let tui = TUI::new(handle);
    let (heading, heading_state) = test_component(&["| table pending |"]);
    let (body, body_state) = test_component(&[]);
    let body_lines: Vec<String> = (0..12).map(|index| format!("line {index}")).collect();

    set_lines_owned(&body_state, body_lines.clone());
    tui.add_child(heading);
    tui.add_child(body);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let initial_redraws = tui.full_redraws();

    for (extra_rows, label) in [
        (3, "| table |"),
        (0, "| table |"),
        (3, "| table |"),
        (3, "| table complete |"),
    ] {
        let mut heading_lines = vec![label.to_string()];
        heading_lines.extend((0..extra_rows).map(|index| format!("| wrapped row {index} |")));
        set_lines_owned(&heading_state, heading_lines);
        terminal.borrow_mut().clear_writes();
        tui.request_render(false);
        wait(&tui, &terminal);

        assert_eq!(tui.full_redraws(), initial_redraws);
        let writes = terminal.borrow().writes();
        assert!(!writes.contains("\x1b[2J"));
        assert!(!writes.contains("\x1b[3J"));
        let body_rows: Vec<String> = terminal
            .borrow()
            .scroll_buffer()
            .into_iter()
            .filter(|line| line.starts_with("line "))
            .collect();
        assert_eq!(body_rows, body_lines);
        assert_eq!(
            terminal.borrow().viewport(),
            vec!["line 7", "line 8", "line 9", "line 10", "line 11"]
        );
    }

    tui.stop().unwrap();
}

#[test]
fn repaints_the_viewport_when_offscreen_change_also_changes_visible_rows() {
    let (terminal, handle) = concrete(20, 5);
    let tui = TUI::new(handle);
    let (heading, heading_state) = test_component(&["| table pending |"]);
    let (body, body_state) = test_component(&[]);
    let mut body_lines: Vec<String> = (0..12).map(|index| format!("line {index}")).collect();

    set_lines_owned(&body_state, body_lines.clone());
    tui.add_child(heading);
    tui.add_child(body);
    tui.start().unwrap();
    wait(&tui, &terminal);
    let initial_redraws = tui.full_redraws();

    set_lines_owned(&heading_state, vec!["| table changed |".to_string()]);
    body_lines[8] = "changed line 8".to_string();
    set_lines_owned(&body_state, body_lines);
    terminal.borrow_mut().clear_writes();
    tui.request_render(false);
    wait(&tui, &terminal);

    assert_eq!(tui.full_redraws(), initial_redraws);
    let writes = terminal.borrow().writes();
    assert!(!writes.contains("\x1b[2J"));
    assert!(!writes.contains("\x1b[3J"));
    assert_eq!(
        terminal.borrow().viewport(),
        vec!["line 7", "changed line 8", "line 9", "line 10", "line 11"]
    );
    assert!(terminal.borrow().scroll_buffer()[0].contains("table pending"));
    tui.stop().unwrap();
}

#[test]
fn aligns_viewport_after_offscreen_insert_and_visible_row_change() {
    let (terminal, handle) = concrete(20, 5);
    let tui = TUI::new(handle);
    let (heading, heading_state) = test_component(&["old heading"]);
    let (body, body_state) = test_component(&[]);
    let body_lines: Vec<String> = (0..5).map(|index| format!("body row {index}")).collect();
    set_lines_owned(&body_state, body_lines);
    tui.add_child(heading);
    tui.add_child(body);
    tui.start().unwrap();
    wait(&tui, &terminal);

    set_lines_owned(&heading_state, vec!["new heading", "inserted row 1", "inserted row 2"]);
    set_lines_owned(
        &body_state,
        vec![
            "body row 0",
            "body row 1",
            "body row 2",
            "body row 3",
            "body row 4 edited",
        ],
    );
    tui.request_render(false);
    wait(&tui, &terminal);

    let expected_body = vec![
        "body row 0",
        "body row 1",
        "body row 2",
        "body row 3",
        "body row 4 edited",
    ];
    assert_eq!(terminal.borrow().viewport(), expected_body);
    let body_rows: Vec<String> = terminal
        .borrow()
        .scroll_buffer()
        .into_iter()
        .filter(|line| line.starts_with("body row"))
        .collect();
    assert_eq!(body_rows, expected_body);
    tui.stop().unwrap();
}
