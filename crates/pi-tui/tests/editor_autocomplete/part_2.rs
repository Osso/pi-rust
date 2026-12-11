//! Editor autocomplete picker refresh, paste, and undo.

use super::*;

/// Tab right after a cursor move, before the picker refresh runs, must not apply the old list at
/// the new cursor (`/name` became `/namname`).
#[tokio::test]
async fn tab_before_the_picker_refresh_completes_the_whole_command() {
    let (mut editor, _) = editor();
    let combined = Rc::new(CombinedAutocompleteProvider::new(
        vec![CommandEntry::Command(SlashCommand::new("name"))],
        ".",
        None,
    ));
    editor.set_autocomplete_provider(combined);
    for ch in ["/", "n", "a", "m", "e"] {
        send(&mut editor, ch);
    }
    settle(&mut editor).await;
    assert!(editor.is_showing_autocomplete());

    send(&mut editor, "\x1b[D");
    send(&mut editor, "\t");

    assert_eq!(editor.get_text(), "/name ");
}

/// After a text edit the visible list is stale; Tab waits for the refreshed list instead of
/// applying the old one.
#[tokio::test]
async fn tab_after_an_unrefreshed_edit_does_not_apply_the_stale_list() {
    let (mut editor, _) = editor();
    editor.set_autocomplete_provider(stale_command_provider());
    editor.set_text("/cmd re");
    send(&mut editor, "\t");
    flush_with_debounce(&mut editor).await;
    assert!(editor.is_showing_autocomplete());

    send(&mut editor, "x");
    send(&mut editor, "\t");

    assert_eq!(editor.get_text(), "/cmd rex");
}

#[tokio::test]
async fn does_not_trigger_autocomplete_during_single_line_paste() {
    let (mut editor, _) = editor();
    let calls = Rc::new(Cell::new(0));
    let counter = Rc::clone(&calls);
    let mock = provider(Rc::new(move |_, _, _, _| {
        counter.set(counter.get() + 1);
        immediate(None)
    }));
    editor.set_autocomplete_provider(mock);
    send(
        &mut editor,
        "\x1b[200~look at @node_modules/react/index.js please\x1b[201~",
    );
    assert_eq!(editor.get_text(), "look at @node_modules/react/index.js please");
    assert_eq!(calls.get(), 0);
    assert!(!editor.is_showing_autocomplete());
}

#[tokio::test]
async fn undoes_autocomplete() {
    let (mut editor, _) = editor();
    let mock = provider(Rc::new(|lines, _line, cursor_col, _options| {
        let prefix = lines[0].slice(0, cursor_col);
        if prefix == "di" {
            return immediate(Some(AutocompleteSuggestions {
                items: vec![AutocompleteItem::new("dist/", "dist/")],
                prefix: JsString::from("di"),
            }));
        }
        immediate(None)
    }));
    editor.set_autocomplete_provider(mock);
    send(&mut editor, "d");
    send(&mut editor, "i");
    assert_eq!(editor.get_text(), "di");
    send(&mut editor, "\t");
    settle(&mut editor).await;
    assert_eq!(editor.get_text(), "dist/");
    assert!(!editor.is_showing_autocomplete());
    send(&mut editor, "\x1b[45;5u");
    assert_eq!(editor.get_text(), "di");
}

#[tokio::test]
async fn refreshes_picker_after_ctrl_w_before_tab() {
    let (mut editor, _) = editor();
    editor.set_autocomplete_provider(stale_command_provider());
    editor.set_text("/cmd re");
    send(&mut editor, "\t");
    flush_with_debounce(&mut editor).await;
    assert!(editor.is_showing_autocomplete());

    send(&mut editor, "\x17");
    flush_with_debounce(&mut editor).await;
    send(&mut editor, "\t");
    assert_eq!(editor.get_text(), "/cmd repo");
}

#[tokio::test]
async fn refreshes_picker_after_undo_before_tab() {
    let (mut editor, _) = editor();
    editor.set_autocomplete_provider(stale_command_provider());
    for character in ["/", "c", "m", "d", " ", "r", "e"] {
        send(&mut editor, character);
    }
    flush_with_debounce(&mut editor).await;
    assert!(editor.is_showing_autocomplete());

    send(&mut editor, "\x1b[45;5u");
    flush_with_debounce(&mut editor).await;
    assert_eq!(editor.get_text(), "/cmd");
    send(&mut editor, "\t");
    assert_eq!(editor.get_text(), "/cmd");
}

#[tokio::test]
async fn refreshes_picker_after_home_before_tab() {
    let (mut editor, _) = editor();
    editor.set_autocomplete_provider(provider(Rc::new(|lines, _line, cursor_col, _options| {
        let before = lines[0].slice(0, cursor_col);
        if before.starts_with("/") {
            immediate(Some(AutocompleteSuggestions {
                items: vec![AutocompleteItem::new("help", "help")],
                prefix: before,
            }))
        } else {
            immediate(None)
        }
    })));
    for character in ["/", "h", "e"] {
        send(&mut editor, character);
    }
    flush_with_debounce(&mut editor).await;
    assert!(editor.is_showing_autocomplete());

    send(&mut editor, "\x01");
    flush_with_debounce(&mut editor).await;
    assert!(!editor.is_showing_autocomplete());
    send(&mut editor, "\t");
    flush_with_debounce(&mut editor).await;
    assert_eq!(editor.get_text(), "/he");
}

#[tokio::test]
async fn refreshes_picker_after_end_and_word_moves_before_tab() {
    for (line, movement) in [("/he ", "\x05"), ("/he help", "\x1b[1;5C")] {
        let (mut editor, _) = editor();
        editor.set_autocomplete_provider(provider(Rc::new(|lines, _line, cursor_col, _options| {
            let before = lines[0].slice(0, cursor_col);
            if before == "/he" {
                immediate(Some(AutocompleteSuggestions {
                    items: vec![AutocompleteItem::new("help", "help")],
                    prefix: before,
                }))
            } else {
                immediate(None)
            }
        })));
        editor.set_text(line);
        send(&mut editor, "\x01");
        for _ in 0..3 {
            send(&mut editor, "\x1b[C");
        }
        send(&mut editor, "\t");
        flush_with_debounce(&mut editor).await;
        assert!(editor.is_showing_autocomplete());

        send(&mut editor, movement);
        flush_with_debounce(&mut editor).await;
        assert!(!editor.is_showing_autocomplete());
        send(&mut editor, "\t");
        flush_with_debounce(&mut editor).await;
        assert_eq!(editor.get_text(), line);
    }
}

#[tokio::test]
async fn slash_path_completion_does_not_submit_the_command() {
    let (mut editor, _) = editor();
    let submitted = Rc::new(RefCell::new(Vec::<JsString>::new()));
    let submitted_sink = Rc::clone(&submitted);
    editor.on_submit = Some(Rc::new(move |text: &JsString| {
        submitted_sink.borrow_mut().push(text.clone());
    }));
    editor.set_autocomplete_provider(provider(Rc::new(|lines, cursor_line, cursor_col, _options| {
        let Some(line) = lines.get(cursor_line) else {
            return immediate(None);
        };
        let before = line.slice(0, cursor_col);
        let Some(argument) = before.strip_prefix("/open ") else {
            return immediate(None);
        };
        if !argument.starts_with("/tm") {
            return immediate(None);
        }
        immediate(Some(AutocompleteSuggestions {
            items: vec![
                AutocompleteItem::new("/tmp/file.txt", "file.txt"),
                AutocompleteItem::new("/tmp/folder/", "folder/"),
            ],
            prefix: argument,
        }))
    })));
    editor.set_text("/open /tm");
    send(&mut editor, "\t");
    flush_with_debounce(&mut editor).await;
    assert!(editor.is_showing_autocomplete());

    send(&mut editor, "\r");

    assert_eq!(editor.get_text(), "/open /tmp/file.txt");
    assert!(submitted.borrow().is_empty());
}

#[tokio::test]
async fn refreshes_picker_after_page_scroll_before_tab() {
    let (mut editor, _) = editor();
    editor.set_autocomplete_provider(provider(Rc::new(|lines, cursor_line, cursor_col, _options| {
        let Some(line) = lines.get(cursor_line) else {
            return immediate(None);
        };
        let before = line.slice(0, cursor_col);
        if before == "/cmd re" {
            immediate(Some(AutocompleteSuggestions {
                items: vec![
                    AutocompleteItem::new("repo", "repo"),
                    AutocompleteItem::new("remote", "remote"),
                ],
                prefix: before,
            }))
        } else {
            immediate(None)
        }
    })));
    let text = std::iter::repeat_n("context", 12)
        .chain(["/cmd re"])
        .collect::<Vec<_>>()
        .join("\n");
    editor.set_text(text.as_str());
    rendered(&mut editor);
    send(&mut editor, "\t");
    flush_with_debounce(&mut editor).await;
    assert!(editor.is_showing_autocomplete());

    send(&mut editor, "\x1b[5~");
    flush_with_debounce(&mut editor).await;

    assert!(!editor.is_showing_autocomplete());
    send(&mut editor, "\t");
    flush_with_debounce(&mut editor).await;
    assert_eq!(editor.get_text(), text);
}
