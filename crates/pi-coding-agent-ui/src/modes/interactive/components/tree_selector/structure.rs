//! Tree flattening, active path, filtering and visual structure for `TreeList`.

use super::*;

impl TreeList {
    fn flat_indices_by_id(&self) -> HashMap<JsString, usize> {
        self.flat_nodes
            .iter()
            .enumerate()
            .map(|(index, flat)| (flat.entry_id(), index))
            .collect()
    }

    pub(super) fn find_nearest_visible_index(&self, entry_id: Option<&JsString>) -> usize {
        if self.filtered_indices.is_empty() {
            return 0;
        }
        let entry_map = self.flat_indices_by_id();
        let visible_id_to_index: HashMap<JsString, usize> = self
            .filtered_indices
            .iter()
            .enumerate()
            .map(|(index, flat_index)| (self.flat_nodes[*flat_index].entry_id(), index))
            .collect();

        let mut current_id = entry_id;
        while let Some(id) = current_id {
            if let Some(index) = visible_id_to_index.get(id) {
                return *index;
            }
            let Some(node_index) = entry_map.get(id) else {
                break;
            };
            current_id = self.flat_nodes[*node_index].node.entry.parent_id();
        }

        self.filtered_indices.len() - 1
    }

    pub(super) fn build_active_path(&mut self) {
        self.active_path_ids.clear();
        let Some(current_leaf_id) = self.current_leaf_id.as_ref().filter(|id| !id.is_empty()) else {
            return;
        };
        let entry_map = self.flat_indices_by_id();

        let mut current_id = Some(current_leaf_id.clone());
        while let Some(id) = current_id.filter(|id| !id.is_empty()) {
            self.active_path_ids.insert(id.clone());
            let Some(node_index) = entry_map.get(&id) else {
                break;
            };
            current_id = self.flat_nodes[*node_index].node.entry.parent_id().cloned();
        }
    }

    fn collect_active_descendants(
        roots: &[SessionTreeNode],
        leaf_id: Option<&JsString>,
    ) -> HashMap<*const SessionTreeNode, bool> {
        let mut contains_active: HashMap<*const SessionTreeNode, bool> = HashMap::new();
        {
            let mut all_nodes: Vec<&SessionTreeNode> = Vec::new();
            let mut pre_order_stack: Vec<&SessionTreeNode> = roots.iter().collect();
            while let Some(node) = pre_order_stack.pop() {
                all_nodes.push(node);
                for child in node.children.iter().rev() {
                    pre_order_stack.push(child);
                }
            }
            for node in all_nodes.into_iter().rev() {
                let mut has = leaf_id == node.entry.id();
                for child in &node.children {
                    if contains_active[&std::ptr::from_ref(child)] {
                        has = true;
                    }
                }
                contains_active.insert(std::ptr::from_ref(node), has);
            }
        }
        contains_active
    }

    fn find_visible_ancestor(
        &self,
        node_id: &JsString,
        entry_map: &HashMap<JsString, usize>,
        visible_ids: &HashSet<JsString>,
    ) -> Option<JsString> {
        let mut current_id = self
            .flat_nodes
            .get(*entry_map.get(node_id)?)
            .and_then(|flat| flat.node.entry.parent_id())
            .cloned();
        while let Some(id) = current_id {
            if visible_ids.contains(&id) {
                return Some(id);
            }
            current_id = entry_map
                .get(&id)
                .and_then(|index| self.flat_nodes[*index].node.entry.parent_id())
                .cloned();
        }
        None
    }

    fn child_gutters(
        &self,
        indent: usize,
        show_connector: bool,
        is_virtual_root_child: bool,
        is_last: bool,
        gutters: Vec<GutterInfo>,
    ) -> Vec<GutterInfo> {
        let connector_displayed = show_connector && !is_virtual_root_child;
        let current_display_indent = if self.multiple_roots {
            indent.saturating_sub(1)
        } else {
            indent
        };
        let connector_position = current_display_indent.saturating_sub(1);
        let mut child_gutters = gutters;
        if connector_displayed {
            child_gutters.push(GutterInfo {
                position: connector_position,
                show: !is_last,
            });
        }
        child_gutters
    }

    pub(super) fn flatten_tree(&mut self, roots: &[SessionTreeNode]) -> Vec<FlatNode> {
        let mut result = Vec::new();
        self.tool_call_map.clear();

        let contains_active = Self::collect_active_descendants(roots, self.current_leaf_id.as_ref());
        let is_active = |node: &SessionTreeNode| contains_active[&std::ptr::from_ref(node)];

        let multiple_roots = roots.len() > 1;
        let mut ordered_roots: Vec<&SessionTreeNode> = roots.iter().collect();
        pi_js_compat::array_sort::js_array_sort(&mut ordered_roots, |left, right| {
            f64::from(u8::from(is_active(right))) - f64::from(u8::from(is_active(left)))
        });

        let mut stack: Vec<PendingRow> = Vec::new();
        for (index, root) in ordered_roots.iter().enumerate().rev() {
            stack.push(PendingRow {
                node: root,
                indent: usize::from(multiple_roots),
                branched: multiple_roots,
                is_last: index == ordered_roots.len() - 1,
                gutters: Vec::new(),
                is_virtual_root_child: multiple_roots,
            });
        }

        while let Some(row) = stack.pop() {
            let node = row.node;
            self.record_tool_calls(&node.entry);

            // Rows never read `children`; a full clone would copy each subtree once per row.
            result.push(FlatNode {
                node: SessionTreeNode {
                    entry: node.entry.clone(),
                    children: Vec::new(),
                    label: node.label.clone(),
                    label_timestamp: node.label_timestamp.clone(),
                },
                indent: row.indent,
                show_connector: row.branched,
                is_last: row.is_last,
                gutters: row.gutters.clone(),
                is_virtual_root_child: row.is_virtual_root_child,
            });

            let multiple_children = node.children.len() > 1;
            // Active branch first, otherwise in transcript order.
            let ordered_children: Vec<&SessionTreeNode> = node
                .children
                .iter()
                .filter(|child| is_active(child))
                .chain(node.children.iter().filter(|child| !is_active(child)))
                .collect();

            let child_indent = if multiple_children || (row.branched && row.indent > 0) {
                row.indent + 1
            } else {
                row.indent
            };
            let child_gutters = self.child_gutters(
                row.indent,
                row.branched,
                row.is_virtual_root_child,
                row.is_last,
                row.gutters,
            );

            for (index, child) in ordered_children.iter().enumerate().rev() {
                stack.push(PendingRow {
                    node: child,
                    indent: child_indent,
                    branched: multiple_children,
                    is_last: index == ordered_children.len() - 1,
                    gutters: child_gutters.clone(),
                    is_virtual_root_child: false,
                });
            }
        }

        result
    }

    /// Indexes the entry's tool calls so tool result rows can show the call's name and arguments.
    fn record_tool_calls(&mut self, entry: &SessionEntry) {
        let Some(message) = assistant_message(entry) else {
            return;
        };
        for content in &message.content {
            if let AssistantContent::ToolCall(tool_call) = content {
                self.tool_call_map.insert(
                    tool_call.id.clone(),
                    ToolCallInfo {
                        name: tool_call.name.clone(),
                        arguments: JsValue::Object(tool_call.arguments.clone()),
                    },
                );
            }
        }
    }

    fn build_filter_candidates(&self) -> (Vec<usize>, bool) {
        if self.filter_mode != FilterMode::UserOnly {
            return ((0..self.flat_nodes.len()).collect(), false);
        }

        let entries: Vec<SessionEntry> = self.flat_nodes.iter().map(|flat| flat.node.entry.clone()).collect();
        let leaf = match self.current_leaf_id.as_ref() {
            Some(id) => LeafSelection::Id(id),
            None => LeafSelection::None,
        };
        let context_entries = build_context_entries(&entries, leaf);
        if !context_entries.iter().any(|entry| entry.entry_type() == "compaction") {
            return ((0..self.flat_nodes.len()).collect(), false);
        }

        let nodes_by_id = self.flat_indices_by_id();
        let nodes = context_entries
            .iter()
            .filter_map(|entry| nodes_by_id.get(&entry.id().cloned().unwrap_or_default()).copied())
            .collect();
        (nodes, true)
    }

    fn should_hide_tool_only_assistant(&self, flat_node: &FlatNode) -> bool {
        let entry = &flat_node.node.entry;
        let Some(message) = assistant_message(entry) else {
            return false;
        };
        if entry.id() == self.current_leaf_id.as_ref() {
            return false;
        }
        let has_text = has_text_content(&message);
        let is_error_or_aborted = !matches!(message.stop_reason, StopReason::Stop | StopReason::ToolUse);
        !has_text && !is_error_or_aborted
    }

    fn matches_filter_mode(&self, flat_node: &FlatNode) -> bool {
        let entry = &flat_node.node.entry;
        let is_settings = is_settings_entry(entry);
        match self.filter_mode {
            FilterMode::UserOnly => {
                (entry.entry_type() == "message"
                    && entry_message(entry).is_some_and(|message| message.role() == "user"))
                    || (self.is_compacted_user_view && entry.entry_type() == "compaction")
            }
            FilterMode::NoTools => {
                !is_settings
                    && !(entry.entry_type() == "message"
                        && entry_message(entry).is_some_and(|m| m.role() == "toolResult"))
            }
            FilterMode::LabeledOnly => flat_node.node.label.is_some(),
            FilterMode::All => true,
            FilterMode::Default => !is_settings,
        }
    }

    fn matches_search(flat_node: &FlatNode, search_tokens: &[JsString]) -> bool {
        if search_tokens.is_empty() {
            return true;
        }
        let node_text = Self::get_searchable_text(&flat_node.node).to_lowercase();
        search_tokens.iter().all(|token| node_text.contains(token))
    }

    pub(super) fn apply_filter(&mut self) {
        if !self.filtered_indices.is_empty() {
            self.last_selected_id = self
                .selected_flat_index()
                .map(|index| self.flat_nodes[*index].entry_id())
                .or_else(|| self.last_selected_id.clone());
        }

        let search_tokens: Vec<JsString> = pi_js_compat::string::split_js_whitespace(&self.search_query.to_lowercase())
            .into_iter()
            .collect();
        let (candidates, is_compacted_user_view) = self.build_filter_candidates();
        self.is_compacted_user_view = is_compacted_user_view;

        let mut filtered: Vec<usize> = candidates
            .into_iter()
            .filter(|index| {
                let flat = &self.flat_nodes[*index];
                !self.should_hide_tool_only_assistant(flat)
                    && self.matches_filter_mode(flat)
                    && Self::matches_search(flat, &search_tokens)
            })
            .collect();

        if !self.folded_nodes.is_empty() {
            let mut skip_set: HashSet<JsString> = HashSet::new();
            for flat in &self.flat_nodes {
                let id = flat.entry_id();
                let parent_id = flat.node.entry.parent_id();
                if let Some(parent_id) = parent_id
                    && (self.folded_nodes.contains(parent_id) || skip_set.contains(parent_id))
                {
                    skip_set.insert(id);
                }
            }
            filtered.retain(|index| !skip_set.contains(&self.flat_nodes[*index].entry_id()));
        }
        self.filtered_indices = filtered;

        self.recalculate_visual_structure();

        if let Some(last_selected_id) = self.last_selected_id.clone().filter(|id| !id.is_empty()) {
            self.selected_index = self.find_nearest_visible_index(Some(&last_selected_id)) as f64;
        } else if self.selected_index >= self.filtered_indices.len() as f64 {
            self.selected_index = self.filtered_indices.len().saturating_sub(1) as f64;
        }

        if !self.filtered_indices.is_empty() {
            self.last_selected_id = self
                .selected_flat_index()
                .map(|index| self.flat_nodes[*index].entry_id())
                .or_else(|| self.last_selected_id.clone());
        }
    }

    fn recalculate_visual_structure(&mut self) {
        if self.filtered_indices.is_empty() {
            return;
        }
        if self.is_compacted_user_view {
            self.recalculate_compacted_user_structure();
        } else {
            self.recalculate_legacy_visual_structure();
        }
    }

    fn recalculate_legacy_visual_structure(&mut self) {
        let visible_ids: HashSet<JsString> = self
            .filtered_indices
            .iter()
            .map(|index| self.flat_nodes[*index].entry_id())
            .collect();
        let entry_map = self.flat_indices_by_id();

        let mut visible_parent: HashMap<JsString, Option<JsString>> = HashMap::new();
        let mut visible_children: HashMap<Option<JsString>, Vec<JsString>> = HashMap::new();
        visible_children.insert(None, Vec::new());

        for index in &self.filtered_indices {
            let node_id = self.flat_nodes[*index].entry_id();
            let ancestor_id = self.find_visible_ancestor(&node_id, &entry_map, &visible_ids);
            visible_parent.insert(node_id.clone(), ancestor_id.clone());
            visible_children.entry(ancestor_id).or_default().push(node_id);
        }

        self.apply_legacy_visual_structure(&entry_map, &visible_children);

        self.visible_parent_map = visible_parent;
        self.visible_children_map = visible_children;
    }

    fn apply_legacy_visual_structure(
        &mut self,
        entry_map: &HashMap<JsString, usize>,
        visible_children: &HashMap<Option<JsString>, Vec<JsString>>,
    ) {
        let visible_root_ids = visible_children.get(&None).cloned().unwrap_or_default();
        self.multiple_roots = visible_root_ids.len() > 1;
        let multiple_roots = self.multiple_roots;
        let root_indent = usize::from(multiple_roots);
        let mut stack = layout_items_for_children(&visible_root_ids, root_indent, multiple_roots, &[], multiple_roots);

        while let Some(item) = stack.pop() {
            let Some(flat_index) = entry_map.get(&item.node_id).copied() else {
                continue;
            };
            self.apply_row_layout(flat_index, &item);

            let children = visible_children.get(&Some(item.node_id)).cloned().unwrap_or_default();
            let multiple_children = children.len() > 1;
            let child_indent = if multiple_children || (item.just_branched && item.indent > 0) {
                item.indent + 1
            } else {
                item.indent
            };

            let child_gutters = self.child_gutters(
                item.indent,
                item.show_connector,
                item.is_virtual_root_child,
                item.is_last,
                item.gutters,
            );
            stack.extend(layout_items_for_children(
                &children,
                child_indent,
                multiple_children,
                &child_gutters,
                false,
            ));
        }
    }

    fn apply_row_layout(&mut self, flat_index: usize, item: &LayoutItem) {
        let flat = &mut self.flat_nodes[flat_index];
        flat.indent = item.indent;
        flat.show_connector = item.show_connector;
        flat.is_last = item.is_last;
        flat.gutters = item.gutters.clone();
        flat.is_virtual_root_child = item.is_virtual_root_child;
    }

    fn recalculate_compacted_user_structure(&mut self) {
        let entry_ids: Vec<JsString> = self
            .filtered_indices
            .iter()
            .map(|index| self.flat_nodes[*index].entry_id())
            .collect();
        let mut visible_children: HashMap<Option<JsString>, Vec<JsString>> = HashMap::new();
        visible_children.insert(None, entry_ids.clone());

        self.multiple_roots = false;
        self.visible_parent_map = entry_ids.iter().map(|entry_id| (entry_id.clone(), None)).collect();
        for index in &self.filtered_indices {
            let flat = &mut self.flat_nodes[*index];
            flat.indent = 0;
            flat.show_connector = false;
            flat.is_last = true;
            flat.gutters = Vec::new();
            flat.is_virtual_root_child = false;
            visible_children.insert(Some(flat.entry_id()), Vec::new());
        }
        self.visible_children_map = visible_children;
    }

    fn get_searchable_text(node: &SessionTreeNode) -> JsString {
        let mut parts: Vec<JsString> = node.label.iter().cloned().collect();
        parts.extend(Self::entry_search_parts(node.entry.known().as_deref()));
        JsString::join(parts, " ")
    }

    /// Kind keyword and text of an entry that the tree search matches against.
    fn entry_search_parts(entry: Option<&KnownSessionEntry>) -> Vec<JsString> {
        match entry {
            Some(KnownSessionEntry::Message(message)) => Self::message_search_parts(message.message.as_ref()),
            Some(KnownSessionEntry::CustomMessage(entry)) => {
                let content = match &entry.content {
                    CustomMessageContent::Text(text) => text.clone(),
                    CustomMessageContent::Blocks(_) => {
                        slice_utf16(&extract_custom_message_content(&entry.content), 200)
                    }
                };
                vec![entry.custom_type.clone(), content]
            }
            Some(KnownSessionEntry::Compaction(entry)) => vec!["compaction".into(), entry.summary.clone()],
            Some(KnownSessionEntry::BranchSummary(entry)) => vec!["branch summary".into(), entry.summary.clone()],
            Some(KnownSessionEntry::SessionInfo(entry)) => std::iter::once(JsString::from("title"))
                .chain(entry.name.clone())
                .collect(),
            Some(KnownSessionEntry::ModelChange(entry)) => vec!["model".into(), entry.model_id.clone()],
            Some(KnownSessionEntry::ThinkingLevelChange(entry)) => {
                vec!["thinking".into(), entry.thinking_level.clone()]
            }
            Some(KnownSessionEntry::Custom(entry)) => vec!["custom".into(), entry.custom_type.clone()],
            Some(KnownSessionEntry::Label(entry)) => vec!["label".into(), entry.label.clone().unwrap_or_default()],
            None => Vec::new(),
        }
    }

    fn message_search_parts(message: &AgentMessage) -> Vec<JsString> {
        let mut parts = vec![message.role(), slice_utf16(&extract_message_full_content(message), 200)];
        if message.role() == "bashExecution"
            && let AgentMessage::Custom(object) = message
            && let Some(command) = object.get("command").and_then(JsValue::as_string)
        {
            parts.push(command.to_owned());
        }
        parts
    }
}

/// A visible node waiting on the depth-first stack in `apply_legacy_visual_structure`.
struct LayoutItem {
    node_id: JsString,
    indent: usize,
    just_branched: bool,
    show_connector: bool,
    is_last: bool,
    gutters: Vec<GutterInfo>,
    is_virtual_root_child: bool,
}

/// Stack items for `children` in reverse order, so the first child pops first.
fn layout_items_for_children(
    children: &[JsString],
    indent: usize,
    branched: bool,
    gutters: &[GutterInfo],
    is_virtual_root_child: bool,
) -> Vec<LayoutItem> {
    children
        .iter()
        .enumerate()
        .rev()
        .map(|(index, child)| LayoutItem {
            node_id: child.clone(),
            indent,
            just_branched: branched,
            show_connector: branched,
            is_last: index == children.len() - 1,
            gutters: gutters.to_vec(),
            is_virtual_root_child,
        })
        .collect()
}

/// A node waiting on the depth-first stack in `flatten_tree`.
struct PendingRow<'a> {
    node: &'a SessionTreeNode,
    indent: usize,
    /// The parent has several children (or there are several roots): the row draws a branch
    /// connector and its children indent one more level.
    branched: bool,
    is_last: bool,
    gutters: Vec<GutterInfo>,
    is_virtual_root_child: bool,
}
