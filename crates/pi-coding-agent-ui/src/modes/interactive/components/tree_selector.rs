//! Ported from `coding-agent/src/modes/interactive/components/tree-selector.ts`.

use super::session_selector::{shorten_path, truncate};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::OnceLock;

use pi_agent_core::agent::AgentMessage;
use pi_ai::types::{AssistantContent, AssistantMessage, StopReason, TextOrImageContent, UserContent};
use pi_js_compat::date::{date_parse_utf16, local_date_fields};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsString, JsValue};
use pi_js_compat::js_regex::JsRegex;
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::number::{js_number_to_string, parse_number};
use pi_tui::components::input::{Input, InputOptions};
use pi_tui::keybindings::get_keybindings;
use pi_tui::tui::{Component, Container, Focusable};
use pi_tui::utils::{visible_width, wrap_text_with_ansi};

use super::keybinding_hints::{format_key_text, key_hint};
use crate::core::assistant_narration::{get_assistant_content_text, get_raw_assistant_content_text};
use crate::core::messages::CustomMessageContent;
use crate::core::session_manager::{
    KnownSessionEntry, LeafSelection, SessionEntry, SessionTreeNode, build_context_entries,
};
use crate::modes::interactive::theme::{ThemeColor, with_theme};

mod entry_text;
mod list;
mod selector_component;
mod structure;
mod widgets;
use entry_text::{
    assistant_message, entry_message, extract_custom_message_content, extract_message_full_content, has_text_content,
    is_settings_entry, slice_utf16,
};
pub use selector_component::{TreeSelectorComponent, TreeSelectorOptions};
pub use widgets::{LabelInput, SearchLine, TreeHelp};

/// Called with `(entryId, label)` when a label is edited.
pub type LabelEditHandler = Rc<dyn Fn(&JsString, Option<&JsString>)>;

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

#[cfg(test)]
mod lossless_tests {
    use super::entry_text::normalize;
    use super::*;
    use pi_js_compat::js_json::JsString;
    use pi_tui::keybindings::KeybindingsManager;
    use std::cell::Cell;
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
