use super::*;

#[test]
fn tree_selector_alt_arrows_alias_fold_and_unfold() {
    theme();
    let mut selector = tree_selector(branching_tree(), "asst-4a", None);

    selector.handle_input(&JsString::from(ALT_LEFT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));
    selector.handle_input(&JsString::from(ALT_LEFT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));
    selector.handle_input(&JsString::from(ALT_RIGHT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));
    selector.handle_input(&JsString::from(ALT_RIGHT));
    assert_eq!(selected_id(&selector), Some(JsString::from("asst-4a")));
}

#[test]
fn tree_selector_folding_root_hides_subtree_and_preserves_nested_fold() {
    theme();
    let mut selector = tree_selector(branching_tree(), "asst-4a", None);

    selector.handle_input(&JsString::from(CTRL_LEFT)); // asst-4a -> user-3a
    selector.handle_input(&JsString::from(CTRL_LEFT)); // fold user-3a
    selector.handle_input(&JsString::from(CTRL_LEFT)); // user-3a -> user-2
    selector.handle_input(&JsString::from(CTRL_LEFT)); // user-2 -> user-1
    selector.handle_input(&JsString::from(CTRL_LEFT)); // fold user-1 (root)

    let rendered = plain(&selector.tree_list().borrow_mut().render(120));
    assert!(rendered.contains("first message"), "{rendered:?}");
    assert!(!rendered.contains("response 1"), "{rendered:?}");
    assert!(!rendered.contains("branch A"), "{rendered:?}");

    selector.handle_input(&JsString::from(CTRL_RIGHT)); // unfold root
    let rendered = plain(&selector.tree_list().borrow_mut().render(120));
    assert!(rendered.contains("response 1"), "{rendered:?}");
    // Nested fold on user-3a survived the root fold/unfold.
    assert!(!rendered.contains("branch A response"), "{rendered:?}");
}

#[test]
fn tree_selector_search_and_filter_changes_reset_folds() {
    theme();
    let mut selector = tree_selector(branching_tree(), "asst-4a", None);

    selector.handle_input(&JsString::from(CTRL_LEFT));
    selector.handle_input(&JsString::from(CTRL_LEFT)); // fold user-3a
    assert!(!plain(&selector.tree_list().borrow_mut().render(160)).contains("branch A response"));

    selector.handle_input(&JsString::from("b"));
    let rendered = plain(&selector.tree_list().borrow_mut().render(160));
    assert!(rendered.contains("branch A response"), "{rendered:?}");

    selector.handle_input(&JsString::from("\u{1b}"));
    selector.handle_input(&JsString::from(CTRL_LEFT));
    selector.handle_input(&JsString::from(CTRL_LEFT));
    assert!(!plain(&selector.tree_list().borrow_mut().render(160)).contains("branch A response"));

    selector.handle_input(&JsString::from("\u{14}")); // ctrl+t: no-tools filter
    let rendered = plain(&selector.tree_list().borrow_mut().render(160));
    assert!(rendered.contains("branch A response"), "{rendered:?}");
}

#[test]
fn tree_selector_backspace_removes_whole_query_graphemes() {
    theme();
    for backspace in ["\x7f", "\x1b[127;2u", "\x1b[27;2;127~"] {
        for grapheme in ["e\u{301}", "👩\u{200d}💻"] {
            let query = format!("find{grapheme}");
            let entries = vec![
                user_entry("one", None, &query),
                user_entry("two", Some("one"), &format!("{query} matching child")),
                user_entry("three", Some("one"), "find alternative"),
            ];
            let mut selector = tree_selector(entries, "one", None);
            pi_tui::Focusable::set_focused(&mut selector, true);
            for character in query.chars() {
                selector.handle_input(&JsString::from(character.to_string()));
            }
            assert_eq!(
                selector.tree_list().borrow().get_search_query(),
                &JsString::from(query.as_str())
            );
            let rendered = plain(&selector.render(120));
            assert!(rendered.contains(format!("Type to search: {query}")), "{rendered:?}");
            assert!(rendered.contains("matching child"), "{rendered:?}");
            assert!(!rendered.contains("find alternative"), "{rendered:?}");
            selector.handle_input(&JsString::from(CTRL_LEFT)); // fold the root while searching
            assert!(!plain(&selector.render(120)).contains("matching child"));

            selector.handle_input(&JsString::from(backspace));
            assert_eq!(
                selector.tree_list().borrow().get_search_query(),
                &JsString::from("find"),
                "{backspace:?}, {query}"
            );
            let rendered = plain(&selector.render(120));
            assert!(rendered.contains("Type to search: find\n"), "{rendered:?}");
            assert!(rendered.contains("find alternative"), "{rendered:?}");
            assert!(rendered.contains("matching child"), "{rendered:?}");

            selector.handle_input(&JsString::from("\x1b"));
            assert!(selector.tree_list().borrow().get_search_query().is_empty());
            selector.handle_input(&JsString::from(CTRL_LEFT)); // fold again without a query
            let folded = plain(&selector.render(120));
            assert!(!folded.contains("matching child"));
            selector.handle_input(&JsString::from(backspace));
            assert!(selector.tree_list().borrow().get_search_query().is_empty());
            assert_eq!(plain(&selector.render(120)), folded);
        }
    }
}

#[test]
fn tree_selector_label_input_keeps_search_query_while_focused() {
    theme();
    let mut tree = build_tree(vec![user_entry("one", None, "find👩\u{200d}💻")]);
    tree[0].label = Some("tag".into());
    let mut selector = tree_selector_from_tree(tree, "one");
    pi_tui::Focusable::set_focused(&mut selector, true);
    let query = JsString::from("find👩\u{200d}💻");
    selector.handle_input(&query);
    selector.handle_input(&JsString::from("L"));
    selector.handle_input(&JsString::from("\x7f"));
    assert_eq!(selector.tree_list().borrow().get_search_query(), &query);
    selector.handle_input(&JsString::from("\x1b"));
    assert_eq!(selector.tree_list().borrow().get_search_query(), &query);
    selector.handle_input(&JsString::from("\x7f"));
    assert_eq!(
        selector.tree_list().borrow().get_search_query(),
        &JsString::from("find")
    );
}

#[test]
fn tree_selector_user_only_compaction_view_orders_summary_before_retained_prompts() {
    theme();
    let entries = vec![
        user_entry("user-old", None, "compacted-away prompt"),
        assistant_entry("assistant-old", Some("user-old"), "compacted-away response"),
        user_entry("user-kept", Some("assistant-old"), "retained prompt"),
        assistant_entry("assistant-kept", Some("user-kept"), "retained response"),
        compaction_entry(
            "compaction-1",
            "assistant-kept",
            "user-kept",
            "generated compacted summary",
        ),
        user_entry("user-later", Some("compaction-1"), "later prompt"),
        assistant_entry("assistant-later", Some("user-later"), "later response"),
    ];
    let mut selector = tree_selector(entries, "assistant-later", Some(FilterMode::UserOnly));
    let rendered = plain(&selector.tree_list().borrow_mut().render(200));
    assert!(!rendered.contains("compacted-away prompt"), "{rendered:?}");
    let summary_index = rendered.find("generated compacted summary").expect("summary");
    let retained_index = rendered.find("retained prompt").expect("retained");
    let later_index = rendered.find("later prompt").expect("later");
    assert!(
        summary_index < retained_index && retained_index < later_index,
        "{rendered:?}"
    );
    assert!(rendered.contains("(3/3) [user]"), "{rendered:?}");

    selector.handle_input(&JsString::from("\u{4}"));
    let rendered = plain(&selector.tree_list().borrow_mut().render(200));
    assert!(rendered.contains("compacted-away prompt"), "{rendered:?}");
}

/// Transcript text and labels shown in `/tree` cannot drive the terminal: their control
/// characters render as spaces.
#[test]
fn tree_selector_blanks_control_characters_in_previews_and_labels() {
    theme();
    let mut tree = build_tree(vec![
        user_entry("user-1", None, "ask\u{1b}]2;U\u{7}me"),
        assistant_entry("asst-1", Some("user-1"), "reply\u{1b}]0;A\u{7}here"),
    ]);
    tree[0].label = Some("tag\u{1b}[2Jged".into());
    let selector = tree_selector_from_tree(tree, "asst-1");
    let raw = JsString::join(selector.tree_list().borrow_mut().render(160), "\n");
    for sequence in ["\u{1b}]2;", "\u{1b}]0;", "\u{1b}[2J"] {
        assert!(!raw.contains(sequence), "{sequence:?}: {raw:?}");
    }
    let rendered = strip_terminal_sequences(raw);
    for visible in ["ask ]2;U me", "reply ]0;A here", "[tag [2Jged]"] {
        assert!(rendered.contains(visible), "{visible}: {rendered:?}");
    }
}

#[test]
fn tree_selector_hides_tool_only_assistants_and_maps_tool_results() {
    theme();
    let entries = vec![
        user_entry("user-1", None, "hello"),
        tool_only_assistant_entry("asst-tool", Some("user-1")),
        tool_result_entry("result-1", Some("asst-tool"), "tc-asst-tool", "file contents"),
        assistant_entry("asst-1", Some("result-1"), "visible"),
    ];
    let selector = tree_selector(entries, "asst-1", None);
    let rendered = plain(&selector.tree_list().borrow_mut().render(160));
    assert!(!rendered.contains("assistant: (no content)"), "{rendered:?}");
    assert!(rendered.contains("[read: test.ts]"), "{rendered:?}");
    assert!(rendered.contains("assistant: visible"), "{rendered:?}");

    // A tool-only assistant is visible when it is the current leaf.
    let entries = vec![
        user_entry("user-1", None, "hello"),
        tool_only_assistant_entry("asst-tool", Some("user-1")),
    ];
    let leaf_selector = tree_selector(entries, "asst-tool", None);
    let rendered = plain(&leaf_selector.tree_list().borrow_mut().render(160));
    assert!(rendered.contains("assistant: (no content)"), "{rendered:?}");
}

#[tokio::test]
async fn session_selector_loads_current_scope_and_renders_sessions() {
    theme();
    let current = vec![
        session_info(
            "/sessions/a.jsonl",
            Some("alpha"),
            "first alpha message",
            7_200_000,
            false,
        ),
        session_info("/sessions/b.jsonl", None, "beta first message", 3 * 86_400_000, false),
    ];
    let mut selector = build_session_selector(current, Vec::new(), Some("/sessions/b.jsonl"));
    selector.load_current_sessions().await;
    let rendered = plain(&selector.render(120));
    assert!(rendered.contains("Resume Session (Current Folder)"), "{rendered:?}");
    assert!(rendered.contains("alpha"), "{rendered:?}");
    assert!(rendered.contains("beta first message"), "{rendered:?}");
    assert!(rendered.contains("2h"), "{rendered:?}");
    assert!(rendered.contains("3d"), "{rendered:?}");
    assert!(rendered.contains("3 2h"), "{rendered:?}");
}

#[tokio::test]
async fn session_selector_scope_toggle_loads_all_sessions() {
    theme();
    let current = vec![session_info("/sessions/a.jsonl", None, "current only", 60_000, false)];
    let all = vec![
        session_info("/sessions/a.jsonl", None, "current only", 60_000, false),
        session_info("/other/c.jsonl", Some("other"), "other folder", 120_000, false),
    ];
    let mut selector = build_session_selector(current, all, None);
    selector.load_current_sessions().await;

    selector.handle_input(&JsString::from("\t"));
    assert!(selector.has_pending_action());
    selector.run_pending_action().await;
    let rendered = plain(&selector.render(120));
    assert!(rendered.contains("Resume Session (All)"), "{rendered:?}");
    assert!(rendered.contains("› current only"), "{rendered:?}");
    assert!(rendered.contains("other"), "{rendered:?}");
    assert!(rendered.contains("/repo 3 2m"), "{rendered:?}");
}

#[tokio::test]
async fn session_selector_sort_name_and_path_toggles() {
    theme();
    let current = vec![
        session_info("/sessions/a.jsonl", None, "un-named", 60_000, false),
        session_info("/sessions/b.jsonl", Some("named"), "named session", 120_000, false),
    ];
    let mut selector = build_session_selector(current, Vec::new(), None);
    selector.load_current_sessions().await;

    selector.handle_input(&JsString::from("\u{13}"));
    assert_eq!(
        selector.sort_mode(),
        pi_coding_agent::modes::interactive::components::session_selector_search::SortMode::Relevance
    );
    assert!(plain(&selector.render(120)).contains("Sort: Fuzzy"));

    selector.handle_input(&JsString::from("\u{e}"));
    assert_eq!(
        selector.name_filter(),
        pi_coding_agent::modes::interactive::components::session_selector_search::NameFilter::Named
    );
    assert!(plain(&selector.render(120)).contains("Name: Named"));

    selector.handle_input(&JsString::from("\u{10}"));
    let rendered = plain(&selector.render(120));
    assert!(rendered.contains("path (on)"), "{rendered:?}");
    assert!(rendered.contains("/sessions/b.jsonl"), "{rendered:?}");
}

#[tokio::test]
async fn session_selector_search_filters_and_current_session_cannot_be_deleted() {
    theme();
    let current = vec![
        session_info("/sessions/a.jsonl", None, "alpha prompt", 60_000, false),
        session_info("/sessions/b.jsonl", None, "beta prompt", 120_000, false),
    ];
    let mut selector = build_session_selector(current, Vec::new(), Some("/sessions/b.jsonl"));
    selector.load_current_sessions().await;

    for character in ["a", "l", "p"] {
        selector.handle_input(&JsString::from(character));
    }
    let rendered = plain(&selector.render(120));
    assert!(rendered.contains("alpha prompt"), "{rendered:?}");
    assert!(!rendered.contains("beta prompt"), "{rendered:?}");

    // Clear the search with backspaces.
    for _ in 0..3 {
        selector.handle_input(&JsString::from("\u{7f}"));
    }
    // Select the current session (beta is second).
    selector.handle_input(&JsString::from("\u{1b}[B"));
    selector.handle_input(&JsString::from("\u{4}"));
    let rendered = plain(&selector.render(120));
    assert!(
        rendered.contains("Cannot delete the currently active session"),
        "{rendered:?}"
    );
}

#[tokio::test]
async fn session_selector_deletes_session_after_confirmation() {
    theme();
    let directory = tempfile::tempdir().expect("temp dir");
    let target = directory.path().join("delete-me.jsonl");
    std::fs::write(&target, "session").expect("session file");
    let target_path = target.to_string_lossy().into_owned();
    let current = vec![
        session_info("/sessions/a.jsonl", None, "keep", 60_000, false),
        session_info(&target_path, None, "delete me", 120_000, false),
    ];
    let mut selector = build_session_selector(current, Vec::new(), Some("/sessions/a.jsonl"));
    selector.load_current_sessions().await;

    selector.handle_input(&JsString::from("\u{1b}[B"));
    selector.handle_input(&JsString::from("\u{4}"));
    assert!(
        plain(&selector.render(120)).contains("Delete session?"),
        "confirmation hint"
    );
    // Other keys are ignored while confirming.
    selector.handle_input(&JsString::from("x"));
    assert!(plain(&selector.render(120)).contains("Delete session?"));

    selector.handle_input(&JsString::from("\r"));
    assert!(selector.has_pending_action());
    selector.run_pending_action().await;
    assert!(!target.exists());
    let rendered = plain(&selector.render(120));
    assert!(
        rendered.contains("Session deleted") || rendered.contains("Session moved to trash"),
        "{rendered:?}"
    );
}

#[tokio::test]
async fn session_selector_archive_requires_control_db_and_archives_with_one() {
    theme();
    let directory = tempfile::tempdir().expect("temp dir");
    let control_db = directory.path().join("control.db");
    let control_db_path = control_db.to_string_lossy().into_owned();
    let session_path = directory.path().join("session.jsonl");
    std::fs::write(&session_path, "session").expect("session file");
    let session_path = session_path.to_string_lossy().into_owned();
    let current = vec![session_info(&session_path, None, "archive me", 60_000, false)];

    let mut no_db = SessionSelectorComponent::new(
        session_loader(current.clone()),
        session_loader(Vec::new()),
        std::rc::Rc::new(|_| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        pi_coding_agent::modes::interactive::components::session_selector::SessionSelectorOptions {
            rename_session: None,
            show_rename_hint: None,
            keybindings: None,
            control_db_path: None,
            archived_sessions_loader: None,
            current_session_file_path: None,
        },
    );
    no_db.load_current_sessions().await;
    no_db.handle_input(&JsString::from("\u{1}"));
    no_db.run_pending_action().await;
    assert!(plain(&no_db.render(120)).contains("Session archive requires a control database."));

    let mut with_db = SessionSelectorComponent::new(
        session_loader(current),
        session_loader(Vec::new()),
        std::rc::Rc::new(|_| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        pi_coding_agent::modes::interactive::components::session_selector::SessionSelectorOptions {
            rename_session: None,
            show_rename_hint: None,
            keybindings: None,
            control_db_path: Some(JsString::from(control_db_path)),
            archived_sessions_loader: None,
            current_session_file_path: None,
        },
    );
    with_db.load_current_sessions().await;
    with_db.handle_input(&JsString::from("\u{1}"));
    with_db.run_pending_action().await;
    assert!(plain(&with_db.render(120)).contains("Session archived"));
}

/// The cwd column cannot drive the terminal: control characters in a session cwd show as spaces.
#[test]
fn session_selector_blanks_control_characters_in_the_cwd_column() {
    theme();
    let mut session = session_info("/sessions/a.jsonl", Some("named"), "prompt", 0, false);
    session.cwd = JsString::from("/work/a\u{1b}]2;X\u{7}b");
    let mut list = SessionList::new(
        vec![session],
        true,
        pi_coding_agent::modes::interactive::components::session_selector_search::SortMode::Recent,
        pi_coding_agent::modes::interactive::components::session_selector_search::NameFilter::All,
        KeybindingsManager::new(Vec::new(), None),
        None,
    );
    let raw = JsString::join(list.render(160), "\n");
    assert!(!raw.contains("\u{1b}]2;"), "{raw:?}");
    let rendered = strip_terminal_sequences(raw);
    assert!(rendered.contains("/work/a ]2;X b"), "{rendered:?}");
}

#[test]
fn session_selector_refuses_to_archive_the_active_session() {
    use std::{cell::RefCell, rc::Rc};

    theme();
    let path = "/sessions/current.jsonl";
    let current_path = JsString::from(path);
    let mut list = SessionList::new(
        vec![session_info(path, Some("Current"), "active prompt", 0, false)],
        false,
        pi_coding_agent::modes::interactive::components::session_selector_search::SortMode::Recent,
        pi_coding_agent::modes::interactive::components::session_selector_search::NameFilter::All,
        KeybindingsManager::new(Vec::new(), None),
        Some(&current_path),
    );
    let archived = Rc::new(RefCell::new(Vec::new()));
    let archived_sink = archived.clone();
    list.callbacks.on_archive_session = Some(Rc::new(move |path| archived_sink.borrow_mut().push(path)));
    let errors = Rc::new(RefCell::new(Vec::new()));
    let errors_sink = errors.clone();
    list.callbacks.on_error = Some(Rc::new(move |message| errors_sink.borrow_mut().push(message)));

    list.handle_input(&JsString::from("\u{1}"));

    assert!(archived.borrow().is_empty());
    assert_eq!(
        *errors.borrow(),
        vec![JsString::from("Cannot archive the active session")]
    );
}

#[test]
fn session_selector_restores_selection_after_empty_search_navigation() {
    use std::{cell::RefCell, rc::Rc};

    theme();
    for key in ["\u{1b}[B", "\u{1b}[6~"] {
        let mut list = SessionList::new(
            vec![session_info("/sessions/restored.jsonl", None, "hello", 60_000, false)],
            false,
            pi_coding_agent::modes::interactive::components::session_selector_search::SortMode::Recent,
            pi_coding_agent::modes::interactive::components::session_selector_search::NameFilter::All,
            KeybindingsManager::new(Vec::new(), None),
            None,
        );
        let selected = Rc::new(RefCell::new(None));
        let selected_sink = selected.clone();
        list.callbacks.on_select = Some(Rc::new(move |path| *selected_sink.borrow_mut() = Some(path)));

        for _ in 0..6 {
            list.handle_input(&JsString::from("z"));
        }
        list.handle_input(&JsString::from(key));
        for _ in 0..6 {
            list.handle_input(&JsString::from("\u{7f}"));
        }
        list.handle_input(&JsString::from("\r"));

        assert_eq!(
            selected.borrow().as_ref(),
            Some(&JsString::from("/sessions/restored.jsonl")),
            "navigation key {key:?}"
        );
    }
}

/// QA round 90: at 50 columns the scope list pushed `Sort:` off the header, so cycling the sort
/// mode showed no change. A narrow header keeps only the active scope.
#[tokio::test]
async fn session_selector_header_keeps_sort_and_name_visible_at_50_columns() {
    theme();
    let current = vec![session_info("/sessions/a.jsonl", None, "first", 60_000, false)];
    let mut selector = build_session_selector(current, Vec::new(), None);
    selector.load_current_sessions().await;

    let header = |selector: &mut SessionSelectorComponent, width: usize| {
        let rendered = plain(&selector.render(width)).to_utf8_lossy();
        let line = rendered
            .lines()
            .find(|line| line.contains("Resume Session") || line.contains("◉"))
            .unwrap_or_default()
            .trim_end()
            .to_owned();
        assert!(line.chars().count() <= width, "{line:?}");
        line
    };
    let narrow = header(&mut selector, 50);
    assert!(
        narrow.ends_with("◉ Current Folder  Name: All  Sort: Recent"),
        "{narrow:?}"
    );
    selector.handle_input(&JsString::from("\u{13}"));
    assert!(header(&mut selector, 50).ends_with("Sort: Fuzzy"));

    let wide = header(&mut selector, 120);
    assert!(
        wide.ends_with("◉ Current Folder | ○ All | ○ Archived  Name: All  Sort: Fuzzy"),
        "{wide:?}"
    );
}

/// QA round 29: an empty list caused by the search says so, and an unusable regex shows its error,
/// instead of claiming the folder has no sessions.
#[test]
fn session_selector_empty_message_names_the_search_problem() {
    theme();
    let rendered_message = |query: &str| {
        let mut list = SessionList::new(
            vec![session_info("/sessions/rose.jsonl", None, "rose", 60_000, false)],
            false,
            pi_coding_agent::modes::interactive::components::session_selector_search::SortMode::Recent,
            pi_coding_agent::modes::interactive::components::session_selector_search::NameFilter::All,
            KeybindingsManager::new(Vec::new(), None),
            None,
        );
        for key in query.chars() {
            list.handle_input(&JsString::from(key.to_string().as_str()));
        }
        let lines = list.render(120);
        pi_coding_agent::utils::ansi::strip_ansi(&lines[2])
            .to_utf8_lossy()
            .trim_end()
            .to_owned()
    };

    assert_eq!(
        rendered_message("re:["),
        "  Invalid search: Invalid regular expression: /[/i: Unterminated character class"
    );
    assert_eq!(rendered_message("re:"), "  Invalid search: Empty regex");
    assert_eq!(rendered_message("zzzz-no-such"), "  No sessions match the search.");
    assert!(
        rendered_message("").contains("rose"),
        "an empty query lists the session"
    );
}
