//! Ported from `packages/tui/src/components/editor.ts`.
//!
//! The editor owns its buffer, cursor, history, kill ring, undo stack, paste
//! registry, and autocomplete UI. Timer-driven behavior (`setInterval` in the
//! source) is driver-owned: call [`Editor::poll_working`] at the animation
//! deadline. Autocomplete drivers use [`Editor::next_autocomplete_poll_at`]
//! and [`Editor::poll_autocomplete_request`] to advance requests without
//! holding an editor borrow across an await.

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
mod text_input;
mod yank_undo;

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
    prompt_prefix: JsString,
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
        let prompt_prefix = theme
            .prompt_prefix
            .as_ref()
            .map(|prefix| prefix(&JsString::from("›")))
            .unwrap_or_default();
        let prompt_cell = tui.create_fixed_cell();
        let padding_x = options.padding_x.filter(|padding| *padding != usize::MAX).unwrap_or(0);
        let autocomplete_max_visible = options
            .autocomplete_max_visible
            .map(|max| max.clamp(3, 20))
            .unwrap_or(5);
        let mut editor = Self {
            state: EditorState::empty(),
            focused: false,
            tui,
            theme,
            padding_x,
            prompt_prefix,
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

    pub fn set_working(&mut self, working: bool) {
        if self.working == working {
            return;
        }
        self.working = working;
        self.working_frame = 0;
        self.restart_working_animation();
        self.update_prompt_cell();
    }

    pub fn set_working_indicator(&mut self, options: Option<LoaderIndicatorOptions>) -> Result<(), EditorError> {
        let frames = options.as_ref().and_then(|options| options.frames.clone());
        if frames
            .as_ref()
            .is_some_and(|frames| frames.iter().any(|frame| visible_width(frame) != 1))
        {
            return Err(EditorError(
                "Editor working indicator frames must occupy exactly one terminal cell".to_owned(),
            ));
        }
        self.working_frames = match frames {
            Some(frames) => frames,
            None => DEFAULT_PROMPT_FRAMES
                .iter()
                .map(|frame| (self.prompt_prefix_fn)(&JsString::from(*frame)))
                .collect(),
        };
        self.working_interval_ms = options
            .as_ref()
            .and_then(|options| options.interval_ms)
            .filter(|interval| *interval > 0)
            .unwrap_or(DEFAULT_PROMPT_INTERVAL_MS);
        self.working_frame = 0;
        self.restart_working_animation();
        self.update_prompt_cell();
        Ok(())
    }

    pub fn get_prompt_position(&self) -> Option<(i64, i64)> {
        self.prompt_position
    }

    pub fn set_screen_origin(&mut self, row: i64, col: i64) {
        self.screen_origin = Some((row, col));
        self.update_prompt_cell_placement();
    }

    pub fn clear_screen_origin(&mut self) {
        self.screen_origin = None;
        self.prompt_cell.clear();
    }

    /// Advance the working animation when `now` reached the next frame deadline.
    pub fn poll_working(&mut self, now: Instant) -> bool {
        let Some(deadline) = self.working_next_frame_at else {
            return false;
        };
        if !self.working || now < deadline {
            return false;
        }
        if self.working_frames.is_empty() {
            self.working_next_frame_at = Some(now + Duration::from_millis(self.working_interval_ms));
            return false;
        }
        self.working_frame = (self.working_frame + 1) % self.working_frames.len();
        self.working_next_frame_at = Some(now + Duration::from_millis(self.working_interval_ms));
        self.update_prompt_cell();
        true
    }

    pub fn working_next_deadline(&self) -> Option<Instant> {
        self.working_next_frame_at
    }

    fn restart_working_animation(&mut self) {
        self.working_next_frame_at = None;
        if !self.working || self.working_frames.len() <= 1 {
            return;
        }
        self.working_next_frame_at = Some(Instant::now() + Duration::from_millis(self.working_interval_ms));
    }

    fn get_working_prompt_frame(&self) -> JsString {
        self.working_frames
            .get(self.working_frame)
            .cloned()
            .unwrap_or_else(|| JsString::from(" "))
    }

    fn get_prompt_text(&self) -> JsString {
        if self.working {
            self.get_working_prompt_frame().clone()
        } else {
            self.prompt_prefix.clone()
        }
    }

    fn render_prompt_for_line(
        &self,
        prompt_prefix_width: usize,
        padding_x: usize,
        visible_line_index: usize,
        row: usize,
    ) -> (JsString, Option<(i64, i64)>) {
        let has_prompt = prompt_prefix_width > 0 && self.scroll_offset + visible_line_index == 0;
        if !has_prompt {
            return (JsString::from(" ".repeat(prompt_prefix_width)), None);
        }
        let prompt_text = self.get_prompt_text();
        let text = prompt_text.clone() + &" ".repeat(prompt_prefix_width.saturating_sub(visible_width(&prompt_text)));
        (text, Some((row as i64, padding_x as i64)))
    }

    fn update_prompt_cell_placement(&self) {
        let (Some(position), Some(origin)) = (self.prompt_position, self.screen_origin) else {
            self.prompt_cell.clear();
            return;
        };
        self.prompt_cell.place(origin.0 + position.0, origin.1 + position.1);
    }

    fn update_prompt_cell(&self) {
        self.update_prompt_cell_placement();
        if self.prompt_position.is_none() || self.screen_origin.is_none() {
            return;
        }
        self.prompt_cell.update(&self.get_prompt_text());
    }

    fn segment_graphemes(&self, text: &JsString) -> Vec<TextSegment> {
        merge_paste_markers(text, split_text_segments(text), &self.pastes)
    }

    fn word_segments(&self, text: &JsString) -> Vec<WordSegment> {
        let base = crate::word_navigation::word_segments(text);
        merge_word_paste_markers(text, base, &self.pastes)
    }

    fn layout_text(&self, content_width: usize) -> Vec<LayoutLine> {
        let mut layout_lines = Vec::new();
        if self.state.lines.is_empty() || (self.state.lines.len() == 1 && self.state.lines[0].is_empty()) {
            layout_lines.push(LayoutLine {
                text: JsString::default(),
                cursor_pos: Some(0),
            });
            return layout_lines;
        }
        for (index, line) in self.state.lines.iter().enumerate() {
            let is_current_line = index == self.state.cursor_line;
            if visible_width(line) <= content_width {
                layout_lines.push(LayoutLine {
                    text: line.clone(),
                    cursor_pos: is_current_line.then_some(self.state.cursor_col),
                });
                continue;
            }
            let segments = self.segment_graphemes(line);
            let chunks = wrap_overflowing_line(line, content_width, Some(&segments));
            let chunk_count = chunks.len();
            for (index, chunk) in chunks.into_iter().enumerate() {
                let cursor_pos = if is_current_line {
                    chunk.cursor_offset(self.state.cursor_col, index + 1 == chunk_count)
                } else {
                    None
                };
                layout_lines.push(LayoutLine {
                    text: chunk.text,
                    cursor_pos,
                });
            }
        }
        layout_lines
    }

    fn render_layout_line(
        &self,
        layout_line: &LayoutLine,
        editor_content_width: usize,
        padding_x: usize,
        emit_cursor_marker: bool,
    ) -> (JsString, usize, bool) {
        let mut display_text = layout_line.text.clone();
        let mut line_visible_width = visible_width(&layout_line.text);
        let mut cursor_in_padding = false;
        if let Some(cursor_pos) = layout_line.cursor_pos {
            let before = display_text.slice(0, cursor_pos);
            let after = display_text.slice(cursor_pos, display_text.len());
            let marker = if emit_cursor_marker { CURSOR_MARKER } else { "" };
            if !after.is_empty() {
                let graphemes = self.segment_graphemes(&after);
                let first = graphemes
                    .first()
                    .map(|segment| segment.text.clone())
                    .unwrap_or_default();
                let rest = after.slice(first.len(), after.len());
                let cursor = JsString::from("\x1b[7m") + &first + "\x1b[0m";
                display_text = before.clone() + marker + cursor + &rest;
            } else {
                let cursor = "\x1b[7m \x1b[0m";
                display_text = before.clone() + marker + cursor;
                line_visible_width += 1;
                if line_visible_width > editor_content_width && padding_x > 0 {
                    cursor_in_padding = true;
                }
            }
        }
        (display_text, line_visible_width, cursor_in_padding)
    }
}

impl Component for Editor {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let max_padding = width.saturating_sub(1) / 2;
        let padding_x = self.padding_x.min(max_padding);
        let content_width = 1.max(width.saturating_sub(padding_x * 2));
        let min_text_width = if padding_x > 0 { 2 } else { 3 };
        let prompt_width = visible_width(&self.prompt_prefix) + usize::from(!self.prompt_prefix.is_empty());
        let prompt_prefix_width = prompt_width.min(content_width.saturating_sub(min_text_width));
        let editor_content_width = content_width - prompt_prefix_width;
        let layout_width = 1.max(editor_content_width - usize::from(padding_x == 0));
        self.last_width = layout_width;

        let horizontal = (self.border_color)(&JsString::from("─"));
        let layout_lines = self.layout_text(layout_width);

        let terminal_rows = self.tui.terminal_rows();
        let max_visible_lines = 5.max(terminal_rows * 3 / 10);
        let cursor_line_index = layout_lines
            .iter()
            .position(|line| line.cursor_pos.is_some())
            .unwrap_or(0);
        if cursor_line_index < self.scroll_offset {
            self.scroll_offset = cursor_line_index;
        } else if cursor_line_index >= self.scroll_offset + max_visible_lines {
            self.scroll_offset = cursor_line_index - max_visible_lines + 1;
        }
        let max_scroll_offset = layout_lines.len().saturating_sub(max_visible_lines);
        self.scroll_offset = self.scroll_offset.min(max_scroll_offset);

        let visible_end = (self.scroll_offset + max_visible_lines).min(layout_lines.len());
        let visible_lines = &layout_lines[self.scroll_offset..visible_end];

        let mut result = Vec::new();
        let mut prompt_position = None;
        let left_padding = " ".repeat(padding_x);
        let right_padding = left_padding.clone();

        if self.history_search_draft.is_some() {
            for line in self.render_history_search_lines(width) {
                result.push((self.border_color)(&line));
            }
        }

        if self.scroll_offset > 0 {
            result.push((self.border_color)(&create_scroll_border(
                "↑",
                self.scroll_offset,
                width,
            )));
        } else {
            result.push(repeat(&horizontal, width));
        }

        let emit_cursor_marker = self.focused;
        for (index, layout_line) in visible_lines.iter().enumerate() {
            let (display_text, line_visible_width, cursor_in_padding) =
                self.render_layout_line(layout_line, editor_content_width, padding_x, emit_cursor_marker);
            let padding = " ".repeat(editor_content_width.saturating_sub(line_visible_width));
            let line_right_padding = if cursor_in_padding {
                &right_padding[1..]
            } else {
                &right_padding
            };
            let (prompt_text, position) =
                self.render_prompt_for_line(prompt_prefix_width, padding_x, index, result.len());
            if position.is_some() {
                prompt_position = position;
            }
            result.push(JsString::from(&left_padding) + prompt_text + display_text + &padding + line_right_padding);
        }

        let lines_below = layout_lines.len() - visible_end;
        if lines_below > 0 {
            result.push((self.border_color)(&create_scroll_border("↓", lines_below, width)));
        } else {
            result.push(repeat(&horizontal, width));
        }

        if let (Some(_), Some(list)) = (self.autocomplete_state, self.autocomplete_list.as_mut()) {
            for line in list.render(editor_content_width) {
                let line_width = visible_width(&line);
                let prompt_prefix_padding = " ".repeat(prompt_prefix_width);
                let line_padding = " ".repeat(editor_content_width.saturating_sub(line_width));
                result.push(
                    JsString::from(&left_padding) + &prompt_prefix_padding + line + &line_padding + &right_padding,
                );
            }
        }

        self.prompt_position = prompt_position;
        self.update_prompt_cell_placement();
        if content_width < min_text_width {
            result
                .iter()
                .map(|line| truncate_to_width_with(line, width, "", false))
                .collect()
        } else {
            result
        }
    }

    fn handle_input(&mut self, data: &JsString) {
        let keybindings = get_keybindings();
        if !self.is_in_paste && !data.contains("\x1b[200~") && self.handle_history_search_input(data, &keybindings) {
            return;
        }

        if let Some(jump_mode) = self.jump_mode {
            if keybindings.matches(data, "tui.editor.jumpForward")
                || keybindings.matches(data, "tui.editor.jumpBackward")
            {
                self.jump_mode = None;
                return;
            }
            if let Some(printable) = decode_typed_text(data) {
                self.jump_mode = None;
                self.jump_to_char(&printable, jump_mode);
                return;
            }
            self.jump_mode = None;
        }

        let mut data = data.clone();
        if data.contains("\x1b[200~") {
            self.is_in_paste = true;
            clear(&mut self.paste_buffer);
            data = remove_first(&data, "\x1b[200~");
        }
        if self.is_in_paste {
            self.paste_buffer.push_str(&data);
            if let Some(end_index) = self.paste_buffer.find("\x1b[201~") {
                let paste_content = self.paste_buffer.slice(0, end_index).clone();
                if !paste_content.is_empty() {
                    self.handle_paste(&paste_content);
                }
                self.is_in_paste = false;
                let remaining = self.paste_buffer.slice(end_index + 6, self.paste_buffer.len()).clone();
                clear(&mut self.paste_buffer);
                if !remaining.is_empty() {
                    self.handle_input(&remaining);
                }
                return;
            }
            return;
        }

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

fn is_paste_marker(segment: &JsString) -> bool {
    segment.len() >= 10 && PASTE_MARKER_SINGLE.is_match(segment)
}

fn paste_marker(id: i64, content: &JsString) -> JsString {
    let line_count = content.split('\n').count();
    if line_count > 10 {
        JsString::from(format!("[paste #{id} +{line_count} lines]"))
    } else {
        JsString::from(format!("[paste #{id} {} chars]", content.len()))
    }
}

fn expand_registered_paste_markers(text: &JsString, pastes: &BTreeMap<i64, JsString>) -> JsString {
    PASTE_MARKER_REGEX.replace_all_with(text, |captures: &JsCaptures| {
        let Some(id) = parse_capture_number::<i64>(captures, 1) else {
            return captures.get(0).expect("whole capture").text();
        };
        let marker = captures.get(0).expect("whole capture").text();
        let Some(content) = pastes.get(&id) else {
            return marker;
        };
        if marker == paste_marker(id, content) {
            content.clone()
        } else {
            marker
        }
    })
}

fn create_scroll_border(direction: &str, hidden_line_count: usize, width: usize) -> JsString {
    let indicator = JsString::from("─── ") + direction + " " + hidden_line_count.to_string() + " more ";
    let indicator_width = visible_width(&indicator);
    if indicator_width > width {
        return truncate_to_width(&indicator, width);
    }
    indicator + &"─".repeat(width.saturating_sub(indicator_width))
}

fn merge_paste_markers(text: &JsString, base: Vec<TextSegment>, pastes: &BTreeMap<i64, JsString>) -> Vec<TextSegment> {
    if pastes.is_empty() || !text.contains("[paste #") {
        return base;
    }
    let markers = paste_marker_spans(text, pastes);
    if markers.is_empty() {
        return base;
    }
    let mut result = Vec::new();
    let mut marker_index = 0;
    for segment in base {
        while marker_index < markers.len() && markers[marker_index].1 <= segment.index {
            marker_index += 1;
        }
        let marker = markers.get(marker_index).copied();
        if let Some((start, end)) = marker
            && segment.index >= start
            && segment.index < end
        {
            if segment.index == start {
                result.push(TextSegment {
                    text: text.slice(start, end).clone(),
                    index: start,
                });
            }
            continue;
        }
        result.push(segment);
    }
    result
}

fn merge_word_paste_markers(
    text: &JsString,
    base: Vec<WordSegment>,
    pastes: &BTreeMap<i64, JsString>,
) -> Vec<WordSegment> {
    if pastes.is_empty() || !text.contains("[paste #") {
        return base;
    }
    let markers = paste_marker_spans(text, pastes);
    if markers.is_empty() {
        return base;
    }
    let mut result = Vec::new();
    let mut marker_index = 0;
    let mut index = 0;
    for segment in base {
        let start = index;
        index += segment.segment.len();
        while marker_index < markers.len() && markers[marker_index].1 <= start {
            marker_index += 1;
        }
        let marker = markers.get(marker_index).copied();
        if let Some((marker_start, marker_end)) = marker
            && start >= marker_start
            && start < marker_end
        {
            if start == marker_start {
                result.push(WordSegment {
                    segment: text.slice(marker_start, marker_end).clone(),
                    is_word_like: false,
                });
            }
            continue;
        }
        result.push(segment);
    }
    result
}

fn paste_marker_spans(text: &JsString, pastes: &BTreeMap<i64, JsString>) -> Vec<(usize, usize)> {
    PASTE_MARKER_REGEX
        .captures_iter(text)
        .filter_map(|captures| {
            let id = parse_capture_number::<i64>(&captures, 1)?;
            let content = pastes.get(&id)?;
            let matched = captures.get(0)?;
            if matched.text() != paste_marker(id, content) {
                return None;
            }
            Some((matched.start(), matched.end()))
        })
        .collect()
}

fn split_text_segments(text: &JsString) -> Vec<TextSegment> {
    grapheme_ranges(text.units())
        .map(|(index, end)| TextSegment {
            text: text.slice(index, end),
            index,
        })
        .collect()
}

/// Split a line into word-wrapped chunks.
pub fn word_wrap_line(line: &JsString, max_width: usize, pre_segmented: Option<&[TextSegment]>) -> Vec<TextChunk> {
    if max_width > 0 && visible_width(line) <= max_width {
        return vec![TextChunk {
            text: line.clone(),
            start_index: 0,
            end_index: line.len(),
        }];
    }
    wrap_overflowing_line(line, max_width, pre_segmented)
}

fn wrap_overflowing_line(line: &JsString, max_width: usize, pre_segmented: Option<&[TextSegment]>) -> Vec<TextChunk> {
    if max_width == 0 {
        return vec![TextChunk {
            text: JsString::default(),
            start_index: 0,
            end_index: 0,
        }];
    }
    let generated;
    let segments = match pre_segmented {
        Some(segments) => segments,
        None => {
            generated = split_text_segments(line);
            &generated
        }
    };
    let mut chunks = Vec::new();
    let mut current_width = 0;
    let mut chunk_start = 0;
    let mut wrap_opportunity: Option<(usize, usize)> = None;

    for index in 0..segments.len() {
        let segment = &segments[index];
        let grapheme = &segment.text;
        let grapheme_width = visible_width(grapheme);
        let char_index = segment.index;
        let is_whitespace = !is_paste_marker(grapheme) && is_whitespace_char(grapheme);

        if current_width + grapheme_width > max_width {
            if let Some((opportunity_index, opportunity_width)) = wrap_opportunity
                && current_width - opportunity_width + grapheme_width <= max_width
            {
                chunks.push(TextChunk {
                    text: line.slice(chunk_start, opportunity_index),
                    start_index: chunk_start,
                    end_index: opportunity_index,
                });
                chunk_start = opportunity_index;
                current_width -= opportunity_width;
            } else if chunk_start < char_index {
                chunks.push(TextChunk {
                    text: line.slice(chunk_start, char_index),
                    start_index: chunk_start,
                    end_index: char_index,
                });
                chunk_start = char_index;
                current_width = 0;
            }
            wrap_opportunity = None;
        }

        // Only merged segments can be split further. An indivisible grapheme
        // overflows alone rather than recursing without progress.
        if grapheme_width > max_width && grapheme_ranges(grapheme.units()).nth(1).is_some() {
            let sub_chunks = word_wrap_line(grapheme, max_width, None);
            for sub_chunk in &sub_chunks[..sub_chunks.len() - 1] {
                chunks.push(TextChunk {
                    text: sub_chunk.text.clone(),
                    start_index: char_index + sub_chunk.start_index,
                    end_index: char_index + sub_chunk.end_index,
                });
            }
            let last = sub_chunks.last().expect("word wrap always returns a chunk");
            chunk_start = char_index + last.start_index;
            current_width = visible_width(&last.text);
            wrap_opportunity = None;
            continue;
        }

        current_width += grapheme_width;

        if let Some(next) = segments.get(index + 1) {
            let next_is_whitespace = is_whitespace_char(&next.text);
            if is_whitespace && (is_paste_marker(&next.text) || !next_is_whitespace) {
                wrap_opportunity = Some((next.index, current_width));
            } else if !is_whitespace && !next_is_whitespace {
                let is_cjk = !is_paste_marker(grapheme) && scalar_values(grapheme).any(is_cjk_break);
                let next_is_cjk = !is_paste_marker(&next.text) && scalar_values(&next.text).any(is_cjk_break);
                if is_cjk || next_is_cjk {
                    wrap_opportunity = Some((next.index, current_width));
                }
            }
        }
    }

    chunks.push(TextChunk {
        text: line.slice(chunk_start, line.len()),
        start_index: chunk_start,
        end_index: line.len(),
    });
    chunks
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
