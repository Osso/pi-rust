//! Ported from `packages/tui/test/editor.test.ts` (`Autocomplete`, the
//! autocomplete paste case, and `undoes autocomplete`).

use crate::shared_editor_host as editor_host;

use pi_js_compat::js_json::JsString;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use editor_host::{editor, send};
use pi_tui::autocomplete::{
    AutocompleteFuture, AutocompleteItem, AutocompleteOptions, AutocompleteProvider, AutocompleteSuggestions,
    CombinedAutocompleteProvider, CommandEntry, CompletionResult, SlashCommand,
};
use pi_tui::components::editor::Editor;

fn apply_completion(
    lines: &[JsString],
    cursor_line: usize,
    cursor_col: usize,
    item: &AutocompleteItem,
    prefix: &JsString,
) -> CompletionResult {
    let line = lines.get(cursor_line).cloned().unwrap_or_default();
    let before = line.slice(0, cursor_col - prefix.len());
    let after = line.slice(cursor_col, line.len());
    let mut new_lines = lines.to_vec();
    new_lines[cursor_line] = before + &item.value + after;
    CompletionResult {
        lines: new_lines,
        cursor_line,
        cursor_col: cursor_col - prefix.len() + item.value.len(),
    }
}

type SuggestionsFn = Rc<dyn Fn(Vec<JsString>, usize, usize, AutocompleteOptions) -> AutocompleteFuture>;
type ShouldTriggerFn = Rc<dyn Fn(&[JsString], usize, usize) -> bool>;

struct MockProvider {
    triggers: Vec<JsString>,
    should_trigger: Option<ShouldTriggerFn>,
    suggestions: SuggestionsFn,
}

impl AutocompleteProvider for MockProvider {
    fn trigger_characters(&self) -> Vec<JsString> {
        self.triggers.clone()
    }

    fn should_trigger_file_completion(
        &self,
        lines: &[JsString],
        cursor_line: usize,
        cursor_col: usize,
    ) -> Option<bool> {
        self.should_trigger
            .as_ref()
            .map(|should_trigger| should_trigger(lines, cursor_line, cursor_col))
    }

    fn get_suggestions(
        self: Rc<Self>,
        lines: Vec<JsString>,
        cursor_line: usize,
        cursor_col: usize,
        options: AutocompleteOptions,
    ) -> AutocompleteFuture {
        (self.suggestions)(lines, cursor_line, cursor_col, options)
    }

    fn apply_completion(
        &self,
        lines: &[JsString],
        cursor_line: usize,
        cursor_col: usize,
        item: &AutocompleteItem,
        prefix: &JsString,
    ) -> CompletionResult {
        apply_completion(lines, cursor_line, cursor_col, item, prefix)
    }
}

fn provider(suggestions: SuggestionsFn) -> Rc<dyn AutocompleteProvider> {
    Rc::new(MockProvider {
        triggers: Vec::new(),
        should_trigger: None,
        suggestions,
    })
}

fn immediate(suggestions: Option<AutocompleteSuggestions>) -> AutocompleteFuture {
    Box::pin(async move { suggestions })
}

async fn settle(editor: &mut Editor) {
    editor.poll_autocomplete().await;
}

fn rendered(editor: &mut Editor) -> JsString {
    use pi_tui::tui::Component;
    JsString::join(
        editor
            .render(80)
            .into_iter()
            .map(|line| pi_tui::utils::strip_terminal_sequences(&line)),
        "\n",
    )
}

async fn slash_argument_case(typed: &str, arguments: Vec<&str>, selected_exact: bool) -> JsString {
    let (mut editor, _) = editor();
    let arguments: Vec<JsString> = arguments.into_iter().map(JsString::from).collect();
    let mock = provider(Rc::new(move |lines, _line, cursor_col, _options| {
        let before = lines[0].slice(0, cursor_col);
        let Some(argument_text) = before.strip_prefix("/argtest ") else {
            return immediate(None);
        };
        let filtered: Vec<AutocompleteItem> = arguments
            .iter()
            .filter(|value| {
                if selected_exact {
                    **value == argument_text || value.starts_with(&argument_text)
                } else {
                    value.starts_with(&argument_text)
                }
            })
            .map(|value| AutocompleteItem::new(value.clone(), value.clone()))
            .collect();
        if filtered.is_empty() {
            return immediate(None);
        }
        immediate(Some(AutocompleteSuggestions {
            items: filtered,
            prefix: argument_text,
        }))
    }));
    editor.set_autocomplete_provider(mock);
    for ch in typed.chars() {
        send(&mut editor, ch.to_string());
    }
    settle(&mut editor).await;
    assert!(editor.is_showing_autocomplete(), "expected menu for {typed}");
    send(&mut editor, "\r");
    editor.get_text()
}

fn stale_command_provider() -> Rc<dyn AutocompleteProvider> {
    provider(Rc::new(|lines, _line, cursor_col, _options| {
        let before = lines[0].slice(0, cursor_col);
        if !before.starts_with("/") {
            return immediate(None);
        }
        if let Some(space) = before.find(" ") {
            return immediate(Some(AutocompleteSuggestions {
                items: vec![
                    AutocompleteItem::new("repo", "repo"),
                    AutocompleteItem::new("remote", "remote"),
                ],
                prefix: before.slice(space + 1, before.len()),
            }));
        }
        immediate(Some(AutocompleteSuggestions {
            items: vec![AutocompleteItem::new("/cmd", "cmd")],
            prefix: before,
        }))
    }))
}

async fn flush_with_debounce(editor: &mut Editor) {
    tokio::time::sleep(Duration::from_millis(50)).await;
    settle(editor).await;
}

#[path = "editor_autocomplete/part_1.rs"]
mod part_1;

#[path = "editor_autocomplete/part_2.rs"]
mod part_2;
