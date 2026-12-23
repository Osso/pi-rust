//! Behavioral tests for interactive components owned by ca-interactive-c.

use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use std::sync::{Arc, OnceLock};

use pi_agent_core::agent::AgentMessage;
use pi_agent_core::harness::messages::{BranchSummaryMessage, BranchSummaryRole};
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantRole, StopReason, TextContent, ThinkingContent, ToolCall, Usage,
};
use pi_ai::types::{UserContent, UserMessage, UserRole};
use pi_coding_agent::core::extensions::types::{
    CustomMessageContent, CustomMessageValue, EntryRenderOptions, MessageRenderOptions,
};
use pi_coding_agent::core::keybindings::KeybindingsManager;
use pi_coding_agent::core::messages::{CompactionSummaryMessage, CompactionSummaryRole};
use pi_coding_agent::core::session_manager::{
    CompactionEntry, CustomEntry, KnownSessionEntry, ModelChangeEntry, SessionEntry, SessionMessageEntry,
    SessionTreeNode, ThinkingLevelChangeEntry,
};
use pi_coding_agent::modes::interactive::components::armin::ArminComponent;
use pi_coding_agent::modes::interactive::components::assistant_message::AssistantMessageComponent;
use pi_coding_agent::modes::interactive::components::bash_execution::{BashExecutionComponent, BashExecutionOptions};
use pi_coding_agent::modes::interactive::components::bordered_loader::{BorderedLoader, BorderedLoaderOptions};
use pi_coding_agent::modes::interactive::components::branch_summary_message::BranchSummaryMessageComponent;
use pi_coding_agent::modes::interactive::components::compaction_summary_message::CompactionSummaryMessageComponent;
use pi_coding_agent::modes::interactive::components::custom_editor::{CustomEditor, CustomEditorOptions};
use pi_coding_agent::modes::interactive::components::custom_entry::CustomEntryComponent;
use pi_coding_agent::modes::interactive::components::custom_message::CustomMessageComponent;
use pi_coding_agent::modes::interactive::components::daxnuts::DaxnutsComponent;
use pi_coding_agent::modes::interactive::components::extension_editor::{
    ExtensionEditorComponent, ExtensionEditorHost,
};
use pi_coding_agent::modes::interactive::components::extension_input::{
    ExtensionInputComponent, ExtensionInputOptions,
};
use pi_coding_agent::modes::interactive::components::first_time_setup::{
    FirstTimeSetupComponent, FirstTimeSetupOptions, FirstTimeSetupResult,
};
#[path = "support/agent_session_fixture.rs"]
mod agent_session_fixture;

use pi_coding_agent::core::footer_data_provider::{FooterDataProvider, FooterSessionOverride};
use pi_coding_agent::modes::interactive::components::footer::{FooterComponent, format_cwd_for_footer, format_tokens};
use pi_coding_agent::modes::interactive::components::session_selector::{
    SessionList, SessionListLoader, SessionSelectorComponent,
};
use pi_coding_agent::modes::interactive::components::tree_selector::{FilterMode, TreeSelectorComponent};
use pi_coding_agent::modes::interactive::components::user_message::UserMessageComponent;
use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, REQUIRED_COLORS, Theme, set_theme_instance};
use pi_coding_agent::modes::interactive::theme::{TerminalTheme, get_editor_theme};
use pi_tui::components::editor::{EditorFixedCell, EditorHost, EditorOptions};
use pi_tui::components::text::Text;
use pi_tui::utils::strip_terminal_sequences;
use pi_tui::{Component, MarkdownTheme};

const OSC133_ZONE_START: &str = "\u{1b}]133;A\u{7}";
const OSC133_ZONE_END: &str = "\u{1b}]133;B\u{7}";
const OSC133_ZONE_FINAL: &str = "\u{1b}]133;C\u{7}";

fn theme() -> Arc<Theme> {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        pi_tui::set_keybindings(pi_tui::KeybindingsManager::new(
            pi_coding_agent::core::keybindings::keybindings(),
            Vec::new(),
        ));
    });
    let colors: Vec<(JsString, ColorValue)> = REQUIRED_COLORS
        .iter()
        .enumerate()
        .map(|(index, key)| {
            (
                JsString::from(*key),
                ColorValue::Text(JsString::from(format!(
                    "#{:02x}{:02x}{:02x}",
                    (16 + 7 * index) % 256,
                    (32 + 11 * index) % 256,
                    (48 + 13 * index) % 256
                ))),
            )
        })
        .collect();
    let theme = Arc::new(Theme::new(&colors, &colors, ColorMode::Truecolor, None, None).expect("test theme"));
    set_theme_instance(theme.clone());
    theme
}

fn plain(lines: &[JsString]) -> JsString {
    JsString::join(lines.iter().map(strip_terminal_sequences), "\n")
}

struct PlainMarkdownTheme;

impl MarkdownTheme for PlainMarkdownTheme {
    fn heading(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn link(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn link_url(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn code(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn code_block(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn code_block_border(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn quote(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn quote_border(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn hr(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn list_bullet(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn bold(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn italic(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn strikethrough(&self, text: &JsString) -> JsString {
        text.clone()
    }
    fn underline(&self, text: &JsString) -> JsString {
        text.clone()
    }
}

fn markdown_theme() -> std::rc::Rc<dyn MarkdownTheme> {
    std::rc::Rc::new(PlainMarkdownTheme)
}

fn assistant_message(content: Vec<AssistantContent>, stop_reason: StopReason) -> AssistantMessage {
    AssistantMessage {
        role: AssistantRole::Tag,
        content,
        api: "openai-responses".to_owned(),
        provider: "openai".to_owned(),
        model: "gpt-4o-mini".to_owned(),
        usage: Usage::default(),
        stop_reason,
        timestamp: 0.0,
        response_model: None,
        response_id: None,
        upstream_provider: None,
        request_prefix_hash: None,
        request_hashes: None,
        image_generation_result: None,
        diagnostics: None,
        error_message: None,
        retry_after_ms: None,
    }
}

fn text(value: &str) -> AssistantContent {
    AssistantContent::Text(TextContent::new(value))
}

fn thinking(value: &str) -> AssistantContent {
    AssistantContent::Thinking(ThinkingContent::new(value))
}

fn compaction(tokens_before: f64) -> CompactionSummaryMessage {
    CompactionSummaryMessage {
        role: CompactionSummaryRole::CompactionSummary,
        summary: "summary".into(),
        tokens_before,
        tokens_after: None,
        kept_from_previous_context_tokens: None,
        compacted_result_tokens: None,
        duration_ms: None,
        provider_native: None,
        timestamp: 0.0,
    }
}

struct NoopCell;

impl EditorFixedCell for NoopCell {
    fn place(&self, _row: i64, _col: i64) {}
    fn clear(&self) {}
    fn update(&self, _value: &JsString) -> bool {
        true
    }
}

struct TestHost;

impl EditorHost for TestHost {
    fn terminal_rows(&self) -> usize {
        24
    }

    fn request_render(&self) {}

    fn create_fixed_cell(&self) -> std::rc::Rc<dyn EditorFixedCell> {
        std::rc::Rc::new(NoopCell)
    }
}

impl ExtensionEditorHost for TestHost {
    fn suspend(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        Ok(())
    }
    fn resume(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        Ok(())
    }
    fn request_forced_render(&self) {}
}

fn app_keybindings() -> KeybindingsManager {
    KeybindingsManager::new(Default::default(), None)
}

fn custom_message(content: CustomMessageContent) -> CustomMessageValue {
    CustomMessageValue {
        custom_type: JsString::from("test"),
        content,
        display: true,
        details: None,
        timestamp: 0.0,
    }
}

fn user_entry(id: &str, parent_id: Option<&str>, content: &str) -> SessionEntry {
    SessionEntry::Known(KnownSessionEntry::Message(SessionMessageEntry {
        mailbox_store_refs: None,
        id: JsString::from(id.to_owned()),
        parent_id: parent_id.map(JsString::from),
        timestamp: JsString::from("2026-01-01T00:00:00.000Z"),
        message: Box::new(AgentMessage::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(JsString::from(content.to_owned())),
            input_source: None,
            provider_native: None,
            timestamp: 0.0,
        })),
    }))
}

fn assistant_entry(id: &str, parent_id: Option<&str>, text: &str) -> SessionEntry {
    let mut message = AssistantMessage::empty("anthropic-messages", "anthropic", "claude-sonnet-4", 0.0);
    message.content = vec![pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
        text,
    ))];
    message.stop_reason = StopReason::Stop;
    SessionEntry::Known(KnownSessionEntry::Message(SessionMessageEntry {
        mailbox_store_refs: None,
        id: JsString::from(id.to_owned()),
        parent_id: parent_id.map(JsString::from),
        timestamp: JsString::from("2026-01-01T00:00:00.000Z"),
        message: Box::new(AgentMessage::Assistant(Box::new(message))),
    }))
}

fn tool_only_assistant_entry(id: &str, parent_id: Option<&str>) -> SessionEntry {
    let mut message = AssistantMessage::empty("anthropic-messages", "anthropic", "claude-sonnet-4", 0.0);
    message.content = vec![pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
        format!("tc-{id}"),
        "read",
        (serde_json::json!({"path": "test.ts"})
            .as_object()
            .cloned()
            .expect("object"))
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>(),
    ))];
    message.stop_reason = StopReason::ToolUse;
    SessionEntry::Known(KnownSessionEntry::Message(SessionMessageEntry {
        mailbox_store_refs: None,
        id: JsString::from(id.to_owned()),
        parent_id: parent_id.map(JsString::from),
        timestamp: JsString::from("2026-01-01T00:00:00.000Z"),
        message: Box::new(AgentMessage::Assistant(Box::new(message))),
    }))
}

fn tool_result_entry(id: &str, parent_id: Option<&str>, tool_call_id: &str, text: &str) -> SessionEntry {
    SessionEntry::Known(KnownSessionEntry::Message(SessionMessageEntry {
        mailbox_store_refs: None,
        id: JsString::from(id.to_owned()),
        parent_id: parent_id.map(JsString::from),
        timestamp: JsString::from("2026-01-01T00:00:00.000Z"),
        message: Box::new(AgentMessage::ToolResult(pi_ai::types::ToolResultMessage {
            role: pi_ai::types::ToolResultRole::Tag,
            tool_call_id: tool_call_id.to_owned(),
            tool_name: "read".to_owned(),
            content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                text,
            ))],
            details: None,
            is_error: false,
            timestamp: 0.0,
        })),
    }))
}

fn model_change_entry(id: &str, parent_id: Option<&str>) -> SessionEntry {
    SessionEntry::Known(KnownSessionEntry::ModelChange(ModelChangeEntry {
        id: JsString::from(id.to_owned()),
        parent_id: parent_id.map(JsString::from),
        timestamp: JsString::from("2026-01-01T00:00:00.000Z"),
        provider: JsString::from("anthropic"),
        model_id: JsString::from("claude-sonnet-4"),
    }))
}

fn thinking_change_entry(id: &str, parent_id: Option<&str>) -> SessionEntry {
    SessionEntry::Known(KnownSessionEntry::ThinkingLevelChange(ThinkingLevelChangeEntry {
        id: JsString::from(id.to_owned()),
        parent_id: parent_id.map(JsString::from),
        timestamp: JsString::from("2026-01-01T00:00:00.000Z"),
        thinking_level: JsString::from("high"),
    }))
}

fn compaction_entry(id: &str, parent_id: &str, first_kept_entry_id: &str, summary: &str) -> SessionEntry {
    SessionEntry::Known(KnownSessionEntry::Compaction(CompactionEntry {
        id: JsString::from(id.to_owned()),
        parent_id: Some(JsString::from(parent_id.to_owned())),
        timestamp: JsString::from("2026-01-01T00:00:00.000Z"),
        summary: JsString::from(summary.to_owned()),
        first_kept_entry_id: JsString::from(first_kept_entry_id.to_owned()),
        tokens_before: 12_345.0,
        extra: Default::default(),
        duration_ms: None,
        details: None,
        provider_native: None,
        from_hook: None,
        first_kept_entry_index: None,
    }))
}

fn build_tree(entries: Vec<SessionEntry>) -> Vec<SessionTreeNode> {
    let mut nodes: Vec<SessionTreeNode> = entries
        .into_iter()
        .map(|entry| SessionTreeNode {
            entry,
            children: Vec::new(),
            label: None,
            label_timestamp: None,
        })
        .collect();
    let ids: Vec<(JsString, usize)> = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.entry.id().expect("fixture entry has id").clone(), index))
        .collect();
    let mut roots = Vec::new();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (index, node) in nodes.iter().enumerate() {
        match node.entry.parent_id() {
            None => roots.push(index),
            Some(parent_id) => {
                if let Some((_, parent_index)) = ids.iter().find(|(id, _)| id == parent_id) {
                    children[*parent_index].push(index);
                } else {
                    roots.push(index);
                }
            }
        }
    }
    fn build(index: usize, nodes: &mut Vec<SessionTreeNode>, children: &[Vec<usize>]) -> SessionTreeNode {
        let mut node = nodes[index].clone();
        node.children = children[index]
            .iter()
            .map(|child| build(*child, nodes, children))
            .collect();
        node
    }
    let result: Vec<SessionTreeNode> = roots.iter().map(|index| build(*index, &mut nodes, &children)).collect();
    result
}

fn tree_selector_from_tree(tree: Vec<SessionTreeNode>, leaf: &str) -> TreeSelectorComponent {
    TreeSelectorComponent::new(
        tree,
        Some(JsString::from(leaf.to_owned())),
        24.0,
        std::rc::Rc::new(|_, _filter_mode| {}),
        std::rc::Rc::new(|| {}),
        None,
        pi_coding_agent::modes::interactive::components::tree_selector::TreeSelectorOptions {
            initial_selected_id: None,
            initial_filter_mode: None,
        },
    )
}

fn tree_selector(entries: Vec<SessionEntry>, leaf: &str, filter: Option<FilterMode>) -> TreeSelectorComponent {
    TreeSelectorComponent::new(
        build_tree(entries),
        Some(JsString::from(leaf.to_owned())),
        24.0,
        std::rc::Rc::new(|_, _filter_mode| {}),
        std::rc::Rc::new(|| {}),
        None,
        pi_coding_agent::modes::interactive::components::tree_selector::TreeSelectorOptions {
            initial_selected_id: None,
            initial_filter_mode: filter,
        },
    )
}

fn selected_id(selector: &TreeSelectorComponent) -> Option<JsString> {
    selector.tree_list().borrow().selected_entry_id().cloned()
}

fn branching_tree() -> Vec<SessionEntry> {
    vec![
        user_entry("user-1", None, "first message"),
        assistant_entry("asst-1", Some("user-1"), "response 1"),
        user_entry("user-2", Some("asst-1"), "second message"),
        assistant_entry("asst-2", Some("user-2"), "response 2"),
        user_entry("user-3a", Some("asst-2"), "branch A start"),
        assistant_entry("asst-3a", Some("user-3a"), "branch A response"),
        user_entry("user-4a", Some("asst-3a"), "branch A deep"),
        assistant_entry("asst-4a", Some("user-4a"), "branch A leaf"),
        user_entry("user-3b", Some("asst-2"), "branch B start"),
        assistant_entry("asst-3b", Some("user-3b"), "branch B response"),
        user_entry("user-4b", Some("asst-3b"), "branch B deep"),
    ]
}

const CTRL_LEFT: &str = "\u{1b}[1;5D";
const CTRL_RIGHT: &str = "\u{1b}[1;5C";
const ALT_LEFT: &str = "\u{1b}[1;3D";
const ALT_RIGHT: &str = "\u{1b}[1;3C";
const UP: &str = "\u{1b}[A";
const DOWN: &str = "\u{1b}[B";

fn session_info(
    path: &str,
    name: Option<&str>,
    first_message: &str,
    modified_offset_ms: i64,
    archived: bool,
) -> pi_coding_agent::core::session_manager::SessionInfo {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or_default())
        .unwrap_or_default();
    pi_coding_agent::core::session_manager::SessionInfo {
        path: JsString::from(path.to_owned()),
        id: pi_js_compat::js_format!("id-{}", path),
        cwd: JsString::from("/repo"),
        name: name.map(JsString::from),
        is_archived: archived.then_some(true),
        parent_session_path: None,
        created: (now - modified_offset_ms) as f64,
        modified: (now - modified_offset_ms) as f64,
        message_count: 3,
        first_message: JsString::from(first_message.to_owned()),
    }
}

fn session_loader(sessions: Vec<pi_coding_agent::core::session_manager::SessionInfo>) -> SessionListLoader {
    std::rc::Rc::new(move |_progress| {
        let sessions = sessions.clone();
        Box::pin(async move { Ok(sessions) })
    })
}

fn build_session_selector(
    current: Vec<pi_coding_agent::core::session_manager::SessionInfo>,
    all: Vec<pi_coding_agent::core::session_manager::SessionInfo>,
    current_file: Option<&str>,
) -> SessionSelectorComponent {
    SessionSelectorComponent::new(
        session_loader(current),
        session_loader(all),
        std::rc::Rc::new(|_| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        pi_coding_agent::modes::interactive::components::session_selector::SessionSelectorOptions {
            rename_session: None,
            show_rename_hint: None,
            keybindings: None,
            control_db_path: None,
            archived_sessions_loader: None,
            current_session_file_path: current_file.map(JsString::from).as_ref(),
        },
    )
}

fn assistant_with_usage(
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    cost: f64,
) -> pi_ai::types::AssistantMessage {
    let mut message = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux-1", 0.0);
    message.usage.input = input;
    message.usage.output = output;
    message.usage.cache_read = cache_read;
    message.usage.cache_write = cache_write;
    message.usage.cost.total = cost;
    message.stop_reason = StopReason::Stop;
    message
}

// Shared support is compiled once per integration target.
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

#[path = "interactive_components_c/part_1.rs"]
mod part_1;

#[path = "interactive_components_c/part_2.rs"]
mod part_2;

#[path = "interactive_components_c/part_3.rs"]
mod part_3;

#[path = "interactive_components_c/part_4.rs"]
mod part_4;
