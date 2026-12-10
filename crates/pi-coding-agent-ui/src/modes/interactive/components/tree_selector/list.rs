//! Selection, key handling, row rendering, and horizontal scrolling for the tree list.

use std::collections::{HashMap, HashSet};

use pi_agent_core::agent::AgentMessage;
use pi_ai::types::StopReason;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::number::{js_math_max, js_math_min};
use pi_tui::keybindings::{KeybindingsManager, get_keybindings};
use pi_tui::text_units::grapheme_indices;
use pi_tui::tui::Component;
use pi_tui::utils::{slice_by_column, visible_width};

use super::entry_text::{
    assistant_message, extract_assistant_content, extract_custom_message_content, extract_message_full_content,
    format_label_timestamp, format_tool_call, js_round, normalize, slice_utf16,
};
use super::{FilterMode, FlatNode, TreeList, truncate};
use crate::core::session_manager::{KnownSessionEntry, SessionEntry, SessionTreeNode};
use crate::modes::interactive::theme::{ThemeBg, ThemeColor, with_theme};

const TREE_GUTTER_WIDTH: usize = 2;
const MIN_VISIBLE_ANCHOR_CONTENT_WIDTH: usize = 4;
const MAX_VISIBLE_ANCHOR_CONTENT_WIDTH: usize = 20;
const MIN_ANCHOR_CONTEXT_WIDTH: usize = 2;
const MAX_ANCHOR_CONTEXT_WIDTH: usize = 12;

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

    pub(super) fn selected_flat_index(&self) -> Option<&usize> {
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
            role if role == "assistant" => Self::assistant_display_text(entry),
            role if role == "toolResult" => self.tool_result_display_text(message)?,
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

    fn assistant_display_text(entry: &SessionEntry) -> JsString {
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

    fn tool_result_display_text(&self, message: &AgentMessage) -> Result<JsString, NativeNodeError> {
        let tool_call = match message {
            AgentMessage::ToolResult(result) if !result.tool_call_id.is_empty() => {
                self.tool_call_map.get(&result.tool_call_id)
            }
            _ => None,
        };
        Ok(if let Some(tool_call) = tool_call {
            let label = normalize(&format_tool_call(&tool_call.name, &tool_call.arguments)?);
            with_theme(|theme| theme.fg(ThemeColor::Muted, label))
        } else {
            let tool_name = match message {
                AgentMessage::ToolResult(result) => result.tool_name.clone(),
                _ => "tool".to_owned(),
            };
            with_theme(|theme| {
                theme.fg(
                    ThemeColor::Muted,
                    &js_format!("[{}]", normalize(&JsString::from(tool_name.as_str()))),
                )
            })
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
                Self::compaction_display_text(entry.tokens_before, &entry.summary)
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
            Some(KnownSessionEntry::Label(entry)) => Self::label_display_text(entry.label.as_ref()),
            Some(KnownSessionEntry::SessionInfo(entry)) => Self::session_title(entry.name.as_ref()),
            _ => JsString::default(),
        };

        Ok(if is_selected {
            with_theme(|theme| theme.bold(&result))
        } else {
            result
        })
    }

    fn compaction_display_text(tokens_before: f64, summary: &JsString) -> JsString {
        let tokens = js_round(tokens_before / 1000.0);
        with_theme(|theme| {
            theme.fg(
                ThemeColor::BorderAccent,
                &js_format!(
                    "[compaction: {}k tokens]: ",
                    pi_js_compat::number::js_number_to_string(tokens)
                ),
            )
        }) + &normalize(summary)
    }

    fn label_display_text(label: Option<&JsString>) -> JsString {
        with_theme(|theme| {
            theme.fg(
                ThemeColor::Dim,
                &js_format!("[label: {}]", label.map_or_else(|| "(cleared)".into(), normalize)),
            )
        })
    }

    fn session_title(name: Option<&JsString>) -> JsString {
        match name.filter(|name| !name.is_empty()) {
            Some(name) => with_theme(|theme| {
                theme.fg(ThemeColor::Dim, "[title: ")
                    + &theme.fg(ThemeColor::Dim, normalize(name))
                    + &theme.fg(ThemeColor::Dim, "]")
            }),
            None => with_theme(|theme| {
                theme.fg(ThemeColor::Dim, "[title: ")
                    + &theme.italic(theme.fg(ThemeColor::Dim, "empty"))
                    + &theme.fg(ThemeColor::Dim, "]")
            }),
        }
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
        let indices = self.filtered_row_indices();
        if direction == BranchDirection::Down {
            return self.find_branch_end_below(selected_id, &indices);
        }
        self.find_branch_start_above(selected_id, &indices)
    }

    /// Filtered row index of every visible entry, keyed by entry id.
    fn filtered_row_indices(&self) -> HashMap<JsString, usize> {
        self.filtered_indices
            .iter()
            .enumerate()
            .map(|(index, flat)| {
                (
                    self.flat_nodes[*flat].node.entry.id().cloned().expect("tree entry id"),
                    index,
                )
            })
            .collect()
    }

    /// Follows single-child links down to the next fork's first child or the branch leaf.
    fn find_branch_end_below(&self, mut current_id: JsString, indices: &HashMap<JsString, usize>) -> f64 {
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

    /// Walks up to the start of the current branch segment above the selection.
    fn find_branch_start_above(&self, mut current_id: JsString, indices: &HashMap<JsString, usize>) -> f64 {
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
            self.move_selection(true);
        } else if keybindings.matches(key_data, "tui.select.down") {
            self.move_selection(false);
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
            self.confirm_selection();
        } else if keybindings.matches(key_data, "tui.select.cancel") {
            self.cancel_or_clear_search();
        } else if !self.handle_filter_key(key_data, &keybindings) {
            self.handle_search_and_label_key(key_data, &keybindings);
        }
    }

    fn move_selection(&mut self, up: bool) {
        let last = self.filtered_indices.len() as f64 - 1.0;
        self.selected_index = match (up, self.selected_index) {
            (true, 0.0) => last,
            (true, index) => index - 1.0,
            (false, index) if index == last => 0.0,
            (false, index) => index + 1.0,
        };
    }

    fn confirm_selection(&self) {
        if let Some(entry_id) = self.selected_entry_id().cloned()
            && let Some(on_select) = &self.on_select
        {
            on_select(entry_id, self.filter_mode);
        }
    }

    fn cancel_or_clear_search(&mut self) {
        if !self.search_query.is_empty() {
            self.search_query = JsString::default();
            self.folded_nodes.clear();
            self.apply_filter();
        } else if let Some(on_cancel) = &self.on_cancel {
            on_cancel();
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
        let show_connector = flat_node.show_connector && !flat_node.is_virtual_root_child;
        let connector_position = show_connector.then(|| display_indent.saturating_sub(1));
        let levels = (0..display_indent).map(|level| {
            if let Some(gutter) = flat_node.gutters.iter().find(|gutter| gutter.position == level) {
                return if gutter.show { "│  " } else { "   " };
            }
            if connector_position == Some(level) {
                return self.tree_connector(flat_node, entry_id, is_folded);
            }
            "   "
        });
        JsString::join(levels, "")
    }

    fn tree_connector(&self, flat_node: &FlatNode, entry_id: &JsString, is_folded: bool) -> &'static str {
        match (flat_node.is_last, is_folded, self.is_foldable(entry_id)) {
            (true, true, _) => "└⊞ ",
            (false, true, _) => "├⊞ ",
            (true, false, true) => "└⊟ ",
            (false, false, true) => "├⊟ ",
            (true, false, false) => "└─ ",
            (false, false, false) => "├─ ",
        }
    }

    fn render_label_timestamp(&self, flat_node: &FlatNode) -> JsString {
        if self.show_label_timestamps {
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
        }
    }

    /// Dimmed tree connectors followed by the fold marker and the active-path marker.
    fn render_row_prefix(&self, flat_node: &FlatNode, entry_id: &JsString) -> JsString {
        let is_folded = self.folded_nodes.contains(entry_id);
        let prefix_chars = self.render_tree_prefix(flat_node, entry_id, is_folded);
        let shows_fold_in_connector = flat_node.show_connector && !flat_node.is_virtual_root_child;
        let fold_marker = if is_folded && !shows_fold_in_connector {
            with_theme(|theme| theme.fg(ThemeColor::Accent, "⊞ "))
        } else {
            JsString::default()
        };
        let path_marker = if self.active_path_ids.contains(entry_id) {
            with_theme(|theme| theme.fg(ThemeColor::Accent, "• "))
        } else {
            JsString::default()
        };
        with_theme(|theme| theme.fg(ThemeColor::Dim, &prefix_chars)) + &fold_marker + &path_marker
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
        let prefix_part = self.render_row_prefix(flat_node, &entry_id);
        let label = render_node_label(flat_node.node.label.as_ref());
        let label_timestamp = self.render_label_timestamp(flat_node);
        let content = self
            .get_entry_display_text(&flat_node.node, is_selected)
            .unwrap_or_else(|error| crate::utils::uncaught::throw_native_uncaught(error));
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

fn render_node_label(label: Option<&JsString>) -> JsString {
    label
        .filter(|label| !label.is_empty())
        .map(|label| with_theme(|theme| theme.fg(ThemeColor::Warning, &js_format!("[{}] ", normalize(label)))))
        .unwrap_or_default()
}

impl TreeList {
    /// Filtered rows that fit `max_visible_lines`, centred on the selection when possible.
    fn visible_row_range(&self) -> std::ops::Range<usize> {
        let start = js_math_max(
            0.0,
            js_math_min(
                self.selected_index - (self.max_visible_lines / 2.0).floor(),
                self.filtered_indices.len() as f64 - self.max_visible_lines,
            ),
        );
        let end = js_math_min(start + self.max_visible_lines, self.filtered_indices.len() as f64);
        if start.is_nan() || end.is_nan() {
            0..0
        } else {
            start as usize..end as usize
        }
    }

    fn render_empty_list(&self, width: usize) -> Vec<JsString> {
        vec![
            truncate(
                &with_theme(|theme| theme.fg(ThemeColor::Muted, "  No entries found")),
                width,
                "...",
            ),
            truncate(
                &with_theme(|theme| theme.fg(ThemeColor::Muted, &js_format!("  (0/0){}", self.get_status_labels()))),
                width,
                "...",
            ),
        ]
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
        if self.filtered_indices.is_empty() {
            return self.render_empty_list(width);
        }

        let rendered_rows: Vec<HorizontalViewportRow> =
            self.visible_row_range().map(|i| self.render_tree_row(i)).collect();
        let mut lines = Vec::new();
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
