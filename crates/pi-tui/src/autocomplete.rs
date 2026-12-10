//! Combined slash-command and file-path autocomplete.
//!
//! Ported from `packages/tui/src/autocomplete.ts`. Cursor positions are UTF-16
//! code-unit offsets, including positions inside surrogate pairs.
//! Path handling reproduces Node's POSIX `path.join`/`dirname`/`basename`
//! normalization, and fd is invoked with the same argument order as the source.

use std::fs;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::OnceLock;

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::collator::locale_compare_utf16;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_fs::exists_sync;
use pi_js_compat::string::{is_js_whitespace_char, is_js_whitespace_unit};
use regex::Regex;
use tokio::io::AsyncReadExt;

use crate::fuzzy::fuzzy_filter;
use crate::text_units::scalar_values;
use crate::unicode_tables::is_cjk_break;

mod fd;
mod file_suggestions;
mod paths;
mod tokens;
use fd::walk_directory_with_fd;
use paths::{
    clamp_boundary, compare_suggestions, normalize_slice_index, posix_join, relative_completion_path,
    relative_project_scope,
};
use tokens::{
    CompletionTarget, build_completion_value, build_fd_path_query, completion_needs_quotes, extract_at_prefix,
    extract_path_prefix, matching_token_suffix_length, parse_path_prefix, to_display_path,
};

pub use paths::{posix_basename, posix_dirname};

const CJK_PUNCTUATION_EXCEPTIONS: &str = "，．：；！？（）［］｛｝“”‘’…—";

/// One completion candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutocompleteItem {
    pub value: JsString,
    pub label: JsString,
    pub description: Option<JsString>,
}

impl AutocompleteItem {
    pub fn new(value: impl Into<JsString>, label: impl Into<JsString>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            description: None,
        }
    }
}

/// Callback supplying argument completions for a slash command.
pub type ArgumentCompletions = Box<dyn Fn(&JsString) -> Option<Vec<AutocompleteItem>> + Send + Sync>;

/// A slash command, optionally supplying argument completions.
#[derive(Default)]
pub struct SlashCommand {
    pub name: JsString,
    pub description: Option<JsString>,
    pub argument_hint: Option<JsString>,
    pub get_argument_completions: Option<ArgumentCompletions>,
}

impl SlashCommand {
    pub fn new(name: impl Into<JsString>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }
}

/// A command table entry: either a slash command or a plain completion item.
pub enum CommandEntry {
    Command(SlashCommand),
    Item(AutocompleteItem),
}

impl CommandEntry {
    fn name(&self) -> &JsString {
        match self {
            CommandEntry::Command(command) => &command.name,
            CommandEntry::Item(item) => &item.value,
        }
    }
}

fn display_hint(hint: &JsString) -> Option<JsString> {
    let last = hint.units().iter().rposition(|unit| !matches!(unit, 0x0d | 0x0a))?;
    Some(hint.slice(0, last + 1))
}

/// Suggestions for the current cursor position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutocompleteSuggestions {
    pub items: Vec<AutocompleteItem>,
    pub prefix: JsString,
}

/// Options for [`CombinedAutocompleteProvider::get_suggestions`].
#[derive(Default)]
pub struct SuggestionsOptions<'a> {
    /// Cancellation signal for the autocomplete request.
    pub signal: Option<&'a AbortSignal>,
    /// Force path extraction even when the text does not look path-like.
    pub force: bool,
}

/// Result of applying a completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionResult {
    pub lines: Vec<JsString>,
    pub cursor_line: usize,
    pub cursor_col: usize,
}

/// Future returned by [`AutocompleteProvider::get_suggestions`].
pub type AutocompleteFuture = Pin<Box<dyn Future<Output = Option<AutocompleteSuggestions>>>>;

/// Options passed to a provider request.
#[derive(Clone, Debug)]
pub struct AutocompleteOptions {
    pub signal: AbortSignal,
    pub force: bool,
}

/// Pluggable completion provider, mapping the source's `AutocompleteProvider`.
pub trait AutocompleteProvider {
    fn trigger_characters(&self) -> Vec<JsString> {
        Vec::new()
    }

    fn should_trigger_file_completion(
        &self,
        _lines: &[JsString],
        _cursor_line: usize,
        _cursor_col: usize,
    ) -> Option<bool> {
        None
    }

    fn get_suggestions(
        self: Rc<Self>,
        lines: Vec<JsString>,
        cursor_line: usize,
        cursor_col: usize,
        options: AutocompleteOptions,
    ) -> AutocompleteFuture;

    fn apply_completion(
        &self,
        lines: &[JsString],
        cursor_line: usize,
        cursor_col: usize,
        item: &AutocompleteItem,
        prefix: &JsString,
    ) -> CompletionResult;
}

/// Combined provider handling both slash commands and file paths.
pub struct CombinedAutocompleteProvider {
    commands: Vec<CommandEntry>,
    base_path: JsString,
    fd_path: Option<JsString>,
}

impl CombinedAutocompleteProvider {
    pub fn new(commands: Vec<CommandEntry>, base_path: impl Into<JsString>, fd_path: Option<JsString>) -> Self {
        Self {
            commands,
            base_path: base_path.into(),
            fd_path,
        }
    }

    pub async fn get_suggestions(
        &self,
        lines: &[JsString],
        cursor_line: usize,
        cursor_col: usize,
        options: SuggestionsOptions<'_>,
    ) -> Option<AutocompleteSuggestions> {
        let current_line = lines.get(cursor_line).cloned().unwrap_or_default();
        let cursor = clamp_boundary(&current_line, cursor_col);
        let text_before_cursor = current_line.slice(0, cursor);

        if let Some(at_prefix) = extract_at_prefix(&text_before_cursor) {
            let parsed = parse_path_prefix(&at_prefix);
            let suggestions = self
                .get_fuzzy_file_suggestions(&parsed.raw_prefix, parsed.is_quoted_prefix, options.signal)
                .await;
            if suggestions.is_empty() {
                return None;
            }
            return Some(AutocompleteSuggestions {
                items: suggestions,
                prefix: at_prefix,
            });
        }

        let command_text = text_before_cursor.trim_start();
        if command_text.starts_with("/") {
            if let Some(space_index) = command_text.find(" ") {
                if let Some(suggestions) = self.command_argument_suggestions(&command_text, space_index) {
                    return suggestions;
                }
                if !options.force {
                    return None;
                }
            } else {
                return self.command_name_suggestions(&command_text);
            }
        }

        let path_match = extract_path_prefix(&text_before_cursor, options.force)?;
        let suggestions = self.get_file_suggestions(&path_match, CompletionTarget::for_lines(lines));
        if suggestions.is_empty() {
            return None;
        }
        Some(AutocompleteSuggestions {
            items: suggestions,
            prefix: path_match,
        })
    }

    // Outer None means the command has no argument completer; inner None means it returned no matches.
    fn command_argument_suggestions(
        &self,
        command_text: &JsString,
        space_index: usize,
    ) -> Option<Option<AutocompleteSuggestions>> {
        let command_name = command_text.slice(1, space_index);
        let argument_text = command_text.slice(space_index + 1, command_text.len());
        let command = self.commands.iter().find(|command| *command.name() == command_name);
        if let Some(CommandEntry::Command(command)) = command
            && let Some(completions) = &command.get_argument_completions
        {
            let argument_suggestions = completions(&argument_text);
            if argument_suggestions.as_ref().is_none_or(std::vec::Vec::is_empty) {
                return Some(None);
            }
            return Some(Some(AutocompleteSuggestions {
                items: argument_suggestions.unwrap_or_default(),
                prefix: argument_text,
            }));
        }
        None
    }

    fn command_name_suggestions(&self, text_before_cursor: &JsString) -> Option<AutocompleteSuggestions> {
        let prefix = text_before_cursor.slice(1, text_before_cursor.len());
        let command_items: Vec<CommandItem> = self
            .commands
            .iter()
            .map(|command| {
                let (description, hint) = match command {
                    CommandEntry::Command(command) => (
                        command.description.as_ref(),
                        command.argument_hint.as_ref().and_then(display_hint),
                    ),
                    CommandEntry::Item(item) => (item.description.as_ref(), None),
                };
                let description = description.cloned().unwrap_or_default();
                let full_description = match hint {
                    Some(hint) if description.is_empty() => hint,
                    Some(hint) => hint + " — " + &description,
                    None => description,
                };
                CommandItem {
                    name: command.name().clone(),
                    description: if full_description.is_empty() {
                        None
                    } else {
                        Some(full_description)
                    },
                }
            })
            .collect();

        let filtered = fuzzy_filter(&command_items, prefix, |item| vec![item.name.clone()]);
        if filtered.is_empty() {
            return None;
        }
        let items = filtered
            .into_iter()
            .map(|item| AutocompleteItem {
                value: item.name.clone(),
                label: item.name,
                description: item.description,
            })
            .collect();
        Some(AutocompleteSuggestions {
            items,
            prefix: text_before_cursor.clone(),
        })
    }

    pub fn apply_completion(
        &self,
        lines: &[JsString],
        cursor_line: usize,
        cursor_col: usize,
        item: &AutocompleteItem,
        prefix: &JsString,
    ) -> CompletionResult {
        let current_line = lines.get(cursor_line).cloned().unwrap_or_default();
        let prefix_end = cursor_col as i128 - prefix.len() as i128;
        let before_end = normalize_slice_index(current_line.len(), prefix_end);
        let before_prefix = current_line.slice(0, before_end);
        let after_cursor = current_line.slice(clamp_boundary(&current_line, cursor_col), current_line.len());

        let overlap = matching_token_suffix_length(&item.value, &after_cursor, prefix, &before_prefix);
        let adjusted_after_cursor = after_cursor.slice(overlap, after_cursor.len());

        if is_slash_completion(prefix, &before_prefix) {
            return apply_slash_completion(lines, cursor_line, item, &before_prefix, &adjusted_after_cursor);
        }

        let is_directory = item.label.ends_with("/");
        let has_trailing_quote = item.value.ends_with("\"");
        let cursor_offset = if is_directory && has_trailing_quote {
            item.value.len() - 1
        } else {
            item.value.len()
        };

        if prefix.starts_with("@") {
            let suffix = if is_directory { "" } else { " " };
            let new_line = before_prefix.clone() + &item.value + suffix + &adjusted_after_cursor;
            let new_lines = replace_completion_line(lines, cursor_line, new_line);
            return CompletionResult {
                lines: new_lines,
                cursor_line,
                cursor_col: before_prefix.len() + cursor_offset + suffix.len(),
            };
        }

        let text_before_cursor = current_line.slice(0, clamp_boundary(&current_line, cursor_col));
        let new_line = before_prefix.clone() + &item.value + &adjusted_after_cursor;
        let new_lines = replace_completion_line(lines, cursor_line, new_line);

        if text_before_cursor.contains("/") && text_before_cursor.contains(" ") {
            return CompletionResult {
                lines: new_lines,
                cursor_line,
                cursor_col: before_prefix.len() + cursor_offset,
            };
        }

        CompletionResult {
            lines: new_lines,
            cursor_line,
            cursor_col: before_prefix.len() + cursor_offset,
        }
    }

    pub fn should_trigger_file_completion(&self, lines: &[JsString], cursor_line: usize, cursor_col: usize) -> bool {
        let current_line = lines.get(cursor_line).cloned().unwrap_or_default();
        let text_before_cursor = current_line.slice(0, clamp_boundary(&current_line, cursor_col));
        let trimmed = text_before_cursor.trim_start();
        let typing_slash_command = trimmed.starts_with("/") && !trimmed.contains(" ");
        !typing_slash_command
    }
}

fn is_slash_completion(prefix: &JsString, before_prefix: &JsString) -> bool {
    prefix.starts_with("/") && before_prefix.trim().is_empty() && !prefix.slice(1, prefix.len()).contains("/")
}

fn apply_slash_completion(
    lines: &[JsString],
    cursor_line: usize,
    item: &AutocompleteItem,
    before_prefix: &JsString,
    adjusted_after_cursor: &JsString,
) -> CompletionResult {
    let remainder_start = adjusted_after_cursor
        .units()
        .iter()
        .position(|unit| is_js_whitespace_unit(*unit))
        .unwrap_or(adjusted_after_cursor.len());
    let remainder = adjusted_after_cursor.slice(remainder_start, adjusted_after_cursor.len());
    let separator = if remainder.starts_with(" ") { "" } else { " " };
    let new_line = before_prefix.clone() + "/" + &item.value + separator + &remainder;
    let new_lines = replace_completion_line(lines, cursor_line, new_line);
    CompletionResult {
        lines: new_lines,
        cursor_line,
        cursor_col: before_prefix.len() + item.value.len() + 2,
    }
}

fn replace_completion_line(lines: &[JsString], cursor_line: usize, new_line: JsString) -> Vec<JsString> {
    let mut new_lines = lines.to_vec();
    if let Some(line) = new_lines.get_mut(cursor_line) {
        *line = new_line;
    }
    new_lines
}

#[derive(Clone)]
struct CommandItem {
    name: JsString,
    description: Option<JsString>,
}

struct ScopedQuery {
    base_dir: JsString,
    query: JsString,
    display_base: JsString,
}

struct FdEntry {
    path: JsString,
    is_directory: bool,
}

impl AutocompleteProvider for CombinedAutocompleteProvider {
    fn get_suggestions(
        self: Rc<Self>,
        lines: Vec<JsString>,
        cursor_line: usize,
        cursor_col: usize,
        options: AutocompleteOptions,
    ) -> AutocompleteFuture {
        Box::pin(async move {
            CombinedAutocompleteProvider::get_suggestions(
                &self,
                &lines,
                cursor_line,
                cursor_col,
                SuggestionsOptions {
                    signal: Some(&options.signal),
                    force: options.force,
                },
            )
            .await
        })
    }

    fn should_trigger_file_completion(
        &self,
        lines: &[JsString],
        cursor_line: usize,
        cursor_col: usize,
    ) -> Option<bool> {
        Some(CombinedAutocompleteProvider::should_trigger_file_completion(
            self,
            lines,
            cursor_line,
            cursor_col,
        ))
    }

    fn apply_completion(
        &self,
        lines: &[JsString],
        cursor_line: usize,
        cursor_col: usize,
        item: &AutocompleteItem,
        prefix: &JsString,
    ) -> CompletionResult {
        CombinedAutocompleteProvider::apply_completion(self, lines, cursor_line, cursor_col, item, prefix)
    }
}
