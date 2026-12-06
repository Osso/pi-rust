//! Ported from `coding-agent/src/modes/interactive/components/tree-selector.ts`.

use super::session_selector::{shorten_path, truncate};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use pi_agent_core::agent::AgentMessage;
use pi_ai::types::{AssistantContent, AssistantMessage, StopReason, TextOrImageContent, UserContent};
use pi_js_compat::date::{date_parse_utf16, local_date_fields};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsString, JsValue};
use pi_js_compat::js_regex::JsRegex;
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::number::{js_math_max, js_math_min, js_number_to_string, parse_number};
use pi_tui::components::input::{Input, InputOptions};
use pi_tui::components::spacer::Spacer;
use pi_tui::components::text::Text;
use pi_tui::keybindings::{KeybindingsManager, get_keybindings};
use pi_tui::text_units::grapheme_indices;
use pi_tui::tui::{Component, Container, Focusable, component};
use pi_tui::utils::{slice_by_column, visible_width, wrap_text_with_ansi};

use super::dynamic_border::dynamic_border;
use super::keybinding_hints::{format_key_text, key_hint};
use crate::core::assistant_narration::{get_assistant_content_text, get_raw_assistant_content_text};
use crate::core::messages::CustomMessageContent;
use crate::core::session_manager::{
    KnownSessionEntry, LeafSelection, SessionEntry, SessionTreeNode, build_context_entries,
};
use crate::modes::interactive::theme::{ThemeBg, ThemeColor, with_theme};

mod entry_text;
mod structure;
mod widgets;
use entry_text::{
    assistant_message, entry_message, extract_assistant_content, extract_custom_message_content,
    extract_message_full_content, format_label_timestamp, format_tool_call, has_text_content, is_settings_entry,
    js_round, normalize, slice_utf16,
};
pub use widgets::{LabelInput, SearchLine, TreeHelp};
use widgets::{LabelInputHandle, hide_label_input};

/// Called with `(entryId, label)` when a label is edited.
pub type LabelEditHandler = Rc<dyn Fn(&JsString, Option<&JsString>)>;

const TREE_GUTTER_WIDTH: usize = 2;
const MIN_VISIBLE_ANCHOR_CONTENT_WIDTH: usize = 4;
const MAX_VISIBLE_ANCHOR_CONTENT_WIDTH: usize = 20;
const MIN_ANCHOR_CONTEXT_WIDTH: usize = 2;
const MAX_ANCHOR_CONTEXT_WIDTH: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GutterInfo {
    pub position: usize,
    pub show: bool,
}

#[derive(Clone, Debug)]
pub struct FlatNode {
    /// The row's node without its children.
    pub node: SessionTreeNode,
    pub indent: usize,
    pub show_connector: bool,
    pub is_last: bool,
    pub gutters: Vec<GutterInfo>,
    pub is_virtual_root_child: bool,
}

impl FlatNode {
    fn entry_id(&self) -> JsString {
        self.node.entry.id().cloned().unwrap_or_default()
    }
}

/// Filter mode for tree display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterMode {
    Default,
    NoTools,
    UserOnly,
    LabeledOnly,
    All,
}

impl FilterMode {
    const ALL_MODES: [FilterMode; 5] = [
        FilterMode::Default,
        FilterMode::NoTools,
        FilterMode::UserOnly,
        FilterMode::LabeledOnly,
        FilterMode::All,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Default => "",
            Self::NoTools => " [no-tools]",
            Self::UserOnly => " [user]",
            Self::LabeledOnly => " [labeled]",
            Self::All => " [all]",
        }
    }
}

#[derive(Clone, Debug)]
struct ToolCallInfo {
    name: String,
    arguments: JsValue,
}

struct HorizontalViewportRow {
    gutter: JsString,
    body: JsString,
    anchor_col: usize,
    body_width: usize,
    is_selected: bool,
}

fn render_horizontal_viewport(rows: &[HorizontalViewportRow], width: usize) -> Vec<JsString> {
    let viewport_width = width.saturating_sub(TREE_GUTTER_WIDTH);
    let max_body_width = rows.iter().map(|row| row.body_width).max().unwrap_or(0);
    let max_horizontal_scroll = max_body_width.saturating_sub(viewport_width);
    let selected_row = rows.iter().find(|row| row.is_selected);

    let mut horizontal_scroll = 0;
    if let Some(selected_row) = selected_row
        && max_horizontal_scroll > 0
    {
        let min_visible_anchor_content_width =
            MAX_VISIBLE_ANCHOR_CONTENT_WIDTH.min(MIN_VISIBLE_ANCHOR_CONTENT_WIDTH.max(viewport_width / 3));
        if selected_row.anchor_col > viewport_width.saturating_sub(min_visible_anchor_content_width) {
            let anchor_context_width = MAX_ANCHOR_CONTEXT_WIDTH.min(MIN_ANCHOR_CONTEXT_WIDTH.max(viewport_width / 4));
            horizontal_scroll = max_horizontal_scroll.min(selected_row.anchor_col.saturating_sub(anchor_context_width));
        }
    }

    rows.iter()
        .map(|row| {
            let line = if horizontal_scroll > 0 {
                js_format!(
                    "{}{}\u{1b}[0m",
                    row.gutter,
                    slice_by_column(&row.body, horizontal_scroll, viewport_width, true)
                )
            } else {
                js_format!("{}{}", row.gutter, row.body)
            };
            truncate(&line, width, "")
        })
        .collect()
}

/// Tree list component with selection and ASCII art visualization.
pub struct TreeList {
    flat_nodes: Vec<FlatNode>,
    filtered_indices: Vec<usize>,
    selected_index: f64,
    current_leaf_id: Option<JsString>,
    max_visible_lines: f64,
    filter_mode: FilterMode,
    search_query: JsString,
    tool_call_map: HashMap<String, ToolCallInfo>,
    multiple_roots: bool,
    show_label_timestamps: bool,
    active_path_ids: HashSet<JsString>,
    visible_parent_map: HashMap<JsString, Option<JsString>>,
    visible_children_map: HashMap<Option<JsString>, Vec<JsString>>,
    last_selected_id: Option<JsString>,
    folded_nodes: HashSet<JsString>,
    is_compacted_user_view: bool,
    pub on_select: Option<Rc<dyn Fn(JsString, FilterMode)>>,
    pub on_cancel: Option<Rc<dyn Fn()>>,
    pub on_label_edit: Option<LabelEditHandler>,
}

impl TreeList {
    pub fn new(
        tree: &[SessionTreeNode],
        current_leaf_id: Option<JsString>,
        max_visible_lines: f64,
        initial_selected_id: Option<JsString>,
        initial_filter_mode: Option<FilterMode>,
    ) -> Self {
        let multiple_roots = tree.len() > 1;
        let mut list = Self {
            flat_nodes: Vec::new(),
            filtered_indices: Vec::new(),
            selected_index: 0.0,
            current_leaf_id,
            max_visible_lines,
            filter_mode: initial_filter_mode.unwrap_or(FilterMode::Default),
            search_query: JsString::default(),
            tool_call_map: HashMap::new(),
            multiple_roots,
            show_label_timestamps: false,
            active_path_ids: HashSet::new(),
            visible_parent_map: HashMap::new(),
            visible_children_map: HashMap::new(),
            last_selected_id: None,
            folded_nodes: HashSet::new(),
            is_compacted_user_view: false,
            on_select: None,
            on_cancel: None,
            on_label_edit: None,
        };
        list.flat_nodes = list.flatten_tree(tree);
        list.build_active_path();
        list.apply_filter();

        let target_id = initial_selected_id.or_else(|| list.current_leaf_id.clone());
        list.selected_index = list.find_nearest_visible_index(target_id.as_ref()) as f64;
        list.last_selected_id = list
            .selected_flat_index()
            .map(|index| list.flat_nodes[*index].entry_id());
        list
    }

    pub fn get_search_query(&self) -> &JsString {
        &self.search_query
    }

    fn selected_flat_index(&self) -> Option<&usize> {
        let index = self.selected_index;
        if !index.is_finite() || index < 0.0 || index.fract() != 0.0 {
            return None;
        }
        self.filtered_indices.get(index as usize)
    }

    pub fn selected_entry_id(&self) -> Option<&JsString> {
        self.selected_flat_index()
            .and_then(|index| self.flat_nodes[*index].node.entry.id())
    }

    pub fn get_selected_node(&self) -> Option<&SessionTreeNode> {
        self.selected_flat_index().map(|index| &self.flat_nodes[*index].node)
    }

    pub fn update_node_label(
        &mut self,
        entry_id: &JsString,
        label: Option<&JsString>,
        label_timestamp: Option<&JsString>,
    ) {
        for flat in &mut self.flat_nodes {
            if flat.node.entry.id() == Some(entry_id) {
                flat.node.label = label.cloned();
                flat.node.label_timestamp = label.filter(|label| !label.is_empty()).map(|_| {
                    label_timestamp
                        .cloned()
                        .unwrap_or_else(|| crate::utils::iso_time::now_iso_string().into())
                });
                break;
            }
        }
        // The labeled-only filter and label search depend on labels.
        self.apply_filter();
    }

    fn get_status_labels(&self) -> JsString {
        let mut labels = JsString::default();
        labels.push_str(self.filter_mode.label());
        if self.show_label_timestamps {
            labels.push_str(" [+label time]");
        }
        labels
    }

    fn get_message_display_text(
        &self,
        entry: &SessionEntry,
        message: &AgentMessage,
    ) -> Result<JsString, NativeNodeError> {
        Ok(match message.role() {
            role if role == "user" => {
                with_theme(|theme| theme.fg(ThemeColor::Accent, "user: "))
                    + &normalize(&slice_utf16(&extract_message_full_content(message), 200))
            }
            role if role == "assistant" => {
                let message = assistant_message(entry).expect("assistant entry");
                let text_content = normalize(&slice_utf16(&extract_assistant_content(&message), 200));
                if !text_content.is_empty() {
                    with_theme(|theme| theme.fg(ThemeColor::Success, "assistant: ")) + &text_content
                } else if message.stop_reason == StopReason::Aborted {
                    with_theme(|theme| theme.fg(ThemeColor::Success, "assistant: "))
                        + &with_theme(|theme| theme.fg(ThemeColor::Muted, "(aborted)"))
                } else if let Some(error_message) = message.error_message.as_ref().filter(|text| !text.is_empty()) {
                    let error = slice_utf16(&normalize(&error_message.clone()), 80);
                    with_theme(|theme| theme.fg(ThemeColor::Success, "assistant: "))
                        + &with_theme(|theme| theme.fg(ThemeColor::Error, &error))
                } else {
                    with_theme(|theme| theme.fg(ThemeColor::Success, "assistant: "))
                        + &with_theme(|theme| theme.fg(ThemeColor::Muted, "(no content)"))
                }
            }
            role if role == "toolResult" => {
                let tool_call = match message {
                    AgentMessage::ToolResult(result) if !result.tool_call_id.is_empty() => {
                        self.tool_call_map.get(&result.tool_call_id)
                    }
                    _ => None,
                };
                if let Some(tool_call) = tool_call {
                    let label = format_tool_call(&tool_call.name, &tool_call.arguments)?;
                    with_theme(|theme| theme.fg(ThemeColor::Muted, label))
                } else {
                    let tool_name = match message {
                        AgentMessage::ToolResult(result) => result.tool_name.clone(),
                        _ => "tool".to_owned(),
                    };
                    with_theme(|theme| theme.fg(ThemeColor::Muted, &js_format!("[{}]", tool_name)))
                }
            }
            role if role == "bashExecution" => {
                let command = match message {
                    AgentMessage::Custom(object) => object
                        .get("command")
                        .and_then(JsValue::as_string)
                        .cloned()
                        .unwrap_or_default(),
                    _ => JsString::default(),
                };
                with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("[bash]: {}", (&normalize(&command)))))
            }
            role => with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("[{}]", (&role)))),
        })
    }

    fn get_entry_display_text(&self, node: &SessionTreeNode, is_selected: bool) -> Result<JsString, NativeNodeError> {
        let entry = &node.entry;
        let result = match entry.known().as_deref() {
            Some(KnownSessionEntry::Message(message)) => {
                self.get_message_display_text(entry, message.message.as_ref())?
            }
            Some(KnownSessionEntry::CustomMessage(entry)) => {
                with_theme(|theme| theme.fg(ThemeColor::CustomMessageLabel, &js_format!("[{}]: ", entry.custom_type)))
                    + &normalize(&extract_custom_message_content(&entry.content))
            }
            Some(KnownSessionEntry::Compaction(entry)) => {
                let tokens = js_round(entry.tokens_before / 1000.0);
                with_theme(|theme| {
                    theme.fg(
                        ThemeColor::BorderAccent,
                        &js_format!(
                            "[compaction: {}k tokens]: ",
                            pi_js_compat::number::js_number_to_string(tokens)
                        ),
                    )
                }) + &normalize(&entry.summary)
            }
            Some(KnownSessionEntry::BranchSummary(entry)) => {
                with_theme(|theme| theme.fg(ThemeColor::Warning, "[branch summary]: ")) + &normalize(&entry.summary)
            }
            Some(KnownSessionEntry::ModelChange(entry)) => {
                with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("[model: {}]", entry.model_id)))
            }
            Some(KnownSessionEntry::ThinkingLevelChange(entry)) => {
                with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("[thinking: {}]", entry.thinking_level)))
            }
            Some(KnownSessionEntry::Custom(entry)) => {
                with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("[custom: {}]", entry.custom_type)))
            }
            Some(KnownSessionEntry::Label(entry)) => with_theme(|theme| {
                theme.fg(
                    ThemeColor::Dim,
                    &js_format!("[label: {}]", entry.label.clone().unwrap_or_else(|| "(cleared)".into())),
                )
            }),
            Some(KnownSessionEntry::SessionInfo(entry)) => match entry.name.as_ref().filter(|name| !name.is_empty()) {
                Some(name) => with_theme(|theme| {
                    theme.fg(ThemeColor::Dim, "[title: ")
                        + &theme.fg(ThemeColor::Dim, name)
                        + &theme.fg(ThemeColor::Dim, "]")
                }),
                None => with_theme(|theme| {
                    theme.fg(ThemeColor::Dim, "[title: ")
                        + &theme.italic(theme.fg(ThemeColor::Dim, "empty"))
                        + &theme.fg(ThemeColor::Dim, "]")
                }),
            },
            _ => JsString::default(),
        };

        Ok(if is_selected {
            with_theme(|theme| theme.bold(&result))
        } else {
            result
        })
    }

    fn is_foldable(&self, entry_id: &JsString) -> bool {
        let Some(children) = self.visible_children_map.get(&Some(entry_id.to_owned())) else {
            return false;
        };
        if children.is_empty() {
            return false;
        }
        match self.visible_parent_map.get(entry_id) {
            Some(Some(parent_id)) => self
                .visible_children_map
                .get(&Some(parent_id.clone()))
                .is_some_and(|siblings| siblings.len() > 1),
            _ => true,
        }
    }

    fn find_branch_segment_start(&self, direction: BranchDirection) -> f64 {
        let Some(selected_id) = self.selected_entry_id().filter(|id| !id.is_empty()).cloned() else {
            return self.selected_index;
        };
        let indices: HashMap<JsString, usize> = self
            .filtered_indices
            .iter()
            .enumerate()
            .map(|(index, flat)| {
                (
                    self.flat_nodes[*flat].node.entry.id().cloned().expect("tree entry id"),
                    index,
                )
            })
            .collect();
        let mut current_id = selected_id;
        if direction == BranchDirection::Down {
            loop {
                let children = self
                    .visible_children_map
                    .get(&Some(current_id.clone()))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if children.is_empty() {
                    return indices[&current_id] as f64;
                }
                if children.len() > 1 {
                    return indices[&children[0]] as f64;
                }
                current_id = children[0].clone();
            }
        }
        loop {
            let Some(parent) = self.visible_parent_map.get(&current_id).cloned().flatten() else {
                return indices[&current_id] as f64;
            };
            let children = self
                .visible_children_map
                .get(&Some(parent.clone()))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let segment_start = indices[&current_id] as f64;
            if children.len() > 1 && segment_start < self.selected_index {
                return segment_start;
            }
            current_id = parent;
        }
    }

    fn toggle_filter_mode(&mut self, mode: FilterMode) {
        self.filter_mode = if self.filter_mode == mode {
            FilterMode::Default
        } else {
            mode
        };
        self.folded_nodes.clear();
        self.apply_filter();
    }

    fn handle_filter_key(&mut self, key_data: &JsString, keybindings: &KeybindingsManager) -> bool {
        if keybindings.matches(key_data, "app.tree.filter.default") {
            self.toggle_filter_mode(FilterMode::Default);
        } else if keybindings.matches(key_data, "app.tree.filter.noTools") {
            self.toggle_filter_mode(FilterMode::NoTools);
        } else if keybindings.matches(key_data, "app.tree.filter.userOnly") {
            self.toggle_filter_mode(FilterMode::UserOnly);
        } else if keybindings.matches(key_data, "app.tree.filter.labeledOnly") {
            self.toggle_filter_mode(FilterMode::LabeledOnly);
        } else if keybindings.matches(key_data, "app.tree.filter.all") {
            self.toggle_filter_mode(FilterMode::All);
        } else if keybindings.matches(key_data, "app.tree.filter.cycleBackward") {
            let modes = FilterMode::ALL_MODES;
            let current = modes.iter().position(|mode| *mode == self.filter_mode).unwrap_or(0);
            self.filter_mode = modes[(current + modes.len() - 1) % modes.len()];
            self.folded_nodes.clear();
            self.apply_filter();
        } else if keybindings.matches(key_data, "app.tree.filter.cycleForward") {
            let modes = FilterMode::ALL_MODES;
            let current = modes.iter().position(|mode| *mode == self.filter_mode).unwrap_or(0);
            self.filter_mode = modes[(current + 1) % modes.len()];
            self.folded_nodes.clear();
            self.apply_filter();
        } else {
            return false;
        }
        true
    }

    fn fold_or_move_up(&mut self) {
        let current_id = self.selected_entry_id().filter(|id| !id.is_empty()).cloned();
        if let Some(current_id) = current_id
            && self.is_foldable(&current_id)
            && !self.folded_nodes.contains(&current_id)
        {
            self.folded_nodes.insert(current_id);
            self.apply_filter();
        } else {
            self.selected_index = self.find_branch_segment_start(BranchDirection::Up);
        }
    }

    fn unfold_or_move_down(&mut self) {
        let current_id = self.selected_entry_id().filter(|id| !id.is_empty()).cloned();
        if let Some(current_id) = current_id
            && self.folded_nodes.contains(&current_id)
        {
            self.folded_nodes.remove(&current_id);
            self.apply_filter();
        } else {
            self.selected_index = self.find_branch_segment_start(BranchDirection::Down);
        }
    }

    pub fn handle_input(&mut self, key_data: &JsString) {
        let keybindings = get_keybindings();
        if keybindings.matches(key_data, "tui.select.up") {
            self.selected_index = if self.selected_index == 0.0 {
                self.filtered_indices.len() as f64 - 1.0
            } else {
                self.selected_index - 1.0
            };
        } else if keybindings.matches(key_data, "tui.select.down") {
            self.selected_index = if self.selected_index == self.filtered_indices.len() as f64 - 1.0 {
                0.0
            } else {
                self.selected_index + 1.0
            };
        } else if keybindings.matches(key_data, "app.tree.foldOrUp") {
            self.fold_or_move_up();
        } else if keybindings.matches(key_data, "app.tree.unfoldOrDown") {
            self.unfold_or_move_down();
        } else if keybindings.matches(key_data, "tui.editor.cursorLeft")
            || keybindings.matches(key_data, "tui.select.pageUp")
        {
            self.selected_index = js_math_max(0.0, self.selected_index - self.max_visible_lines);
        } else if keybindings.matches(key_data, "tui.editor.cursorRight")
            || keybindings.matches(key_data, "tui.select.pageDown")
        {
            self.selected_index = js_math_min(
                self.filtered_indices.len() as f64 - 1.0,
                self.selected_index + self.max_visible_lines,
            );
        } else if keybindings.matches(key_data, "tui.select.confirm") {
            if let Some(entry_id) = self.selected_entry_id().cloned()
                && let Some(on_select) = &self.on_select
            {
                on_select(entry_id, self.filter_mode);
            }
        } else if keybindings.matches(key_data, "tui.select.cancel") {
            if !self.search_query.is_empty() {
                self.search_query = JsString::default();
                self.folded_nodes.clear();
                self.apply_filter();
            } else if let Some(on_cancel) = &self.on_cancel {
                on_cancel();
            }
        } else if !self.handle_filter_key(key_data, &keybindings) {
            self.handle_search_and_label_key(key_data, &keybindings);
        }
    }

    fn handle_search_and_label_key(&mut self, key_data: &JsString, keybindings: &KeybindingsManager) {
        if keybindings.matches(key_data, "tui.editor.deleteCharBackward") {
            let last = grapheme_indices(&self.search_query).next_back();
            if let Some((start, _)) = last {
                self.search_query = self.search_query.slice(0, start);
                self.folded_nodes.clear();
                self.apply_filter();
            }
        } else if keybindings.matches(key_data, "app.tree.editLabel") {
            if let Some(node) = self.get_selected_node()
                && let Some(on_label_edit) = &self.on_label_edit
            {
                on_label_edit(
                    &node.entry.id().cloned().unwrap_or_default(),
                    node.label.clone().as_ref(),
                );
            }
        } else if keybindings.matches(key_data, "app.tree.toggleLabelTimestamp") {
            self.show_label_timestamps = !self.show_label_timestamps;
        } else {
            if let Some(text) = pi_tui::decode_typed_text(key_data) {
                self.search_query.push_str(&text);
                self.folded_nodes.clear();
                self.apply_filter();
            }
        }
    }

    fn render_tree_prefix(&self, flat_node: &FlatNode, entry_id: &JsString, is_folded: bool) -> JsString {
        let display_indent = if self.multiple_roots {
            flat_node.indent.saturating_sub(1)
        } else {
            flat_node.indent
        };
        let connector = if flat_node.show_connector && !flat_node.is_virtual_root_child {
            if flat_node.is_last { "└─ " } else { "├─ " }
        } else {
            ""
        };
        let connector_position = if connector.is_empty() {
            None
        } else {
            Some(display_indent.saturating_sub(1))
        };
        let total_chars = display_indent * 3;
        let mut prefix_chars = JsString::default();
        for character_index in 0..total_chars {
            let level = character_index / 3;
            let position_in_level = character_index % 3;
            let gutter = flat_node.gutters.iter().find(|gutter| gutter.position == level);
            if let Some(gutter) = gutter {
                if position_in_level == 0 {
                    prefix_chars.push_str(if gutter.show { '│' } else { ' ' });
                } else {
                    prefix_chars.push_str(' ');
                }
            } else if connector_position == Some(level) {
                if position_in_level == 0 {
                    prefix_chars.push_str(if flat_node.is_last { '└' } else { '├' });
                } else if position_in_level == 1 {
                    let foldable = self.is_foldable(entry_id);
                    prefix_chars.push_str(if is_folded {
                        '⊞'
                    } else if foldable {
                        '⊟'
                    } else {
                        '─'
                    });
                } else {
                    prefix_chars.push_str(' ');
                }
            } else {
                prefix_chars.push_str(' ');
            }
        }
        prefix_chars
    }

    fn render_tree_row(&self, i: usize) -> HorizontalViewportRow {
        let flat_index = self.filtered_indices[i];
        let flat_node = &self.flat_nodes[flat_index];
        let is_selected = i as f64 == self.selected_index;
        let entry_id = flat_node.entry_id();
        let cursor = if is_selected {
            with_theme(|theme| theme.fg(ThemeColor::Accent, "› "))
        } else {
            JsString::from("  ")
        };
        let is_folded = self.folded_nodes.contains(&entry_id);
        let prefix_chars = self.render_tree_prefix(flat_node, &entry_id, is_folded);

        let shows_fold_in_connector = flat_node.show_connector && !flat_node.is_virtual_root_child;
        let fold_marker = if is_folded && !shows_fold_in_connector {
            with_theme(|theme| theme.fg(ThemeColor::Accent, "⊞ "))
        } else {
            JsString::default()
        };
        let path_marker = if self.active_path_ids.contains(&entry_id) {
            with_theme(|theme| theme.fg(ThemeColor::Accent, "• "))
        } else {
            JsString::default()
        };
        let label = flat_node
            .node
            .label
            .as_ref()
            .filter(|label| !label.is_empty())
            .map(|label| with_theme(|theme| theme.fg(ThemeColor::Warning, &js_format!("[{}] ", label))))
            .unwrap_or_default();
        let label_timestamp = if self.show_label_timestamps {
            flat_node
                .node
                .label
                .as_ref()
                .filter(|label| !label.is_empty())
                .zip(
                    flat_node
                        .node
                        .label_timestamp
                        .as_ref()
                        .filter(|timestamp| !timestamp.is_empty()),
                )
                .map(|(_, timestamp)| {
                    with_theme(|theme| {
                        theme.fg(
                            ThemeColor::Muted,
                            &js_format!("{} ", format_label_timestamp(timestamp, pi_ai::request::now_millis())),
                        )
                    })
                })
                .unwrap_or_default()
        } else {
            JsString::default()
        };
        let content = self
            .get_entry_display_text(&flat_node.node, is_selected)
            .unwrap_or_else(|error| crate::utils::uncaught::throw_native_uncaught(error));
        let prefix_part = with_theme(|theme| theme.fg(ThemeColor::Dim, &prefix_chars)) + &fold_marker + &path_marker;
        let anchor_col = visible_width(&prefix_part);
        let mut gutter = cursor;
        let mut body = prefix_part + &label + &label_timestamp + &content;
        if is_selected {
            gutter = with_theme(|theme| theme.bg(ThemeBg::SelectedBg, &gutter));
            body = with_theme(|theme| theme.bg(ThemeBg::SelectedBg, &body));
        }
        let body_width = visible_width(&body);
        HorizontalViewportRow {
            gutter,
            body,
            anchor_col,
            body_width,
            is_selected,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BranchDirection {
    Up,
    Down,
}

impl Component for TreeList {
    fn handle_input(&mut self, data: &JsString) {
        TreeList::handle_input(self, data);
    }
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let mut lines = Vec::new();

        if self.filtered_indices.is_empty() {
            lines.push(truncate(
                &with_theme(|theme| theme.fg(ThemeColor::Muted, "  No entries found")),
                width,
                "...",
            ));
            lines.push(truncate(
                &with_theme(|theme| theme.fg(ThemeColor::Muted, &js_format!("  (0/0){}", self.get_status_labels()))),
                width,
                "...",
            ));
            return lines;
        }

        let start = js_math_max(
            0.0,
            js_math_min(
                self.selected_index - (self.max_visible_lines / 2.0).floor(),
                self.filtered_indices.len() as f64 - self.max_visible_lines,
            ),
        );
        let end = js_math_min(start + self.max_visible_lines, self.filtered_indices.len() as f64);
        let range = if start.is_nan() || end.is_nan() {
            0..0
        } else {
            start as usize..end as usize
        };

        let mut rendered_rows = Vec::new();
        for i in range {
            rendered_rows.push(self.render_tree_row(i));
        }

        lines.extend(render_horizontal_viewport(&rendered_rows, width));
        lines.push(truncate(
            &with_theme(|theme| {
                theme.fg(
                    ThemeColor::Muted,
                    &js_format!(
                        "  ({}/{}){}",
                        pi_js_compat::number::js_number_to_string(self.selected_index + 1.0),
                        self.filtered_indices.len(),
                        self.get_status_labels()
                    ),
                )
            }),
            width,
            "...",
        ));
        lines
    }

    fn wants_input(&self) -> bool {
        true
    }

    fn invalidate(&mut self) {}
}

/// Component that renders a session tree selector for navigation.
pub struct TreeSelectorComponent {
    tree_list: Rc<RefCell<TreeList>>,
    label_input: LabelInputHandle,
    label_input_container: Rc<RefCell<Container>>,
    tree_container: Rc<RefCell<Container>>,
    on_label_change: Option<LabelEditHandler>,
    focused: Rc<Cell<bool>>,
    container: Container,
}

/// Initial selection and filter for the tree dialog.
pub struct TreeSelectorOptions {
    pub initial_selected_id: Option<JsString>,
    pub initial_filter_mode: Option<FilterMode>,
}

impl TreeSelectorComponent {
    pub fn new(
        tree: Vec<SessionTreeNode>,
        current_leaf_id: Option<JsString>,
        terminal_height: f64,
        on_select: Rc<dyn Fn(JsString, FilterMode)>,
        on_cancel: Rc<dyn Fn()>,
        on_label_change: Option<LabelEditHandler>,
        options: TreeSelectorOptions,
    ) -> Self {
        let TreeSelectorOptions {
            initial_selected_id,
            initial_filter_mode,
        } = options;
        let max_visible_lines = js_math_max(5.0, (terminal_height / 2.0).floor());
        let is_empty = tree.is_empty();
        let mut tree_list = TreeList::new(
            &tree,
            current_leaf_id,
            max_visible_lines,
            initial_selected_id,
            initial_filter_mode,
        );
        tree_list.on_select = Some(on_select);
        tree_list.on_cancel = Some(on_cancel.clone());
        let tree_list = Rc::new(RefCell::new(tree_list));

        let mut component = Self {
            tree_list,
            label_input: Rc::new(RefCell::new(None)),
            label_input_container: Rc::new(RefCell::new(Container::new())),
            tree_container: Rc::new(RefCell::new(Container::new())),
            on_label_change,
            focused: Rc::new(Cell::new(false)),
            container: Container::new(),
        };
        component.wire_label_edit();
        component.rebuild_layout();
        if is_empty {
            tokio::task::spawn_local(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                on_cancel();
            });
        }
        component
    }

    fn wire_label_edit(&self) {
        let tree_list = self.tree_list.clone();
        let label_input = self.label_input.clone();
        let label_input_container = self.label_input_container.clone();
        let tree_container = self.tree_container.clone();
        let on_label_change = self.on_label_change.clone();
        let focused = self.focused.clone();
        self.tree_list.borrow_mut().on_label_edit = Some(Rc::new(move |entry_id, current_label| {
            let mut input = LabelInput::new(entry_id, current_label);
            input.set_focused(focused.get());
            let submit_tree_list = tree_list.clone();
            let submit_label_input = label_input.clone();
            let submit_label_container = label_input_container.clone();
            let submit_tree_container = tree_container.clone();
            let submit_label_change = on_label_change.clone();
            input.on_submit = Some(Rc::new(move |id, label| {
                submit_tree_list.borrow_mut().update_node_label(id, label, None);
                if let Some(callback) = &submit_label_change {
                    callback(id, label);
                }
                hide_label_input(
                    &submit_label_input,
                    &submit_label_container,
                    &submit_tree_container,
                    &submit_tree_list,
                );
            }));
            let cancel_tree_list = tree_list.clone();
            let cancel_label_input = label_input.clone();
            let cancel_label_container = label_input_container.clone();
            let cancel_tree_container = tree_container.clone();
            input.on_cancel = Some(Rc::new(move || {
                hide_label_input(
                    &cancel_label_input,
                    &cancel_label_container,
                    &cancel_tree_container,
                    &cancel_tree_list,
                );
            }));
            let input = Rc::new(RefCell::new(input));
            *label_input.borrow_mut() = Some(input.clone());
            tree_container.borrow_mut().clear();
            label_input_container.borrow_mut().clear();
            label_input_container.borrow_mut().add_child(input);
        }));
    }

    fn rebuild_layout(&mut self) {
        self.container.clear();
        self.container.add_child(component(Spacer::new(1)));
        self.container.add_child(component(dynamic_border()));
        self.container.add_child(component(Text::new(
            with_theme(|theme| theme.bold("  Session Tree")),
            1,
            0,
        )));
        self.container.add_child(component(TreeHelp));
        self.container
            .add_child(component(SearchLine::new(Rc::clone(&self.tree_list))));
        self.container.add_child(component(dynamic_border()));
        self.container.add_child(component(Spacer::new(1)));

        self.tree_container.borrow_mut().clear();
        self.tree_container.borrow_mut().add_child(self.tree_list.clone());
        self.container.add_child(self.tree_container.clone());
        self.container.add_child(self.label_input_container.clone());
        self.container.add_child(component(Spacer::new(1)));
        self.container.add_child(component(dynamic_border()));
    }

    pub fn tree_list(&self) -> &Rc<RefCell<TreeList>> {
        &self.tree_list
    }
}

impl Drop for TreeSelectorComponent {
    fn drop(&mut self) {
        self.tree_list.borrow_mut().on_label_edit = None;
        self.label_input.borrow_mut().take();
        self.label_input_container.borrow_mut().clear();
        self.tree_container.borrow_mut().clear();
    }
}

impl Deref for TreeSelectorComponent {
    type Target = Container;
    fn deref(&self) -> &Container {
        &self.container
    }
}
impl DerefMut for TreeSelectorComponent {
    fn deref_mut(&mut self) -> &mut Container {
        &mut self.container
    }
}
impl Component for TreeSelectorComponent {
    fn as_container(&self) -> Option<&Container> {
        Some(&self.container)
    }
    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }

    fn handle_input(&mut self, key_data: &JsString) {
        let label_input = self.label_input.borrow().clone();
        if let Some(label_input) = label_input {
            label_input.borrow_mut().handle_input(key_data);
        } else {
            self.tree_list.borrow_mut().handle_input(key_data);
        }
    }

    fn invalidate(&mut self) {
        self.container.invalidate();
    }
}

impl Focusable for TreeSelectorComponent {
    fn focused(&self) -> bool {
        self.focused.get()
    }
    fn set_focused(&mut self, focused: bool) {
        self.focused.set(focused);
        if let Some(input) = self.label_input.borrow().as_ref() {
            input.borrow_mut().set_focused(focused);
        }
    }
}

#[cfg(test)]
mod lossless_tests {
    use super::*;
    use pi_js_compat::js_json::JsString;
    #[test]
    fn selector_conflicting_keys_preserve_dispatch_priority() {
        use super::super::config_selector::ResourceList;
        use crate::core::package_manager::{
            MetadataOrigin, PathMetadata, ResolvedPaths, ResolvedResource, SourceScope,
        };
        use crate::core::session_manager::SessionMessageEntry;
        use crate::core::settings_manager::{Settings, SettingsManager, SettingsManagerCreateOptions};
        use pi_ai::types::{UserMessage, UserRole};

        let mut definitions = crate::core::keybindings::keybindings();
        for (id, definition) in &mut definitions {
            if ["tui.select.up", "app.tree.foldOrUp"]
                .iter()
                .any(|binding| id == *binding)
            {
                definition.default_keys.push("f8".into());
            }
            if ["tui.select.pageDown", "tui.select.cancel"]
                .iter()
                .any(|binding| id == *binding)
            {
                definition.default_keys.push("f9".into());
            }
        }
        let previous_keybindings = get_keybindings();
        pi_tui::set_keybindings(KeybindingsManager::new(definitions, Vec::new()));

        let node = |id: &str, parent: Option<&str>, children| SessionTreeNode {
            entry: SessionEntry::Known(KnownSessionEntry::Message(SessionMessageEntry {
                mailbox_store_refs: None,
                id: id.into(),
                parent_id: parent.map(JsString::from),
                timestamp: "2026-01-01T00:00:00.000Z".into(),
                message: Box::new(AgentMessage::User(UserMessage {
                    role: UserRole::Tag,
                    content: UserContent::Text(id.into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: 0.0,
                })),
            })),
            children,
            label: None,
            label_timestamp: None,
        };
        let mut tree = TreeList::new(
            &[node("root", None, vec![node("child", Some("root"), vec![])])],
            Some("root".into()),
            1.0,
            None,
            None,
        );
        tree.handle_input(&"\x1b[19~".into()); // F8: up beats folding the root.
        assert_eq!(tree.selected_entry_id(), Some(&JsString::from("child")));

        let settings = Rc::new(RefCell::new(SettingsManager::in_memory(
            Settings::new(),
            SettingsManagerCreateOptions {
                project_trusted: Some(true),
            },
        )));
        let resolved = ResolvedPaths {
            extensions: (1..=3)
                .map(|index| ResolvedResource {
                    path: format!("/agent/extensions/{index}.ts").into(),
                    enabled: true,
                    metadata: PathMetadata {
                        source: "settings".into(),
                        scope: SourceScope::User,
                        origin: MetadataOrigin::TopLevel,
                        base_dir: None,
                    },
                })
                .collect(),
            ..Default::default()
        };
        let mut list = ResourceList::new(
            &resolved,
            settings.clone(),
            &"/project".into(),
            &"/agent".into(),
            Rc::new(|| 12),
        )
        .unwrap();
        let cancelled = Rc::new(Cell::new(false));
        let observed = cancelled.clone();
        list.on_cancel = Some(Rc::new(move || observed.set(true)));
        list.handle_input(&"\x1b[20~".into()); // F9: page down beats cancel.
        list.handle_input(&" ".into());
        pi_tui::set_keybindings(previous_keybindings);
        assert!(!cancelled.get());
        assert_eq!(
            settings.borrow().get_global_settings().get("extensions"),
            Some(&pi_js_compat::js_json!(["-extensions/2.ts"]))
        );
    }

    #[test]
    fn preview_slice_splits_utf16_before_display_encoding() {
        let text = JsString::from("x😀");
        assert_eq!(slice_utf16(&text, 2).units(), &[0x78, 0xd83d]);
        let raw = JsString::from_utf16(vec![0xd800, 10, 0xfffd]);
        assert_eq!(normalize(&raw).units(), &[0xd800, 32, 0xfffd]);
    }
}
