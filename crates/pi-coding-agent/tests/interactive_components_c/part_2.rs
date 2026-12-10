use super::*;

#[test]
fn custom_editor_ctrl_cancels_history_search_before_app_clear() {
    use std::cell::Cell;

    theme();
    let mut editor = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions::default(),
    )
    .expect("editor");
    editor.set_history(vec![JsString::from("check tests")]);
    editor.set_text(&JsString::from("check"));

    let clears = std::rc::Rc::new(Cell::new(0));
    let clear_sink = clears.clone();
    editor.on_action(
        "app.clear",
        std::rc::Rc::new(move || {
            clear_sink.set(clear_sink.get() + 1);
            true
        }),
    );
    editor.handle_input(&JsString::from("\u{12}"));
    editor.handle_input(&JsString::from(" t"));
    assert!(editor.editor().is_history_search_active());
    editor.handle_input(&JsString::from("\u{3}"));

    assert!(!editor.editor().is_history_search_active());
    assert_eq!(editor.get_text(), "check");
    assert_eq!(clears.get(), 0);
}

#[test]
fn custom_editor_exits_only_when_empty() {
    use std::cell::Cell;

    theme();
    let exited = std::rc::Rc::new(Cell::new(0));
    let counter = exited.clone();
    let mut editor = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions::default(),
    )
    .expect("editor");
    editor.on_action(
        "app.exit",
        std::rc::Rc::new(move || {
            counter.set(counter.get() + 1);
            true
        }),
    );
    editor.set_text(&JsString::from("content"));
    editor.handle_input(&JsString::from("\u{4}"));
    assert_eq!(exited.get(), 0);

    editor.set_text(&JsString::from(""));
    editor.handle_input(&JsString::from("\u{4}"));
    assert_eq!(exited.get(), 1);
}

#[test]
fn custom_editor_persists_history_through_the_control_db() {
    theme();
    let directory = tempfile::tempdir().expect("temp dir");
    let control_db = directory.path().join("control.db");
    let control_db = control_db.to_string_lossy().into_owned();
    let legacy = directory.path().join("prompt-history.json");
    std::fs::write(&legacy, r#"["legacy one", "legacy two", 7]"#).expect("legacy history");

    let mut editor = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions {
            legacy_prompt_history_path: Some(JsString::from(legacy.to_string_lossy().into_owned())),
            prompt_history_control_db_path: Some(JsString::from(control_db.clone())),
            ..Default::default()
        },
    )
    .expect("editor");
    assert_eq!(editor.get_history(), vec!["legacy one", "legacy two"]);

    editor
        .add_to_history(&JsString::from("newest"))
        .expect("record history");
    assert_eq!(editor.get_history(), vec!["newest", "legacy one", "legacy two"]);

    let reopened = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions {
            prompt_history_control_db_path: Some(JsString::from(control_db)),
            ..Default::default()
        },
    )
    .expect("reopened editor");
    assert_eq!(reopened.get_history().first(), Some(&JsString::from("newest")));
}

#[test]
fn custom_editor_filters_legacy_history() {
    theme();
    let directory = tempfile::tempdir().expect("temp dir");
    let control_db = directory.path().join("control.db");
    let legacy = directory.path().join("prompt-history.json");
    std::fs::write(&legacy, r#"["keep", "drop"]"#).expect("legacy history");

    let editor = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions {
            legacy_prompt_history_path: Some(JsString::from(legacy.to_string_lossy().into_owned())),
            prompt_history_control_db_path: Some(JsString::from(control_db.to_string_lossy().into_owned())),
            prompt_history_filter: Some(std::rc::Rc::new(|entry: &JsString| entry == "keep")),
            ..Default::default()
        },
    )
    .expect("editor");
    assert_eq!(editor.get_history(), vec!["keep"]);
}

#[test]
fn custom_entry_renders_renderer_output_and_tracks_expansion() {
    use std::sync::Mutex;

    theme();
    let seen: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let renderer: pi_coding_agent::core::extensions::types::EntryRenderer =
        Arc::new(move |entry: &CustomEntry, options: &EntryRenderOptions, _theme| {
            record.lock().unwrap().push(options.expanded);
            Some(std::rc::Rc::new(std::cell::RefCell::new(Text::new(
                js_format!("custom {}", entry.custom_type),
                0,
                0,
            ))))
        });
    let entry = CustomEntry {
        custom_type: JsString::from("test"),
        data: None,
        id: JsString::from("entry"),
        parent_id: None,
        timestamp: JsString::from("2026-01-01T00:00:00.000Z"),
    };
    let mut component = CustomEntryComponent::new(
        entry,
        renderer,
        pi_coding_agent::modes::interactive::components::custom_entry::CustomEntryComponentOptions {
            session_id: "fixture".into(),
            request_render: std::rc::Rc::new(|| Ok(false)),
        },
    );
    assert!(component.has_content());
    let rendered = plain(&component.render(40));
    assert!(rendered.contains("custom test"), "{rendered:?}");
    assert_eq!(*seen.lock().unwrap(), vec![false]);

    component.set_expanded(true);
    assert_eq!(*seen.lock().unwrap(), vec![false, true]);
}

#[test]
fn custom_entry_without_renderer_output_has_no_content() {
    theme();
    let renderer: pi_coding_agent::core::extensions::types::EntryRenderer = Arc::new(|_entry, _options, _theme| None);
    let entry = CustomEntry {
        custom_type: JsString::from("test"),
        data: None,
        id: JsString::from("entry"),
        parent_id: None,
        timestamp: JsString::from("2026-01-01T00:00:00.000Z"),
    };
    let mut component = CustomEntryComponent::new(
        entry,
        renderer,
        pi_coding_agent::modes::interactive::components::custom_entry::CustomEntryComponentOptions {
            session_id: "fixture".into(),
            request_render: std::rc::Rc::new(|| Ok(false)),
        },
    );
    assert!(!component.has_content());
    assert!(component.render(40).iter().all(|line| line.trim().is_empty()));
}

#[test]
fn custom_message_default_rendering_uses_label_and_markdown() {
    theme();
    let mut component = CustomMessageComponent::new(
        custom_message(CustomMessageContent::Text(JsString::from("hello **world**"))),
        None,
        Some(markdown_theme()),
    );
    let rendered = plain(&component.render(40));
    assert!(rendered.contains("[test]"), "{rendered:?}");
    assert!(rendered.contains("hello world"), "{rendered:?}");
}

#[test]
fn custom_message_renderer_throw_uses_default_on_each_rebuild() {
    theme();
    let message = custom_message(CustomMessageContent::Text(JsString::from("hello **world**")));
    let mut default = CustomMessageComponent::new(message.clone(), None, Some(markdown_theme()));
    let renderer: pi_coding_agent::core::extensions::types::MessageRenderer =
        Arc::new(|_, _, _| panic!("fixture renderer throw"));
    let mut throwing = CustomMessageComponent::new(message, Some(renderer), Some(markdown_theme()));
    assert_eq!(throwing.render(40), default.render(40));
    throwing.set_expanded(true);
    default.set_expanded(true);
    assert_eq!(throwing.render(40), default.render(40));
    throwing.invalidate();
    default.invalidate();
    assert_eq!(throwing.render(40), default.render(40));
}

#[test]
fn custom_message_renderer_receives_expansion_updates() {
    use std::sync::Mutex;

    theme();
    let options_seen: Arc<Mutex<Vec<MessageRenderOptions>>> = Arc::new(Mutex::new(Vec::new()));
    let record = options_seen.clone();
    let renderer: pi_coding_agent::core::extensions::types::MessageRenderer =
        Arc::new(move |_message, options, _theme| {
            record.lock().unwrap().push(*options);
            Some(std::rc::Rc::new(std::cell::RefCell::new(Text::new("custom", 0, 0))))
        });
    let mut component = CustomMessageComponent::new(
        custom_message(CustomMessageContent::Text(JsString::from("custom"))),
        Some(renderer),
        Some(markdown_theme()),
    );
    let rendered: Vec<JsString> = component.render(40).iter().map(strip_terminal_sequences).collect();
    assert!(rendered.iter().any(|line| line.starts_with("custom")), "{rendered:?}");
    assert!(!options_seen.lock().unwrap()[0].expanded);

    component.set_expanded(true);
    let rendered: Vec<JsString> = component.render(40).iter().map(strip_terminal_sequences).collect();
    assert!(rendered.iter().any(|line| line.starts_with("custom")), "{rendered:?}");
    assert!(options_seen.lock().unwrap().last().unwrap().expanded);
}

#[test]
fn bash_execution_streams_output_and_formats_completion() {
    theme();
    let mut component = BashExecutionComponent::new(
        "echo hi",
        std::rc::Rc::new(|| {}),
        false,
        BashExecutionOptions::default(),
    );
    component.append_output("hel");
    component.append_output("lo\r\nsecond\rthird\n");
    assert_eq!(component.get_output(), "hello\nsecond\nthird\n");
    assert_eq!(component.get_command(), "echo hi");

    let rendered = plain(&component.render(60));
    assert!(rendered.contains("$ echo hi"), "{rendered:?}");
    assert!(rendered.contains("hello"), "{rendered:?}");
    assert!(rendered.contains("Running..."), "{rendered:?}");

    component.set_complete(Some(0.0), false, None, None);
    let rendered = plain(&component.render(60));
    assert!(!rendered.contains("Running..."), "{rendered:?}");
    assert!(!rendered.contains("(exit"), "{rendered:?}");
}

#[test]
fn bash_execution_reports_error_exit_and_cancellation() {
    theme();
    let mut component =
        BashExecutionComponent::new("false", std::rc::Rc::new(|| {}), false, BashExecutionOptions::default());
    component.set_complete(Some(3.0), false, None, None);
    assert!(plain(&component.render(60)).contains("(exit 3)"));

    let mut cancelled = BashExecutionComponent::new(
        "sleep 10",
        std::rc::Rc::new(|| {}),
        false,
        BashExecutionOptions::default(),
    );
    cancelled.set_complete(None, true, None, None);
    assert!(plain(&cancelled.render(60)).contains("(cancelled)"));
}

#[test]
fn bash_execution_preview_hides_extra_lines_and_warns_on_truncation() {
    theme();
    let mut component = BashExecutionComponent::new(
        "seq 1 30",
        std::rc::Rc::new(|| {}),
        false,
        BashExecutionOptions::default(),
    );
    let output: String = (1..=30).map(|value| format!("line {value}\n")).collect();
    component.append_output(&output);
    component.set_complete(Some(0.0), false, None, None);
    let rendered = plain(&component.render(80));
    assert!(rendered.contains("... 11 more lines ("), "{rendered:?}");
    assert!(!rendered.contains("line 10\n"), "{rendered:?}");
    assert!(rendered.contains("line 30"), "{rendered:?}");

    component.set_expanded(true);
    let rendered = plain(&component.render(80));
    assert!(rendered.contains("to collapse"), "{rendered:?}");
    assert!(rendered.contains("line 1"), "{rendered:?}");
}

#[test]
fn bash_execution_strips_ansi_and_tracks_elapsed_timer() {
    use std::cell::Cell;

    theme();
    let renders = std::rc::Rc::new(Cell::new(0));
    let counter = renders.clone();
    let mut component = BashExecutionComponent::new(
        "echo",
        std::rc::Rc::new(move || counter.set(counter.get() + 1)),
        true,
        BashExecutionOptions {
            show_elapsed: Some(true),
        },
    );
    component.append_output("\u{1b}[31mred\u{1b}[0m");
    assert_eq!(component.get_output(), "red");
    let deadline = component.next_timer_deadline().expect("timer");
    let renders_before = renders.get();
    assert!(component.poll_timer(deadline));
    assert!(renders.get() > renders_before);
    component.dispose();
    assert!(component.next_timer_deadline().is_none());
    assert!(!component.poll_timer(deadline + std::time::Duration::from_secs(5)));
}

#[test]
fn armin_animates_and_renders_message() {
    theme();
    let mut component = ArminComponent::new(std::rc::Rc::new(|| {}));
    assert!(["typewriter", "scanline", "rain", "fade", "crt", "glitch", "dissolve"].contains(&component.effect()));
    let mut now = std::time::Instant::now();
    for _ in 0..2000 {
        now += std::time::Duration::from_millis(50);
        component.poll(now);
        if !component.is_running() {
            break;
        }
    }
    // Source discrepancy: `rain` never settles the two all-background columns,
    // so that effect animates forever. Every other effect reaches the final grid.
    if component.effect() == "rain" {
        assert!(component.is_running());
    } else {
        assert!(!component.is_running(), "effect {} did not finish", component.effect());
    }
    let rendered = plain(&component.render(40));
    assert!(rendered.contains("ARMIN SAYS HI"), "{rendered:?}");
    assert_eq!(component.current_grid().len(), 18);
    component.dispose();
}

#[test]
fn armin_advances_once_per_due_poll_after_a_delay() {
    theme();
    let renders = std::rc::Rc::new(std::cell::Cell::new(0));
    let render_count = renders.clone();
    let mut component = ArminComponent::new(std::rc::Rc::new(move || render_count.set(render_count.get() + 1)));
    let first_deadline = component.next_deadline().expect("animation is scheduled");
    let delayed_now = first_deadline + std::time::Duration::from_secs(3);

    assert!(component.poll(delayed_now));
    assert_eq!(renders.get(), 1);
    assert!(component.is_running());

    let frame_interval = if component.effect() == "glitch" {
        std::time::Duration::from_secs_f64(1.0 / 60.0)
    } else {
        std::time::Duration::from_secs_f64(1.0 / 30.0)
    };
    assert_eq!(component.next_deadline(), Some(first_deadline + frame_interval));
    component.dispose();
}

#[test]
fn daxnuts_advances_once_per_due_poll_after_a_delay() {
    const MAX_TICKS: usize = 25;
    const LATE_POLL_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

    theme();
    let renders = std::rc::Rc::new(std::cell::Cell::new(0));
    let render_count = renders.clone();
    let mut component = DaxnutsComponent::new(std::rc::Rc::new(move || render_count.set(render_count.get() + 1)));
    let first_deadline = component.next_deadline().expect("animation is scheduled");
    let delayed_now = first_deadline + LATE_POLL_DELAY;

    assert!(component.poll(delayed_now));
    assert_eq!(component.tick(), 1);
    assert_eq!(renders.get(), 1);
    assert!(component.is_running());

    for tick in 2..=MAX_TICKS {
        assert!(component.poll(delayed_now));
        assert_eq!(component.tick(), tick);
    }
    assert!(!component.is_running());
    assert_eq!(renders.get(), MAX_TICKS);
    assert!(!component.poll(delayed_now));
    assert_eq!(component.tick(), MAX_TICKS);
}

#[test]
fn daxnuts_reveals_image_and_text_over_time() {
    theme();
    let mut component = DaxnutsComponent::new(std::rc::Rc::new(|| {}));
    let initial = plain(&component.render(40));
    assert!(!initial.contains("Free Kimi K2.5"), "{initial:?}");

    let mut now = std::time::Instant::now();
    for _ in 0..40 {
        now += std::time::Duration::from_millis(80);
        component.poll(now);
    }
    assert!(!component.is_running());
    assert_eq!(component.tick(), 25);
    let rendered = plain(&component.render(40));
    assert!(rendered.contains("Free Kimi K2.5 via OpenCode Zen"), "{rendered:?}");
    assert!(rendered.contains("Powered by daxnuts"), "{rendered:?}");
    assert!(rendered.contains("Try OpenCode"), "{rendered:?}");
    component.dispose();
}

#[test]
fn tree_selector_appends_to_prefilled_label_and_submits() {
    use std::{cell::RefCell, rc::Rc};

    theme();
    let mut tree = build_tree(vec![
        user_entry("one", None, "checkpoint message"),
        assistant_entry("two", Some("one"), "ok"),
    ]);
    tree[0].label = Some("checkpoint".into());
    let changes = Rc::new(RefCell::new(Vec::new()));
    let recorded = changes.clone();
    let mut selector = TreeSelectorComponent::new(
        tree,
        Some("one".into()),
        24.0,
        Rc::new(|_, _| {}),
        Rc::new(|| {}),
        Some(Rc::new(move |id, label| {
            recorded.borrow_mut().push((id.clone(), label.cloned()));
        })),
        pi_coding_agent::modes::interactive::components::tree_selector::TreeSelectorOptions {
            initial_selected_id: None,
            initial_filter_mode: None,
        },
    );

    for key in ["L", "X", "\r"] {
        selector.handle_input(&JsString::from(key));
    }
    assert_eq!(
        *changes.borrow(),
        [(JsString::from("one"), Some(JsString::from("checkpointX")))]
    );
    assert!(plain(&selector.render(120)).contains("[checkpointX]"));
}

#[test]
fn tree_selector_focuses_nearest_visible_ancestor_for_metadata_leaf() {
    theme();
    let entries = vec![
        user_entry("user-1", None, "hello"),
        assistant_entry("asst-1", Some("user-1"), "hi"),
        user_entry("user-2", Some("asst-1"), "active branch"),
        model_change_entry("model-1", Some("user-2")),
        user_entry("user-3", Some("asst-1"), "sibling branch"),
    ];
    let selector = tree_selector(entries, "model-1", None);
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2")));

    let entries = vec![
        user_entry("user-1", None, "hello"),
        assistant_entry("asst-1", Some("user-1"), "hi"),
        user_entry("user-2", Some("asst-1"), "active branch"),
        thinking_change_entry("thinking-1", Some("user-2")),
        user_entry("user-3", Some("asst-1"), "sibling branch"),
    ];
    let selector = tree_selector(entries, "thinking-1", None);
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2")));
}

/// Rows hold their own node, not a copy of every descendant: a long linear session stays linear.
#[test]
fn tree_selector_opens_a_long_linear_session_without_copying_subtrees() {
    theme();
    let text = "x".repeat(1024);
    // Built leaf-first: the recursive fixture builder would exhaust the test thread stack.
    let mut chain: Option<SessionTreeNode> = None;
    for index in (0..3000).rev() {
        let id = format!("user-{index}");
        let parent = (index > 0).then(|| format!("user-{}", index - 1));
        chain = Some(SessionTreeNode {
            entry: user_entry(&id, parent.as_deref(), &text),
            children: chain.into_iter().collect(),
            label: None,
            label_timestamp: None,
        });
    }
    let tree = vec![chain.expect("chain root")];
    let started = std::time::Instant::now();
    let selector = tree_selector_from_tree(tree, "user-2999");
    let elapsed = started.elapsed();
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2999")));
    // Copying each subtree per row is ~4.5M node copies (seconds and gigabytes); one copy per row is milliseconds.
    assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
}

#[test]
fn tree_selector_user_only_filter_starts_on_nearest_user() {
    theme();
    let entries = vec![
        user_entry("user-1", None, "hello"),
        assistant_entry("asst-1", Some("user-1"), "hi"),
        user_entry("user-2", Some("asst-1"), "active branch"),
        assistant_entry("asst-2", Some("user-2"), "response"),
    ];
    let selector = tree_selector(entries, "asst-2", Some(FilterMode::UserOnly));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2")));

    let rendered = plain(&selector.tree_list().borrow_mut().render(200));
    assert!(rendered.contains("user: hello"), "{rendered:?}");
    assert!(rendered.contains("user: active branch"), "{rendered:?}");
    assert!(!rendered.contains("assistant:"), "{rendered:?}");
    assert!(rendered.contains("[user]"), "{rendered:?}");
}

#[test]
fn tree_selector_switches_filters_and_preserves_ancestor() {
    theme();
    let entries = vec![
        user_entry("user-1", None, "hello"),
        assistant_entry("asst-1", Some("user-1"), "hi"),
        user_entry("user-2", Some("asst-1"), "active branch"),
        assistant_entry("asst-2", Some("user-2"), "response"),
        user_entry("user-3", Some("asst-1"), "sibling branch"),
    ];
    let mut selector = tree_selector(entries, "asst-2", None);
    assert_eq!(selected_id(&selector), Some(JsString::from("asst-2")));

    selector.handle_input(&JsString::from("\u{15}"));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2")));

    selector.handle_input(&JsString::from("\u{4}"));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2")));
}

#[test]
fn tree_selector_help_fits_narrow_width_without_ellipsis() {
    theme();
    let entries = vec![
        user_entry("user-1", None, "hello"),
        assistant_entry("asst-1", Some("user-1"), "hi"),
    ];
    let mut selector = tree_selector(entries, "asst-1", None);
    let lines = selector.render(30);
    let rendered = plain(&lines);
    for expected in ["branch", "filters", "cycle", "label time"] {
        assert!(rendered.contains(expected), "missing {expected}: {rendered:?}");
    }
    assert!(!rendered.contains("..."), "{rendered:?}");
    for line in &lines {
        assert!(pi_tui::visible_width(line) <= 30, "{line:?}");
    }
}

#[test]
fn tree_selector_ctrl_arrows_fold_and_jump_between_segments() {
    theme();
    let mut selector = tree_selector(branching_tree(), "asst-4a", None);

    selector.handle_input(&JsString::from(CTRL_LEFT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));

    selector.handle_input(&JsString::from(CTRL_LEFT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));

    selector.handle_input(&JsString::from(DOWN));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3b")));

    selector.handle_input(&JsString::from(UP));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));

    selector.handle_input(&JsString::from(CTRL_RIGHT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));

    selector.handle_input(&JsString::from(DOWN));
    assert_eq!(selected_id(&selector), Some(JsString::from("asst-3a")));

    selector.handle_input(&JsString::from(CTRL_LEFT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));

    selector.handle_input(&JsString::from(CTRL_RIGHT));
    assert_eq!(selected_id(&selector), Some(JsString::from("asst-4a")));
}
