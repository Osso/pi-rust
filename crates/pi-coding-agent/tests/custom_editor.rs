use std::{cell::RefCell, rc::Rc};

use pi_coding_agent::{
    core::keybindings::KeybindingsManager,
    modes::interactive::components::custom_editor::{CustomEditor, CustomEditorOptions},
};
use pi_js_compat::js_json::JsString;
use pi_tui::{
    Component, EditorComponent,
    components::editor::{EditorFixedCell, EditorHost, EditorTheme},
};
use serde_json::{Value, json};

struct Host;
impl EditorHost for Host {
    fn terminal_rows(&self) -> usize {
        24
    }
    fn request_render(&self) {}
    fn create_fixed_cell(&self) -> Rc<dyn EditorFixedCell> {
        Rc::new(Self)
    }
}
impl EditorFixedCell for Host {
    fn place(&self, _: i64, _: i64) {}
    fn clear(&self) {}
    fn update(&self, _: &JsString) -> bool {
        false
    }
}

struct FixedProvider {
    prefix: JsString,
    items: Vec<pi_tui::autocomplete::AutocompleteItem>,
}

impl pi_tui::autocomplete::AutocompleteProvider for FixedProvider {
    fn get_suggestions(
        self: Rc<Self>,
        _lines: Vec<JsString>,
        _cursor_line: usize,
        _cursor_col: usize,
        _options: pi_tui::autocomplete::AutocompleteOptions,
    ) -> pi_tui::autocomplete::AutocompleteFuture {
        let suggestions = pi_tui::autocomplete::AutocompleteSuggestions {
            items: self.items.clone(),
            prefix: self.prefix.clone(),
        };
        Box::pin(async move { Some(suggestions) })
    }

    fn apply_completion(
        &self,
        lines: &[JsString],
        cursor_line: usize,
        cursor_col: usize,
        item: &pi_tui::autocomplete::AutocompleteItem,
        prefix: &JsString,
    ) -> pi_tui::autocomplete::CompletionResult {
        let line = lines.get(cursor_line).cloned().unwrap_or_default();
        let start = cursor_col.saturating_sub(prefix.len());
        let replacement = line.slice(0, start) + &item.value + " " + line.slice(cursor_col, line.len());
        let mut lines = lines.to_vec();
        if let Some(line) = lines.get_mut(cursor_line) {
            *line = replacement;
        }
        pi_tui::autocomplete::CompletionResult {
            lines,
            cursor_line,
            cursor_col: start + item.value.len() + 1,
        }
    }
}

fn new_editor(bindings: &Value) -> CustomEditor {
    let config = bindings
        .as_object()
        .unwrap()
        .iter()
        .map(|(action, keys)| {
            (
                JsString::from(action.as_str()),
                keys.as_array()
                    .unwrap()
                    .iter()
                    .map(|key| JsString::from(key.as_str().unwrap()))
                    .collect(),
            )
        })
        .collect();
    CustomEditor::new(
        Rc::new(Host),
        EditorTheme::plain(),
        KeybindingsManager::new(config, None),
        Default::default(),
    )
    .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn follow_up_confirms_autocomplete_before_queuing() {
    use pi_tui::autocomplete::AutocompleteItem;

    let mut slash = new_editor(&json!({"app.message.followUp":["alt+enter"]}));
    slash.set_text(&"/pro".into());
    slash.set_autocomplete_provider(Rc::new(FixedProvider {
        prefix: "/pro".into(),
        items: vec![AutocompleteItem::new("/proof", "proof")],
    }));
    let slash_followups = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&slash_followups);
    slash.on_action(
        "app.message.followUp",
        Rc::new(move || {
            recorded.borrow_mut().push(());
            true
        }),
    );
    slash.handle_input(&"\t".into());
    slash.editor_mut().poll_autocomplete().await;
    assert!(slash.editor().is_showing_autocomplete());
    slash.handle_input(&"\x1b\r".into());
    assert_eq!(slash.get_text(), "/proof ");
    assert_eq!(slash_followups.borrow().len(), 1);

    let mut file = new_editor(&json!({"app.message.followUp":["alt+enter"]}));
    file.set_text(&"check ".into());
    file.set_autocomplete_provider(Rc::new(FixedProvider {
        prefix: "@src/fo".into(),
        items: vec![AutocompleteItem::new("@src/foo.ts", "src/foo.ts")],
    }));
    let file_followups = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&file_followups);
    file.on_action(
        "app.message.followUp",
        Rc::new(move || {
            recorded.borrow_mut().push(());
            true
        }),
    );
    for character in "@src/fo".chars() {
        file.handle_input(&JsString::from(character.to_string()));
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    file.editor_mut().poll_autocomplete().await;
    assert!(file.editor().is_showing_autocomplete());
    file.handle_input(&"\x1b\r".into());
    assert_eq!(file.get_text(), "check @src/foo.ts ");
    assert!(file_followups.borrow().is_empty());
    file.handle_input(&"\x1b\r".into());
    assert_eq!(file_followups.borrow().len(), 1);
}

#[test]
fn empty_control_db_option_does_not_open_a_database() {
    let directory = tempfile::tempdir().unwrap();
    let legacy = directory.path().join("legacy.json");
    std::fs::write(&legacy, r#"["legacy"]"#).unwrap();
    let editor = CustomEditor::new(
        Rc::new(Host),
        EditorTheme::plain(),
        KeybindingsManager::new(Default::default(), None),
        CustomEditorOptions {
            prompt_history_control_db_path: Some(JsString::default()),
            legacy_prompt_history_path: Some(JsString::from(legacy.display().to_string())),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        editor.get_history().is_empty(),
        "empty path disables legacy migration in frozen constructor"
    );
}
