//! Ported from `packages/tui/src/components/editor.ts`.
//!
//! The editor owns its buffer, cursor, history, kill ring, undo stack, paste
//! registry, and autocomplete UI. Timer-driven behavior (`setInterval` in the
//! source) is driver-owned: call [`Editor::poll_working`] at the animation
//! deadline. Autocomplete drivers use [`Editor::next_autocomplete_poll_at`]
//! and [`Editor::poll_autocomplete_request`] to advance requests without
//! holding an editor borrow across an await.

mod prompt;

mod layout;

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::LazyLock;
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use crate::editor_columns::max_cursor_column;
use crate::grapheme_boundary::grapheme_start_at;
use crate::paste_control_keys::{decode_pasted_control_keys, is_terminal_control_unit};
use crate::text_units::{clear, grapheme_ranges, remove_first, repeat, scalar_values};
use crate::typed_text::decode_typed_text;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_regex::{JsCaptures, JsRegex as Regex};

use crate::autocomplete::{AutocompleteItem, AutocompleteOptions, AutocompleteProvider, AutocompleteSuggestions};
use crate::components::editor_history_search::{highlight_history_search_match, history_search_preview_line};
use crate::components::loader::{
    DEFAULT_FRAMES as DEFAULT_PROMPT_FRAMES, DEFAULT_INTERVAL_MS as DEFAULT_PROMPT_INTERVAL_MS, LoaderIndicatorOptions,
};
use crate::components::select_list::{SelectItem, SelectList, SelectListLayoutOptions, SelectListTheme};
use crate::components::text::StyleFn;
use crate::keybindings::{KeybindingsManager, get_keybindings};
use crate::keys::matches_key;
use crate::kill_ring::KillRing;
use crate::tui::{CURSOR_MARKER, Component, FixedCell, Focusable, TuiRenderer};
use crate::undo_stack::UndoStack;
use crate::unicode_tables::is_cjk_break;
use crate::utils::{is_whitespace_char, slice_by_column, truncate_to_width, truncate_to_width_with, visible_width};
use crate::word_navigation::{WordNavigationOptions, WordSegment, find_word_backward, find_word_forward};

mod autocomplete;
mod cursor_motion;
mod history;
mod key_handling;
mod line_editing;
mod paste_markers;
mod text_input;
mod word_wrap;
mod yank_undo;

use paste_markers::{
    expand_registered_paste_markers, is_paste_marker, merge_paste_markers, merge_word_paste_markers, paste_marker,
};
use word_wrap::{split_text_segments, wrap_overflowing_line};

pub use word_wrap::word_wrap_line;

static PASTE_MARKER_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[paste #(\d+)( (\+\d+ lines|\d+ chars))?\]").expect("paste marker regex"));
static PASTE_MARKER_SINGLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[paste #(\d+)( (\+\d+ lines|\d+ chars))?\]$").expect("single paste marker regex"));

const ATTACHMENT_AUTOCOMPLETE_DEBOUNCE_MS: u64 = 20;
const DEFAULT_AUTOCOMPLETE_TRIGGER_CHARACTERS: [&str; 2] = ["@", "#"];
const HISTORY_SEARCH_MAX_RENDERED_ROWS: usize = 20;

/// One grapheme or word segment with its UTF-16 unit offset in the source line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextSegment {
    pub text: JsString,
    pub index: usize,
}

/// One word-wrap chunk with UTF-16 unit offsets into the original line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextChunk {
    pub text: JsString,
    pub start_index: usize,
    pub end_index: usize,
}

impl TextChunk {
    fn cursor_offset(&self, column: usize, last_chunk: bool) -> Option<usize> {
        let offset = column.checked_sub(self.start_index)?;
        if last_chunk {
            Some(offset)
        } else {
            (column < self.end_index).then(|| offset.min(self.text.len()))
        }
    }
}

/// Editor colors and prompt prefix.
#[derive(Clone)]
pub struct EditorTheme {
    pub border_color: StyleFn,
    pub prompt_prefix: Option<StyleFn>,
    pub select_list: SelectListTheme,
}

impl EditorTheme {
    /// Identity theme used by tests and unstyled callers.
    pub fn plain() -> Self {
        let identity: StyleFn = Rc::new(|text: &JsString| text.clone());
        Self {
            border_color: identity,
            prompt_prefix: None,
            select_list: SelectListTheme::plain(),
        }
    }
}

/// Editor construction options.
#[derive(Clone, Copy, Debug, Default)]
pub struct EditorOptions {
    pub padding_x: Option<usize>,
    pub autocomplete_max_visible: Option<usize>,
}

/// Error raised by invalid editor configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorError(String);

impl fmt::Display for EditorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for EditorError {}

/// Minimal fixed-cell surface used by the editor prompt.
pub trait EditorFixedCell {
    fn place(&self, row: i64, col: i64);
    fn clear(&self);
    fn update(&self, value: &JsString) -> bool;
}

impl EditorFixedCell for FixedCell {
    fn place(&self, row: i64, col: i64) {
        FixedCell::place(self, row, col);
    }

    fn clear(&self) {
        FixedCell::clear(self);
    }

    fn update(&self, value: &JsString) -> bool {
        FixedCell::update(self, value)
    }
}

/// TUI operations the editor needs.
pub trait EditorHost {
    fn terminal_rows(&self) -> usize;
    fn request_render(&self);
    fn create_fixed_cell(&self) -> Rc<dyn EditorFixedCell>;
}

impl EditorHost for Rc<TuiRenderer> {
    fn terminal_rows(&self) -> usize {
        crate::tui::TuiExt::terminal(self.as_ref()).borrow().rows()
    }

    fn request_render(&self) {
        crate::tui::TuiExt::request_render(self.as_ref(), false);
    }

    fn create_fixed_cell(&self) -> Rc<dyn EditorFixedCell> {
        Rc::new(TuiRenderer::create_fixed_cell(self))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EditorState {
    lines: Vec<JsString>,
    cursor_line: usize,
    cursor_col: usize,
}

impl EditorState {
    fn empty() -> Self {
        Self {
            lines: vec![JsString::default()],
            cursor_line: 0,
            cursor_col: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LayoutLine {
    text: JsString,
    cursor_pos: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VisualLine {
    logical_line: usize,
    start_col: usize,
    length: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LastAction {
    Kill,
    Yank,
    TypeWord,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JumpMode {
    Forward,
    Backward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutocompleteState {
    Regular,
    Force,
}

/// Result of confirming the selected autocomplete suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutocompleteConfirm {
    None,
    Applied,
    Submit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorPlacement {
    Start,
    End,
}

/// The editor text and cursor that the visible suggestion list was computed for.
#[derive(Clone)]
struct AutocompleteListSource {
    text: JsString,
    cursor_line: usize,
    cursor_col: usize,
}

struct PendingAutocomplete {
    request_id: u64,
    controller: pi_js_compat::abort::AbortController,
    snapshot_text: JsString,
    snapshot_line: usize,
    snapshot_col: usize,
    options: AutocompleteOptions,
    explicit_tab: bool,
    future: Pin<Box<dyn Future<Output = Option<AutocompleteSuggestions>>>>,
}

struct DeferredAutocomplete {
    start_token: u64,
    deadline: Instant,
    options: AutocompleteRequestOptions,
}

/// Autocomplete request options, mapping the source's `{ signal, force }`.
#[derive(Clone, Copy)]
struct AutocompleteRequestOptions {
    force: bool,
    explicit_tab: bool,
}

/// Editor text callback.
pub type EditorCallback = Rc<dyn Fn(&JsString)>;

/// The prompt editor.
pub struct Editor {
    state: EditorState,
    focused: bool,
    tui: Rc<dyn EditorHost>,
    theme: EditorTheme,
    padding_x: usize,
    prompt_prefix_fn: StyleFn,
    prompt_cell: Rc<dyn EditorFixedCell>,
    working: bool,
    working_frames: Vec<JsString>,
    working_interval_ms: u64,
    working_frame: usize,
    working_next_frame_at: Option<Instant>,
    prompt_position: Option<(i64, i64)>,
    screen_origin: Option<(i64, i64)>,
    last_width: usize,
    scroll_offset: usize,
    border_color: StyleFn,
    autocomplete_provider: Option<Rc<dyn AutocompleteProvider>>,
    autocomplete_trigger_characters: Vec<JsString>,
    autocomplete_trigger_pattern: Regex,
    autocomplete_debounce_pattern: Regex,
    autocomplete_list: Option<SelectList>,
    autocomplete_state: Option<AutocompleteState>,
    autocomplete_prefix: JsString,
    autocomplete_list_source: Option<AutocompleteListSource>,
    autocomplete_max_visible: usize,
    autocomplete_abort: Option<pi_js_compat::abort::AbortController>,
    autocomplete_start_token: u64,
    autocomplete_request_id: u64,
    autocomplete_pending: Option<PendingAutocomplete>,
    autocomplete_cancelled: Vec<PendingAutocomplete>,
    autocomplete_deferred: Option<DeferredAutocomplete>,
    pastes: BTreeMap<i64, JsString>,
    paste_counter: i64,
    paste_buffer: JsString,
    is_in_paste: bool,
    history: Vec<JsString>,
    history_index: i64,
    history_draft: Option<EditorState>,
    history_search_query: JsString,
    history_search_index: i64,
    history_search_draft: Option<EditorState>,
    kill_ring: KillRing,
    yank_end_col: usize,
    last_action: Option<LastAction>,
    jump_mode: Option<JumpMode>,
    preferred_visual_col: Option<usize>,
    snapped_from_cursor_col: Option<usize>,
    undo_stack: UndoStack<EditorState>,
    pub on_submit: Option<EditorCallback>,
    pub on_change: Option<EditorCallback>,
    pub disable_submit: bool,
}

impl Editor {
    pub fn new(tui: Rc<dyn EditorHost>, theme: EditorTheme, options: EditorOptions) -> Self {
        let prompt_prefix_fn = theme
            .prompt_prefix
            .clone()
            .unwrap_or_else(|| Rc::new(|_| JsString::default()));
        let prompt_cell = tui.create_fixed_cell();
        let padding_x = options.padding_x.filter(|padding| *padding != usize::MAX).unwrap_or(0);
        let autocomplete_max_visible = options.autocomplete_max_visible.map_or(5, |max| max.clamp(3, 20));
        let mut editor = Self {
            state: EditorState::empty(),
            focused: false,
            tui,
            theme,
            padding_x,
            prompt_prefix_fn,
            prompt_cell,
            working: false,
            working_frames: Vec::new(),
            working_interval_ms: DEFAULT_PROMPT_INTERVAL_MS,
            working_frame: 0,
            working_next_frame_at: None,
            prompt_position: None,
            screen_origin: None,
            last_width: 80,
            scroll_offset: 0,
            border_color: Rc::new(|text: &JsString| text.clone()),
            autocomplete_provider: None,
            autocomplete_trigger_characters: DEFAULT_AUTOCOMPLETE_TRIGGER_CHARACTERS
                .iter()
                .map(|value| JsString::from(*value))
                .collect(),
            autocomplete_trigger_pattern: build_trigger_pattern(
                &DEFAULT_AUTOCOMPLETE_TRIGGER_CHARACTERS
                    .iter()
                    .map(|value| JsString::from(*value))
                    .collect::<Vec<_>>(),
            ),
            autocomplete_debounce_pattern: build_debounce_pattern(
                &DEFAULT_AUTOCOMPLETE_TRIGGER_CHARACTERS
                    .iter()
                    .map(|value| JsString::from(*value))
                    .collect::<Vec<_>>(),
            ),
            autocomplete_list: None,
            autocomplete_state: None,
            autocomplete_prefix: JsString::default(),
            autocomplete_list_source: None,
            autocomplete_max_visible,
            autocomplete_abort: None,
            autocomplete_start_token: 0,
            autocomplete_request_id: 0,
            autocomplete_pending: None,
            autocomplete_cancelled: Vec::new(),
            autocomplete_deferred: None,
            pastes: BTreeMap::new(),
            paste_counter: 0,
            paste_buffer: JsString::default(),
            is_in_paste: false,
            history: Vec::new(),
            history_index: -1,
            history_draft: None,
            history_search_query: JsString::default(),
            history_search_index: -1,
            history_search_draft: None,
            kill_ring: KillRing::new(),
            yank_end_col: 0,
            last_action: None,
            jump_mode: None,
            preferred_visual_col: None,
            snapped_from_cursor_col: None,
            undo_stack: UndoStack::new(),
            on_submit: None,
            on_change: None,
            disable_submit: false,
        };
        editor.border_color = editor.theme.border_color.clone();
        editor.set_working_indicator(None).expect("default frames are one cell");
        editor
    }

    pub fn get_padding_x(&self) -> usize {
        self.padding_x
    }

    pub fn get_border_color(&self) -> StyleFn {
        Rc::clone(&self.border_color)
    }

    pub fn set_padding_x(&mut self, padding: usize) {
        if self.padding_x != padding {
            self.padding_x = padding;
            self.tui.request_render();
        }
    }

    pub fn get_autocomplete_max_visible(&self) -> usize {
        self.autocomplete_max_visible
    }

    pub fn set_autocomplete_max_visible(&mut self, max_visible: usize) {
        let next = max_visible.clamp(3, 20);
        if self.autocomplete_max_visible != next {
            self.autocomplete_max_visible = next;
            self.tui.request_render();
        }
    }

    pub fn set_border_color(&mut self, border_color: StyleFn) {
        self.border_color = border_color;
    }

    pub fn set_autocomplete_provider(&mut self, provider: Rc<dyn AutocompleteProvider>) {
        self.cancel_autocomplete();
        self.autocomplete_provider = Some(provider.clone());
        self.set_autocomplete_trigger_characters(provider.trigger_characters());
    }

    pub fn is_showing_autocomplete(&self) -> bool {
        self.autocomplete_state.is_some()
    }

    /// Whether reverse history search is open.
    pub fn is_history_search_active(&self) -> bool {
        self.history_search_draft.is_some()
    }

    fn segment_graphemes(&self, text: &JsString) -> Vec<TextSegment> {
        merge_paste_markers(text, split_text_segments(text), &self.pastes)
    }
}

/// Lines truncated to `width` columns without an ellipsis.
fn truncate_lines(lines: &[JsString], width: usize) -> Vec<JsString> {
    lines
        .iter()
        .map(|line| truncate_to_width_with(line, width, "", false))
        .collect()
}

impl Editor {
    /// Width of the idle prompt and its separating space, capped at `max_width`.
    fn prompt_prefix_width(&self, max_width: usize) -> usize {
        let idle_prompt = self.idle_prompt_text();
        let prompt_width = visible_width(&idle_prompt) + usize::from(!idle_prompt.is_empty());
        prompt_width.min(max_width)
    }

    /// The reverse history search header in the border color; empty when search is closed.
    fn bordered_history_search_lines(&self, width: usize) -> Vec<JsString> {
        if self.history_search_draft.is_none() {
            return Vec::new();
        }
        self.render_history_search_lines(width)
            .iter()
            .map(|line| (self.border_color)(line))
            .collect()
    }

    fn word_segments(&self, text: &JsString) -> Vec<WordSegment> {
        let base = crate::word_navigation::word_segments(text);
        merge_word_paste_markers(text, base, &self.pastes)
    }
}

impl Component for Editor {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let max_padding = width.saturating_sub(1) / 2;
        let padding_x = self.padding_x.min(max_padding);
        let content_width = 1.max(width.saturating_sub(padding_x * 2));
        let min_text_width = if padding_x > 0 { 2 } else { 3 };
        let prompt_prefix_width = self.prompt_prefix_width(content_width.saturating_sub(min_text_width));
        let editor_content_width = content_width - prompt_prefix_width;
        let layout_width = 1.max(editor_content_width - usize::from(padding_x == 0));
        self.last_width = layout_width;
        let horizontal = (self.border_color)(&JsString::from("─"));
        let layout_lines = self.layout_text(layout_width);
        let visible_end = self.scroll_layout_to_cursor(&layout_lines);
        let visible_lines = &layout_lines[self.scroll_offset..visible_end];
        let mut result = self.bordered_history_search_lines(width);
        result.push(self.scroll_border(&horizontal, "↑", self.scroll_offset, width));
        let prompt_position = self.append_layout_rows(
            &mut result,
            visible_lines,
            editor_content_width,
            prompt_prefix_width,
            padding_x,
        );
        result.push(self.scroll_border(&horizontal, "↓", layout_lines.len() - visible_end, width));
        result.extend(self.render_autocomplete_rows(editor_content_width, prompt_prefix_width, padding_x));
        self.prompt_position = prompt_position;
        self.update_prompt_cell_placement();
        if content_width < min_text_width {
            return truncate_lines(&result, width);
        }
        result
    }

    fn handle_input(&mut self, data: &JsString) {
        let keybindings = get_keybindings();
        if !self.is_in_paste && !data.contains("\x1b[200~") && self.handle_history_search_input(data, &keybindings) {
            return;
        }

        if self.handle_jump_input(data, &keybindings) {
            return;
        }
        let Some(data) = self.consume_paste_input(data) else {
            return;
        };

        if keybindings.matches(&data, "tui.input.copy") {
            return;
        }
        if keybindings.matches(&data, "tui.editor.undo") {
            self.undo();
            return;
        }

        if self.handle_autocomplete_key(&data, &keybindings) {
            return;
        }

        if self.handle_editing_key(&data, &keybindings) {
            return;
        }
        if self.handle_line_and_submit_key(&data, &keybindings) {
            return;
        }

        if self.handle_navigation_key(&data, &keybindings) {
            return;
        }
        if matches_key(&data, "shift+space") {
            self.insert_character(&JsString::from(" "), false);
            return;
        }
        if let Some(text) = decode_typed_text(&data) {
            self.insert_character(&text, false);
        }
    }

    fn invalidate(&mut self) {}

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
}

impl Editor {
    fn handle_jump_input(&mut self, data: &JsString, keybindings: &KeybindingsManager) -> bool {
        let Some(jump_mode) = self.jump_mode.take() else {
            return false;
        };
        if keybindings.matches(data, "tui.editor.jumpForward") || keybindings.matches(data, "tui.editor.jumpBackward") {
            return true;
        }
        if let Some(printable) = decode_typed_text(data) {
            self.jump_to_char(&printable, jump_mode);
            return true;
        }
        false
    }

    fn consume_paste_input(&mut self, data: &JsString) -> Option<JsString> {
        let mut data = data.clone();
        if data.contains("\x1b[200~") {
            self.is_in_paste = true;
            clear(&mut self.paste_buffer);
            data = remove_first(&data, "\x1b[200~");
        }
        if !self.is_in_paste {
            return Some(data);
        }
        self.paste_buffer.push_str(&data);
        let end_index = self.paste_buffer.find("\x1b[201~")?;
        let paste_content = self.paste_buffer.slice(0, end_index);
        if !paste_content.is_empty() {
            self.handle_paste(&paste_content);
        }
        self.is_in_paste = false;
        let remaining = self.paste_buffer.slice(end_index + 6, self.paste_buffer.len());
        clear(&mut self.paste_buffer);
        if !remaining.is_empty() {
            self.handle_input(&remaining);
        }
        None
    }
}

impl Focusable for Editor {
    fn focused(&self) -> bool {
        self.focused
    }

    fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }
}

fn normalize_text(text: &JsString) -> JsString {
    text.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ")
}

fn escape_character_class(value: &JsString) -> JsString {
    let special = JsString::from("\\^$.*+?()[]{}|-");
    let mut result = JsString::default();
    for unit in value.units() {
        if special.units().contains(unit) {
            result.push_str("\\");
        }
        result.push_unit(*unit);
    }
    result
}

fn build_trigger_pattern(trigger_characters: &[JsString]) -> Regex {
    let class = JsString::join(trigger_characters.iter().map(escape_character_class), "");
    Regex::new(JsString::from(r"(?:^|[\s])[") + class + r"][^\s]*$").expect("autocomplete trigger pattern")
}

fn build_debounce_pattern(trigger_characters: &[JsString]) -> Regex {
    let class = JsString::join(
        trigger_characters
            .iter()
            .filter(|character| *character != "@")
            .map(escape_character_class),
        "",
    );
    Regex::new(JsString::from(r#"(?:^|[ \t])(?:@(?:"[^"]*|[^\s]*)|["#) + class + r"][^\s]*)$")
        .expect("autocomplete debounce pattern")
}

fn is_word_character(character: &JsString) -> bool {
    character
        .units()
        .iter()
        .any(|unit| matches!(unit,48..=57|65..=90|97..=122|46|45|95))
}

impl Default for EditorState {
    fn default() -> Self {
        Self::empty()
    }
}

fn parse_capture_number<T: std::str::FromStr>(captures: &JsCaptures, index: usize) -> Option<T> {
    let digits = captures.get(index)?.text();
    crate::text_units::ascii_protocol(&digits)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_wrap_zero_width_returns_empty_chunk() {
        let expected = vec![TextChunk {
            text: JsString::default(),
            start_index: 0,
            end_index: 0,
        }];
        for line in ["", "abc", "\u{301}"] {
            let line = JsString::from(line);
            let segments = split_text_segments(&line);
            assert_eq!(word_wrap_line(&line, 0, None), expected);
            assert_eq!(word_wrap_line(&line, 0, Some(&segments)), expected);
        }
    }
}
