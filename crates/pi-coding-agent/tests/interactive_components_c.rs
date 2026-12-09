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
        image_generation_result: None,
        diagnostics: None,
        error_message: None,
        retry_after_ms: None,
    }
}

#[test]
fn mermaid_mode_updates_existing_user_message() {
    use pi_coding_agent::core::settings_manager::MermaidRenderingMode;
    use std::cell::Cell;
    use std::rc::Rc;

    theme();
    let mode = Rc::new(Cell::new(MermaidRenderingMode::Off));
    let mut message = UserMessageComponent::new("```mermaid\ngraph TD\n A --> B\n```", None, 0);
    assert!(plain(&message.render(80)).contains("graph TD"));
    let source = mode.clone();
    message.set_mermaid_mode_source(Rc::new(move || source.get()));
    assert!(plain(&message.render(80)).contains("graph TD"));
    mode.set(MermaidRenderingMode::Final);
    assert!(!plain(&message.render(80)).contains("graph TD"));
    mode.set(MermaidRenderingMode::Off);
    assert!(plain(&message.render(80)).contains("graph TD"));
}

#[test]
fn assistant_mermaid_respects_streaming_and_excludes_thinking() {
    use pi_coding_agent::core::settings_manager::MermaidRenderingMode;
    use std::cell::Cell;
    use std::rc::Rc;

    theme();
    let diagram = "```mermaid\ngraph TD\n A --> B\n```";
    let mode = Rc::new(Cell::new(MermaidRenderingMode::Final));
    let mut narration = ThinkingContent::new(diagram);
    narration.thinking_signature = Some("Eg0KC0IJbmFycmF0aW9u".to_owned());
    let mut message = AssistantMessageComponent::new(
        Some(assistant_message(
            vec![thinking(diagram), text(diagram), AssistantContent::Thinking(narration)],
            StopReason::Stop,
        )),
        false,
        None,
        None,
        0,
    );
    assert_eq!(
        plain(&message.render(80))
            .to_utf8()
            .unwrap()
            .matches("graph TD")
            .count(),
        3
    );
    let source = mode.clone();
    message.set_mermaid_mode_source(Rc::new(move || source.get()));
    message.set_streaming(true);
    assert_eq!(
        plain(&message.render(80))
            .to_utf8()
            .unwrap()
            .matches("graph TD")
            .count(),
        3
    );
    message.set_streaming(false);
    assert_eq!(
        plain(&message.render(80))
            .to_utf8()
            .unwrap()
            .matches("graph TD")
            .count(),
        1
    );
    mode.set(MermaidRenderingMode::Streaming);
    message.set_streaming(true);
    assert_eq!(
        plain(&message.render(80))
            .to_utf8()
            .unwrap()
            .matches("graph TD")
            .count(),
        1
    );
}

fn text(value: &str) -> AssistantContent {
    AssistantContent::Text(TextContent::new(value))
}

fn thinking(value: &str) -> AssistantContent {
    AssistantContent::Thinking(ThinkingContent::new(value))
}

#[test]
fn branch_summary_collapsed_and_expanded() {
    theme();
    let message = BranchSummaryMessage {
        role: BranchSummaryRole::BranchSummary,
        summary: JsString::from("the summary"),
        from_id: JsString::from("from"),
        timestamp: 0.0,
    };
    let mut component = BranchSummaryMessageComponent::new(message, Some(markdown_theme()));
    let collapsed = plain(&component.render(60));
    assert!(collapsed.contains("[branch]"));
    assert!(collapsed.contains("Branch summary ("));
    assert!(collapsed.contains("to expand)"));

    component.set_expanded(true);
    let expanded = plain(&component.render(60));
    assert!(expanded.contains("Branch Summary"));
    assert!(expanded.contains("the summary"));
    assert!(!expanded.contains("to expand)"));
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

#[test]
fn compaction_summary_shows_duration() {
    theme();
    let mut message = compaction(1234.0);
    message.duration_ms = Some(4567.0);
    let mut component = CompactionSummaryMessageComponent::new(message, Some(markdown_theme()));
    let rendered = plain(&component.render(120));
    assert!(rendered.contains("Compacted from 1.2k tokens in 4.6s"), "{rendered:?}");
}

#[test]
fn compaction_summary_shows_after_kept_and_remote_result() {
    theme();
    let mut message = compaction(286_705.0);
    message.tokens_after = Some(31_234.0);
    message.kept_from_previous_context_tokens = Some(26_667.0);
    message.compacted_result_tokens = Some(4567.0);
    let mut component = CompactionSummaryMessageComponent::new(message, Some(markdown_theme()));
    let rendered = plain(&component.render(140));
    assert!(
        rendered.contains("Compacted from 286.7k to 31.2k tokens"),
        "{rendered:?}"
    );
    assert!(rendered.contains("kept 26.7k tokens"), "{rendered:?}");
    assert!(rendered.contains("remote result 4.6k tokens"), "{rendered:?}");
    assert!(!rendered.contains("saved"), "{rendered:?}");
}

#[test]
fn assistant_adds_osc_zone_markers_without_tool_calls() {
    theme();
    let component = AssistantMessageComponent::new(
        Some(assistant_message(vec![text("hello")], StopReason::Stop)),
        false,
        Some(markdown_theme()),
        None,
        1,
    );
    let mut component = component;
    let lines = component.render(40);
    assert!(!lines.is_empty());
    assert!(lines[0].contains(OSC133_ZONE_START));
    assert!(
        lines[lines.len() - 1].starts_with(format!("{OSC133_ZONE_END}{OSC133_ZONE_FINAL}")),
        "{:?}",
        lines[lines.len() - 1]
    );
}

#[test]
fn assistant_skips_osc_markers_with_tool_calls() {
    theme();
    let message = assistant_message(
        vec![
            text("calling tool"),
            AssistantContent::ToolCall(ToolCall::new(
                "tool-1",
                "read",
                (serde_json::json!({"path": "file.txt"})
                    .as_object()
                    .cloned()
                    .expect("object"))
                .into_iter()
                .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                .collect::<pi_js_compat::js_json::JsObject>(),
            )),
        ],
        StopReason::ToolUse,
    );
    let mut component = AssistantMessageComponent::new(Some(message), false, Some(markdown_theme()), None, 1);
    let rendered = JsString::join(component.render(60), "\n");
    assert!(!rendered.contains(OSC133_ZONE_START));
    assert!(!rendered.contains(OSC133_ZONE_END));
    assert!(!rendered.contains(OSC133_ZONE_FINAL));
}

#[test]
fn assistant_renders_hosted_search_card_without_opaque_payload() {
    theme();
    let blocks = [
        serde_json::json!({"type":"server_tool_use","id":"srvtoolu_1","name":"web_search","input":{"query":"garden hours"}}),
        serde_json::json!({"type":"web_search_tool_result","tool_use_id":"srvtoolu_1","content":[
            {"type":"web_search_result","title":"City Garden Hours","url":"https://example.org/garden","encrypted_content":"opaque-token"}]}),
    ];
    let mut content: Vec<_> = blocks
        .into_iter()
        .map(|raw| AssistantContent::HostedTool(Box::new(pi_ai::types::HostedToolContent::new(raw.into()))))
        .collect();
    content.push(text("The garden is open daily."));
    let message = assistant_message(content, StopReason::Stop);
    let mut component = AssistantMessageComponent::new(Some(message), true, Some(markdown_theme()), None, 1);
    let rendered = plain(&component.render(80));
    let query = rendered.find("garden hours").expect("search query");
    let results = rendered.find("1 result").expect("result count");
    let title = rendered.find("City Garden Hours").expect("result title");
    let answer = rendered.find("The garden is open daily.").expect("answer text");
    assert!(query < results && results < title && title < answer, "{rendered:?}");
    assert!(!rendered.contains("opaque-token"));
}

#[test]
fn assistant_renders_length_stop_with_hidden_thinking_label() {
    theme();
    let message = assistant_message(vec![thinking("private reasoning")], StopReason::Length);
    let mut component = AssistantMessageComponent::new(Some(message), true, Some(markdown_theme()), None, 1);
    let rendered = JsString::join(component.render(80), "\n");
    assert!(rendered.contains("Thinking..."));
    assert!(rendered.contains("Error: Model stopped because it reached the maximum output token limit."));
}

#[test]
fn assistant_collapses_consecutive_hidden_thinking_slots() {
    theme();
    let message = assistant_message(
        vec![
            thinking("first thought"),
            thinking(""),
            thinking("second thought"),
            text("answer"),
        ],
        StopReason::Stop,
    );
    let mut component = AssistantMessageComponent::new(Some(message), true, Some(markdown_theme()), None, 1);
    let rendered = plain(&component.render(80));
    assert_eq!(
        (rendered.len() - rendered.replace("Thinking...", "").len()) / "Thinking...".len(),
        1
    );
    assert!(rendered.contains("answer"));
}

#[test]
fn assistant_uses_configured_output_padding() {
    theme();
    let message = assistant_message(vec![text("hello"), thinking("reasoning")], StopReason::Stop);
    let mut component = AssistantMessageComponent::new(Some(message), false, Some(markdown_theme()), None, 1);
    let lines: Vec<JsString> = component.render(80).iter().map(strip_terminal_sequences).collect();
    assert!(lines.iter().any(|line| line.contains(" hello")), "{lines:?}");
    assert!(lines.iter().any(|line| line.contains(" reasoning")), "{lines:?}");

    component.set_output_pad(0);
    let lines: Vec<JsString> = component.render(80).iter().map(strip_terminal_sequences).collect();
    assert!(lines.iter().any(|line| line.starts_with("hello")), "{lines:?}");
    assert!(lines.iter().any(|line| line.starts_with("reasoning")), "{lines:?}");
}

#[test]
fn user_message_keeps_height_and_zone_markers() {
    theme();
    let mut component = UserMessageComponent::new("hello", Some(markdown_theme()), 1);
    let lines = component.render(20);
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].contains(OSC133_ZONE_START));
    assert!(lines[0].ends_with("\u{1b}[49m"), "{:?}", lines[0]);
    assert!(!lines[0].contains(OSC133_ZONE_END));
    assert!(lines[1].contains("hello"));
    assert!(lines[2].starts_with(format!("{OSC133_ZONE_END}{OSC133_ZONE_FINAL}")));
    assert!(lines[2].ends_with("\u{1b}[49m"), "{:?}", lines[2]);
}

#[test]
fn user_message_uses_configured_output_padding() {
    theme();
    let mut padded = UserMessageComponent::new("hello", Some(markdown_theme()), 1);
    let lines: Vec<JsString> = padded.render(40).iter().map(strip_terminal_sequences).collect();
    assert!(lines.iter().any(|line| line.starts_with(" hello")), "{lines:?}");

    let mut unpadded = UserMessageComponent::new("hello", Some(markdown_theme()), 0);
    let lines: Vec<JsString> = unpadded.render(40).iter().map(strip_terminal_sequences).collect();
    assert!(lines.iter().any(|line| line.starts_with("hello")), "{lines:?}");
}

#[test]
fn user_message_transit_styles_and_label_are_reversible() {
    let theme = theme();
    use pi_coding_agent::modes::interactive::theme::ThemeColor;
    let mut component = UserMessageComponent::new("hello **pending**", None, 1);
    let normal = component.render(40);
    assert!(JsString::join(&normal, "\n").contains(theme.fg(ThemeColor::UserMessageText, "hello ")));
    assert!(!plain(&normal).contains("sending…"));
    component.set_in_transit(true);
    let transit = component.render(40);
    let rendered = JsString::join(&transit, "\n");
    assert!(rendered.contains(theme.fg(ThemeColor::Dim, "hello ")));
    assert!(rendered.contains(theme.fg(ThemeColor::Muted, "⧗ sending…")));
    assert_eq!(transit.len(), normal.len() + 1);
    assert!(plain(&transit).contains("hello pending"));
    for state in [true, false, true, false, false] {
        component.set_in_transit(state);
        assert_eq!(component.render(40), if state { &transit } else { &normal }.clone());
    }
}

#[test]
fn user_message_markdown_variants_keep_box_and_zone_boundaries() {
    theme();
    for (text, pad, width, in_transit, expected) in [
        ("hello", 1, 40, false, "hello"),
        ("# Heading\n\nSome **bold** text.", 1, 40, false, "Some bold text."),
        ("1. first\n2. second", 0, 30, false, "2. second"),
        ("mixed Case", 1, 80, true, "mixed Case"),
        ("suffix", 1, 15, true, "suffix"),
    ] {
        let mut message = UserMessageComponent::new(text, None, pad);
        message.set_in_transit(in_transit);
        let lines = message.render(width);
        let rendered = plain(&lines);
        assert!(rendered.contains(expected), "{text:?}: {rendered:?}");
        assert_eq!(rendered.contains("⧗ sending…"), in_transit);
        assert!(lines[0].contains(OSC133_ZONE_START));
        assert!(
            lines
                .last()
                .unwrap()
                .starts_with(format!("{OSC133_ZONE_END}{OSC133_ZONE_FINAL}"))
        );
        assert!(lines.iter().all(|line| pi_tui::utils::visible_width(line) == width));
        if text.starts_with('#') {
            assert!(rendered.contains("Heading"));
        } else if text.starts_with("1.") {
            assert!(rendered.contains("1. first"));
        }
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

#[test]
fn bordered_loader_renders_message_without_animation() {
    use std::cell::Cell;

    theme();
    let renders = std::rc::Rc::new(Cell::new(0));
    let counter = renders.clone();
    let mut loader = BorderedLoader::new(
        std::rc::Rc::new(move || counter.set(counter.get() + 1)),
        pi_coding_agent::modes::interactive::theme::current_theme(),
        "Working...",
        BorderedLoaderOptions::default(),
    );
    let calls_after_construction = renders.get();
    assert_eq!(calls_after_construction, 1);
    assert!(plain(&loader.render(80)).contains("Working..."));
    assert!(plain(&loader.render(80)).contains("cancel"));
    assert_eq!(renders.get(), calls_after_construction);
    loader.dispose();
}

#[test]
fn bordered_loader_cancels_on_cancel_key() {
    use std::cell::Cell;

    theme();
    let aborted = std::rc::Rc::new(Cell::new(false));
    let flag = aborted.clone();
    let mut loader = BorderedLoader::new(
        std::rc::Rc::new(|| {}),
        pi_coding_agent::modes::interactive::theme::current_theme(),
        "Working...",
        BorderedLoaderOptions::default(),
    );
    loader.set_on_abort(Some(std::rc::Rc::new(move || flag.set(true))));
    loader.handle_input(&JsString::from("\u{1b}"));
    assert!(aborted.get());
    assert!(loader.signal().aborted());
    loader.dispose();
}

#[test]
fn extension_input_submits_and_cancels() {
    use std::cell::RefCell;

    theme();
    let submitted: std::rc::Rc<RefCell<Vec<JsString>>> = std::rc::Rc::new(RefCell::new(Vec::new()));
    let cancelled = std::rc::Rc::new(std::cell::Cell::new(false));
    let submit = submitted.clone();
    let cancel = cancelled.clone();
    let mut input = ExtensionInputComponent::new(
        &JsString::from("Name"),
        None,
        std::rc::Rc::new(move |value| submit.borrow_mut().push(value)),
        std::rc::Rc::new(move || cancel.set(true)),
        ExtensionInputOptions::default(),
    );
    for character in ["a", "b", "c"] {
        input.handle_input(&JsString::from(character));
    }
    assert!(plain(&input.render(60)).contains("Name"));
    input.handle_input(&JsString::from("\r"));
    assert_eq!(*submitted.borrow(), vec!["abc"]);

    input.handle_input(&JsString::from("\u{1b}"));
    assert!(cancelled.get());
}

#[test]
fn extension_input_masks_secret_values() {
    theme();
    let mut input = ExtensionInputComponent::new(
        &JsString::from("Secret"),
        None,
        std::rc::Rc::new(|_| {}),
        std::rc::Rc::new(|| {}),
        ExtensionInputOptions {
            secret: true,
            ..Default::default()
        },
    );
    for character in ["s", "e", "c"] {
        input.handle_input(&JsString::from(character));
    }
    let rendered = plain(&input.render(60));
    assert!(!rendered.contains("sec"), "{rendered:?}");
}

#[test]
fn extension_editor_submits_typed_text() {
    use std::cell::RefCell;

    theme();
    let submitted: std::rc::Rc<RefCell<Vec<JsString>>> = std::rc::Rc::new(RefCell::new(Vec::new()));
    let submit = submitted.clone();
    let host: std::rc::Rc<dyn ExtensionEditorHost> = std::rc::Rc::new(TestHost);
    let mut editor = ExtensionEditorComponent::new(
        host,
        app_keybindings(),
        &JsString::from("Compose"),
        Some(&JsString::from("prefill")),
        std::rc::Rc::new(move |value| submit.borrow_mut().push(value)),
        std::rc::Rc::new(|| {}),
        pi_coding_agent::modes::interactive::components::extension_editor::ExtensionEditorOptions {
            editor: EditorOptions::default(),
            external_editor_command: None,
        },
    );
    let rendered = plain(&editor.render(80));
    assert!(rendered.contains("Compose"));
    assert!(rendered.contains("prefill"));
    assert!(rendered.contains("submit"));
    editor.handle_input(&JsString::from("\r"));
    assert_eq!(*submitted.borrow(), vec!["prefill"]);
}

#[test]
fn extension_editor_cancels_on_escape() {
    use std::cell::Cell;

    theme();
    let cancelled = std::rc::Rc::new(Cell::new(false));
    let flag = cancelled.clone();
    let host: std::rc::Rc<dyn ExtensionEditorHost> = std::rc::Rc::new(TestHost);
    let mut editor = ExtensionEditorComponent::new(
        host,
        app_keybindings(),
        &JsString::from("Compose"),
        None,
        std::rc::Rc::new(|_| {}),
        std::rc::Rc::new(move || flag.set(true)),
        pi_coding_agent::modes::interactive::components::extension_editor::ExtensionEditorOptions {
            editor: EditorOptions::default(),
            external_editor_command: None,
        },
    );
    editor.handle_input(&JsString::from("\u{1b}"));
    assert!(cancelled.get());
}

#[test]
fn first_time_setup_walks_theme_then_analytics() {
    use std::cell::RefCell;

    theme();
    let previews: std::rc::Rc<RefCell<Vec<TerminalTheme>>> = std::rc::Rc::new(RefCell::new(Vec::new()));
    let submitted: std::rc::Rc<RefCell<Vec<FirstTimeSetupResult>>> = std::rc::Rc::new(RefCell::new(Vec::new()));
    let preview = previews.clone();
    let submit = submitted.clone();
    let mut setup = FirstTimeSetupComponent::new(FirstTimeSetupOptions {
        detected_theme: TerminalTheme::Dark,
        on_theme_preview: std::rc::Rc::new(move |theme| preview.borrow_mut().push(theme)),
        on_submit: std::rc::Rc::new(move |result| submit.borrow_mut().push(result)),
        on_cancel: std::rc::Rc::new(|| {}),
    });
    let first = plain(&setup.render(100));
    assert!(first.contains("Welcome to pi, the minimal coding agent."), "{first:?}");
    assert!(first.contains("Pick a theme."), "{first:?}");
    assert!(first.contains("Detected system appearance: dark"), "{first:?}");

    setup.handle_input(&JsString::from("j"));
    assert_eq!(*previews.borrow(), vec![TerminalTheme::Light]);
    let second = plain(&setup.render(100));
    assert!(second.contains("Detected system appearance: dark"), "{second:?}");

    setup.handle_input(&JsString::from("\r"));
    let analytics = plain(&setup.render(100));
    assert!(
        analytics.contains("Opt-in to anonymous usage data sharing?"),
        "{analytics:?}"
    );

    setup.handle_input(&JsString::from("j"));
    setup.handle_input(&JsString::from("\r"));
    assert_eq!(
        *submitted.borrow(),
        vec![FirstTimeSetupResult {
            theme: TerminalTheme::Light,
            share_analytics: false,
        }]
    );
}

#[test]
fn first_time_setup_cancel_skips() {
    use std::cell::Cell;

    theme();
    let cancelled = std::rc::Rc::new(Cell::new(false));
    let flag = cancelled.clone();
    let mut setup = FirstTimeSetupComponent::new(FirstTimeSetupOptions {
        detected_theme: TerminalTheme::Light,
        on_theme_preview: std::rc::Rc::new(|_| {}),
        on_submit: std::rc::Rc::new(|_| {}),
        on_cancel: std::rc::Rc::new(move || flag.set(true)),
    });
    setup.handle_input(&JsString::from("\u{1b}"));
    assert!(cancelled.get());
}

#[test]
fn custom_editor_routes_app_actions_and_interrupt() {
    use std::cell::Cell;

    theme();
    let interrupted = std::rc::Rc::new(Cell::new(false));
    let flag = interrupted.clone();
    let mut editor = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions::default(),
    )
    .expect("editor");
    editor.on_action(
        "app.interrupt",
        std::rc::Rc::new(move || {
            flag.set(true);
            true
        }),
    );
    editor.handle_input(&JsString::from("\u{1b}"));
    assert!(interrupted.get());
}

#[test]
fn custom_editor_escape_cancels_history_search_before_app_interrupt() {
    use std::cell::Cell;

    theme();
    let directory = tempfile::tempdir().expect("temporary control database directory");
    let database_path = directory.path().join("control.sqlite");
    let mut editor = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions {
            prompt_history_control_db_path: Some(JsString::from(database_path.to_string_lossy().into_owned())),
            ..Default::default()
        },
    )
    .expect("editor");
    editor
        .add_to_history(&JsString::from("check tests"))
        .expect("persist history");
    editor.set_text(&JsString::from("check"));

    let escapes = std::rc::Rc::new(Cell::new(0));
    let escape_sink = escapes.clone();
    editor.on_escape = Some(std::rc::Rc::new(move || escape_sink.set(escape_sink.get() + 1)));
    editor.handle_input(&JsString::from("\u{12}"));
    assert!(editor.editor().is_history_search_active());
    editor.handle_input(&JsString::from("\u{1b}"));

    assert!(!editor.editor().is_history_search_active());
    assert_eq!(editor.get_text(), "check");
    assert_eq!(escapes.get(), 0);
}

#[test]
fn custom_editor_ctrl_cancels_history_search_before_app_clear() {
    use std::cell::Cell;

    theme();
    let mut editor = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions::default(),
    )
    .expect("editor");
    editor.set_history(vec![JsString::from("check tests")]);
    editor.set_text(&JsString::from("check"));

    let clears = std::rc::Rc::new(Cell::new(0));
    let clear_sink = clears.clone();
    editor.on_action(
        "app.clear",
        std::rc::Rc::new(move || {
            clear_sink.set(clear_sink.get() + 1);
            true
        }),
    );
    editor.handle_input(&JsString::from("\u{12}"));
    editor.handle_input(&JsString::from(" t"));
    assert!(editor.editor().is_history_search_active());
    editor.handle_input(&JsString::from("\u{3}"));

    assert!(!editor.editor().is_history_search_active());
    assert_eq!(editor.get_text(), "check");
    assert_eq!(clears.get(), 0);
}

#[test]
fn custom_editor_exits_only_when_empty() {
    use std::cell::Cell;

    theme();
    let exited = std::rc::Rc::new(Cell::new(0));
    let counter = exited.clone();
    let mut editor = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions::default(),
    )
    .expect("editor");
    editor.on_action(
        "app.exit",
        std::rc::Rc::new(move || {
            counter.set(counter.get() + 1);
            true
        }),
    );
    editor.set_text(&JsString::from("content"));
    editor.handle_input(&JsString::from("\u{4}"));
    assert_eq!(exited.get(), 0);

    editor.set_text(&JsString::from(""));
    editor.handle_input(&JsString::from("\u{4}"));
    assert_eq!(exited.get(), 1);
}

#[test]
fn custom_editor_persists_history_through_the_control_db() {
    theme();
    let directory = tempfile::tempdir().expect("temp dir");
    let control_db = directory.path().join("control.db");
    let control_db = control_db.to_string_lossy().into_owned();
    let legacy = directory.path().join("prompt-history.json");
    std::fs::write(&legacy, r#"["legacy one", "legacy two", 7]"#).expect("legacy history");

    let mut editor = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions {
            legacy_prompt_history_path: Some(JsString::from(legacy.to_string_lossy().into_owned())),
            prompt_history_control_db_path: Some(JsString::from(control_db.clone())),
            ..Default::default()
        },
    )
    .expect("editor");
    assert_eq!(editor.get_history(), vec!["legacy one", "legacy two"]);

    editor
        .add_to_history(&JsString::from("newest"))
        .expect("record history");
    assert_eq!(editor.get_history(), vec!["newest", "legacy one", "legacy two"]);

    let reopened = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions {
            prompt_history_control_db_path: Some(JsString::from(control_db)),
            ..Default::default()
        },
    )
    .expect("reopened editor");
    assert_eq!(reopened.get_history().first(), Some(&JsString::from("newest")));
}

#[test]
fn custom_editor_filters_legacy_history() {
    theme();
    let directory = tempfile::tempdir().expect("temp dir");
    let control_db = directory.path().join("control.db");
    let legacy = directory.path().join("prompt-history.json");
    std::fs::write(&legacy, r#"["keep", "drop"]"#).expect("legacy history");

    let editor = CustomEditor::new(
        std::rc::Rc::new(TestHost),
        get_editor_theme(),
        app_keybindings(),
        CustomEditorOptions {
            legacy_prompt_history_path: Some(JsString::from(legacy.to_string_lossy().into_owned())),
            prompt_history_control_db_path: Some(JsString::from(control_db.to_string_lossy().into_owned())),
            prompt_history_filter: Some(std::rc::Rc::new(|entry: &JsString| entry == "keep")),
            ..Default::default()
        },
    )
    .expect("editor");
    assert_eq!(editor.get_history(), vec!["keep"]);
}

#[test]
fn custom_entry_renders_renderer_output_and_tracks_expansion() {
    use std::sync::Mutex;

    theme();
    let seen: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let renderer: pi_coding_agent::core::extensions::types::EntryRenderer =
        Arc::new(move |entry: &CustomEntry, options: &EntryRenderOptions, _theme| {
            record.lock().unwrap().push(options.expanded);
            Some(std::rc::Rc::new(std::cell::RefCell::new(Text::new(
                js_format!("custom {}", entry.custom_type),
                0,
                0,
            ))))
        });
    let entry = CustomEntry {
        custom_type: JsString::from("test"),
        data: None,
        id: JsString::from("entry"),
        parent_id: None,
        timestamp: JsString::from("2026-01-01T00:00:00.000Z"),
    };
    let mut component = CustomEntryComponent::new(
        entry,
        renderer,
        pi_coding_agent::modes::interactive::components::custom_entry::CustomEntryComponentOptions {
            session_id: "fixture".into(),
            request_render: std::rc::Rc::new(|| Ok(false)),
        },
    );
    assert!(component.has_content());
    let rendered = plain(&component.render(40));
    assert!(rendered.contains("custom test"), "{rendered:?}");
    assert_eq!(*seen.lock().unwrap(), vec![false]);

    component.set_expanded(true);
    assert_eq!(*seen.lock().unwrap(), vec![false, true]);
}

#[test]
fn custom_entry_without_renderer_output_has_no_content() {
    theme();
    let renderer: pi_coding_agent::core::extensions::types::EntryRenderer = Arc::new(|_entry, _options, _theme| None);
    let entry = CustomEntry {
        custom_type: JsString::from("test"),
        data: None,
        id: JsString::from("entry"),
        parent_id: None,
        timestamp: JsString::from("2026-01-01T00:00:00.000Z"),
    };
    let mut component = CustomEntryComponent::new(
        entry,
        renderer,
        pi_coding_agent::modes::interactive::components::custom_entry::CustomEntryComponentOptions {
            session_id: "fixture".into(),
            request_render: std::rc::Rc::new(|| Ok(false)),
        },
    );
    assert!(!component.has_content());
    assert!(component.render(40).iter().all(|line| line.trim().is_empty()));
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

#[test]
fn custom_message_default_rendering_uses_label_and_markdown() {
    theme();
    let mut component = CustomMessageComponent::new(
        custom_message(CustomMessageContent::Text(JsString::from("hello **world**"))),
        None,
        Some(markdown_theme()),
    );
    let rendered = plain(&component.render(40));
    assert!(rendered.contains("[test]"), "{rendered:?}");
    assert!(rendered.contains("hello world"), "{rendered:?}");
}

#[test]
fn custom_message_renderer_throw_uses_default_on_each_rebuild() {
    theme();
    let message = custom_message(CustomMessageContent::Text(JsString::from("hello **world**")));
    let mut default = CustomMessageComponent::new(message.clone(), None, Some(markdown_theme()));
    let renderer: pi_coding_agent::core::extensions::types::MessageRenderer =
        Arc::new(|_, _, _| panic!("fixture renderer throw"));
    let mut throwing = CustomMessageComponent::new(message, Some(renderer), Some(markdown_theme()));
    assert_eq!(throwing.render(40), default.render(40));
    throwing.set_expanded(true);
    default.set_expanded(true);
    assert_eq!(throwing.render(40), default.render(40));
    throwing.invalidate();
    default.invalidate();
    assert_eq!(throwing.render(40), default.render(40));
}

#[test]
fn custom_message_renderer_receives_expansion_updates() {
    use std::sync::Mutex;

    theme();
    let options_seen: Arc<Mutex<Vec<MessageRenderOptions>>> = Arc::new(Mutex::new(Vec::new()));
    let record = options_seen.clone();
    let renderer: pi_coding_agent::core::extensions::types::MessageRenderer =
        Arc::new(move |_message, options, _theme| {
            record.lock().unwrap().push(*options);
            Some(std::rc::Rc::new(std::cell::RefCell::new(Text::new("custom", 0, 0))))
        });
    let mut component = CustomMessageComponent::new(
        custom_message(CustomMessageContent::Text(JsString::from("custom"))),
        Some(renderer),
        Some(markdown_theme()),
    );
    let rendered: Vec<JsString> = component.render(40).iter().map(strip_terminal_sequences).collect();
    assert!(rendered.iter().any(|line| line.starts_with("custom")), "{rendered:?}");
    assert!(!options_seen.lock().unwrap()[0].expanded);

    component.set_expanded(true);
    let rendered: Vec<JsString> = component.render(40).iter().map(strip_terminal_sequences).collect();
    assert!(rendered.iter().any(|line| line.starts_with("custom")), "{rendered:?}");
    assert!(options_seen.lock().unwrap().last().unwrap().expanded);
}

#[test]
fn bash_execution_streams_output_and_formats_completion() {
    theme();
    let mut component = BashExecutionComponent::new(
        "echo hi",
        std::rc::Rc::new(|| {}),
        false,
        BashExecutionOptions::default(),
    );
    component.append_output("hel");
    component.append_output("lo\r\nsecond\rthird\n");
    assert_eq!(component.get_output(), "hello\nsecond\nthird\n");
    assert_eq!(component.get_command(), "echo hi");

    let rendered = plain(&component.render(60));
    assert!(rendered.contains("$ echo hi"), "{rendered:?}");
    assert!(rendered.contains("hello"), "{rendered:?}");
    assert!(rendered.contains("Running..."), "{rendered:?}");

    component.set_complete(Some(0.0), false, None, None);
    let rendered = plain(&component.render(60));
    assert!(!rendered.contains("Running..."), "{rendered:?}");
    assert!(!rendered.contains("(exit"), "{rendered:?}");
}

#[test]
fn bash_execution_reports_error_exit_and_cancellation() {
    theme();
    let mut component =
        BashExecutionComponent::new("false", std::rc::Rc::new(|| {}), false, BashExecutionOptions::default());
    component.set_complete(Some(3.0), false, None, None);
    assert!(plain(&component.render(60)).contains("(exit 3)"));

    let mut cancelled = BashExecutionComponent::new(
        "sleep 10",
        std::rc::Rc::new(|| {}),
        false,
        BashExecutionOptions::default(),
    );
    cancelled.set_complete(None, true, None, None);
    assert!(plain(&cancelled.render(60)).contains("(cancelled)"));
}

#[test]
fn bash_execution_preview_hides_extra_lines_and_warns_on_truncation() {
    theme();
    let mut component = BashExecutionComponent::new(
        "seq 1 30",
        std::rc::Rc::new(|| {}),
        false,
        BashExecutionOptions::default(),
    );
    let output: String = (1..=30).map(|value| format!("line {value}\n")).collect();
    component.append_output(&output);
    component.set_complete(Some(0.0), false, None, None);
    let rendered = plain(&component.render(80));
    assert!(rendered.contains("... 11 more lines ("), "{rendered:?}");
    assert!(!rendered.contains("line 10\n"), "{rendered:?}");
    assert!(rendered.contains("line 30"), "{rendered:?}");

    component.set_expanded(true);
    let rendered = plain(&component.render(80));
    assert!(rendered.contains("to collapse"), "{rendered:?}");
    assert!(rendered.contains("line 1"), "{rendered:?}");
}

#[test]
fn bash_execution_strips_ansi_and_tracks_elapsed_timer() {
    use std::cell::Cell;

    theme();
    let renders = std::rc::Rc::new(Cell::new(0));
    let counter = renders.clone();
    let mut component = BashExecutionComponent::new(
        "echo",
        std::rc::Rc::new(move || counter.set(counter.get() + 1)),
        true,
        BashExecutionOptions {
            show_elapsed: Some(true),
        },
    );
    component.append_output("\u{1b}[31mred\u{1b}[0m");
    assert_eq!(component.get_output(), "red");
    let deadline = component.next_timer_deadline().expect("timer");
    let renders_before = renders.get();
    assert!(component.poll_timer(deadline));
    assert!(renders.get() > renders_before);
    component.dispose();
    assert!(component.next_timer_deadline().is_none());
    assert!(!component.poll_timer(deadline + std::time::Duration::from_secs(5)));
}

#[test]
fn armin_animates_and_renders_message() {
    theme();
    let mut component = ArminComponent::new(std::rc::Rc::new(|| {}));
    assert!(["typewriter", "scanline", "rain", "fade", "crt", "glitch", "dissolve"].contains(&component.effect()));
    let mut now = std::time::Instant::now();
    for _ in 0..2000 {
        now += std::time::Duration::from_millis(50);
        component.poll(now);
        if !component.is_running() {
            break;
        }
    }
    // Source discrepancy: `rain` never settles the two all-background columns,
    // so that effect animates forever. Every other effect reaches the final grid.
    if component.effect() == "rain" {
        assert!(component.is_running());
    } else {
        assert!(!component.is_running(), "effect {} did not finish", component.effect());
    }
    let rendered = plain(&component.render(40));
    assert!(rendered.contains("ARMIN SAYS HI"), "{rendered:?}");
    assert_eq!(component.current_grid().len(), 18);
    component.dispose();
}

#[test]
fn armin_advances_once_per_due_poll_after_a_delay() {
    theme();
    let renders = std::rc::Rc::new(std::cell::Cell::new(0));
    let render_count = renders.clone();
    let mut component = ArminComponent::new(std::rc::Rc::new(move || render_count.set(render_count.get() + 1)));
    let first_deadline = component.next_deadline().expect("animation is scheduled");
    let delayed_now = first_deadline + std::time::Duration::from_secs(3);

    assert!(component.poll(delayed_now));
    assert_eq!(renders.get(), 1);
    assert!(component.is_running());

    let frame_interval = if component.effect() == "glitch" {
        std::time::Duration::from_secs_f64(1.0 / 60.0)
    } else {
        std::time::Duration::from_secs_f64(1.0 / 30.0)
    };
    assert_eq!(component.next_deadline(), Some(first_deadline + frame_interval));
    component.dispose();
}

#[test]
fn daxnuts_advances_once_per_due_poll_after_a_delay() {
    const MAX_TICKS: usize = 25;
    const LATE_POLL_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

    theme();
    let renders = std::rc::Rc::new(std::cell::Cell::new(0));
    let render_count = renders.clone();
    let mut component = DaxnutsComponent::new(std::rc::Rc::new(move || render_count.set(render_count.get() + 1)));
    let first_deadline = component.next_deadline().expect("animation is scheduled");
    let delayed_now = first_deadline + LATE_POLL_DELAY;

    assert!(component.poll(delayed_now));
    assert_eq!(component.tick(), 1);
    assert_eq!(renders.get(), 1);
    assert!(component.is_running());

    for tick in 2..=MAX_TICKS {
        assert!(component.poll(delayed_now));
        assert_eq!(component.tick(), tick);
    }
    assert!(!component.is_running());
    assert_eq!(renders.get(), MAX_TICKS);
    assert!(!component.poll(delayed_now));
    assert_eq!(component.tick(), MAX_TICKS);
}

#[test]
fn daxnuts_reveals_image_and_text_over_time() {
    theme();
    let mut component = DaxnutsComponent::new(std::rc::Rc::new(|| {}));
    let initial = plain(&component.render(40));
    assert!(!initial.contains("Free Kimi K2.5"), "{initial:?}");

    let mut now = std::time::Instant::now();
    for _ in 0..40 {
        now += std::time::Duration::from_millis(80);
        component.poll(now);
    }
    assert!(!component.is_running());
    assert_eq!(component.tick(), 25);
    let rendered = plain(&component.render(40));
    assert!(rendered.contains("Free Kimi K2.5 via OpenCode Zen"), "{rendered:?}");
    assert!(rendered.contains("Powered by daxnuts"), "{rendered:?}");
    assert!(rendered.contains("Try OpenCode"), "{rendered:?}");
    component.dispose();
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

#[test]
fn tree_selector_appends_to_prefilled_label_and_submits() {
    use std::{cell::RefCell, rc::Rc};

    theme();
    let mut tree = build_tree(vec![
        user_entry("one", None, "checkpoint message"),
        assistant_entry("two", Some("one"), "ok"),
    ]);
    tree[0].label = Some("checkpoint".into());
    let changes = Rc::new(RefCell::new(Vec::new()));
    let recorded = changes.clone();
    let mut selector = TreeSelectorComponent::new(
        tree,
        Some("one".into()),
        24.0,
        Rc::new(|_, _| {}),
        Rc::new(|| {}),
        Some(Rc::new(move |id, label| {
            recorded.borrow_mut().push((id.clone(), label.cloned()));
        })),
        pi_coding_agent::modes::interactive::components::tree_selector::TreeSelectorOptions {
            initial_selected_id: None,
            initial_filter_mode: None,
        },
    );

    for key in ["L", "X", "\r"] {
        selector.handle_input(&JsString::from(key));
    }
    assert_eq!(
        *changes.borrow(),
        [(JsString::from("one"), Some(JsString::from("checkpointX")))]
    );
    assert!(plain(&selector.render(120)).contains("[checkpointX]"));
}

#[test]
fn tree_selector_focuses_nearest_visible_ancestor_for_metadata_leaf() {
    theme();
    let entries = vec![
        user_entry("user-1", None, "hello"),
        assistant_entry("asst-1", Some("user-1"), "hi"),
        user_entry("user-2", Some("asst-1"), "active branch"),
        model_change_entry("model-1", Some("user-2")),
        user_entry("user-3", Some("asst-1"), "sibling branch"),
    ];
    let selector = tree_selector(entries, "model-1", None);
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2")));

    let entries = vec![
        user_entry("user-1", None, "hello"),
        assistant_entry("asst-1", Some("user-1"), "hi"),
        user_entry("user-2", Some("asst-1"), "active branch"),
        thinking_change_entry("thinking-1", Some("user-2")),
        user_entry("user-3", Some("asst-1"), "sibling branch"),
    ];
    let selector = tree_selector(entries, "thinking-1", None);
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2")));
}

/// Rows hold their own node, not a copy of every descendant: a long linear session stays linear.
#[test]
fn tree_selector_opens_a_long_linear_session_without_copying_subtrees() {
    theme();
    let text = "x".repeat(1024);
    // Built leaf-first: the recursive fixture builder would exhaust the test thread stack.
    let mut chain: Option<SessionTreeNode> = None;
    for index in (0..3000).rev() {
        let id = format!("user-{index}");
        let parent = (index > 0).then(|| format!("user-{}", index - 1));
        chain = Some(SessionTreeNode {
            entry: user_entry(&id, parent.as_deref(), &text),
            children: chain.into_iter().collect(),
            label: None,
            label_timestamp: None,
        });
    }
    let tree = vec![chain.expect("chain root")];
    let started = std::time::Instant::now();
    let selector = tree_selector_from_tree(tree, "user-2999");
    let elapsed = started.elapsed();
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2999")));
    // Copying each subtree per row is ~4.5M node copies (seconds and gigabytes); one copy per row is milliseconds.
    assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
}

#[test]
fn tree_selector_user_only_filter_starts_on_nearest_user() {
    theme();
    let entries = vec![
        user_entry("user-1", None, "hello"),
        assistant_entry("asst-1", Some("user-1"), "hi"),
        user_entry("user-2", Some("asst-1"), "active branch"),
        assistant_entry("asst-2", Some("user-2"), "response"),
    ];
    let selector = tree_selector(entries, "asst-2", Some(FilterMode::UserOnly));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2")));

    let rendered = plain(&selector.tree_list().borrow_mut().render(200));
    assert!(rendered.contains("user: hello"), "{rendered:?}");
    assert!(rendered.contains("user: active branch"), "{rendered:?}");
    assert!(!rendered.contains("assistant:"), "{rendered:?}");
    assert!(rendered.contains("[user]"), "{rendered:?}");
}

#[test]
fn tree_selector_switches_filters_and_preserves_ancestor() {
    theme();
    let entries = vec![
        user_entry("user-1", None, "hello"),
        assistant_entry("asst-1", Some("user-1"), "hi"),
        user_entry("user-2", Some("asst-1"), "active branch"),
        assistant_entry("asst-2", Some("user-2"), "response"),
        user_entry("user-3", Some("asst-1"), "sibling branch"),
    ];
    let mut selector = tree_selector(entries, "asst-2", None);
    assert_eq!(selected_id(&selector), Some(JsString::from("asst-2")));

    selector.handle_input(&JsString::from("\u{15}"));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2")));

    selector.handle_input(&JsString::from("\u{4}"));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-2")));
}

#[test]
fn tree_selector_help_fits_narrow_width_without_ellipsis() {
    theme();
    let entries = vec![
        user_entry("user-1", None, "hello"),
        assistant_entry("asst-1", Some("user-1"), "hi"),
    ];
    let mut selector = tree_selector(entries, "asst-1", None);
    let lines = selector.render(30);
    let rendered = plain(&lines);
    for expected in ["branch", "filters", "cycle", "label time"] {
        assert!(rendered.contains(expected), "missing {expected}: {rendered:?}");
    }
    assert!(!rendered.contains("..."), "{rendered:?}");
    for line in &lines {
        assert!(pi_tui::visible_width(line) <= 30, "{line:?}");
    }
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

#[test]
fn tree_selector_ctrl_arrows_fold_and_jump_between_segments() {
    theme();
    let mut selector = tree_selector(branching_tree(), "asst-4a", None);

    selector.handle_input(&JsString::from(CTRL_LEFT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));

    selector.handle_input(&JsString::from(CTRL_LEFT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));

    selector.handle_input(&JsString::from(DOWN));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3b")));

    selector.handle_input(&JsString::from(UP));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));

    selector.handle_input(&JsString::from(CTRL_RIGHT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));

    selector.handle_input(&JsString::from(DOWN));
    assert_eq!(selected_id(&selector), Some(JsString::from("asst-3a")));

    selector.handle_input(&JsString::from(CTRL_LEFT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));

    selector.handle_input(&JsString::from(CTRL_RIGHT));
    assert_eq!(selected_id(&selector), Some(JsString::from("asst-4a")));
}

#[test]
fn tree_selector_alt_arrows_alias_fold_and_unfold() {
    theme();
    let mut selector = tree_selector(branching_tree(), "asst-4a", None);

    selector.handle_input(&JsString::from(ALT_LEFT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));
    selector.handle_input(&JsString::from(ALT_LEFT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));
    selector.handle_input(&JsString::from(ALT_RIGHT));
    assert_eq!(selected_id(&selector), Some(JsString::from("user-3a")));
    selector.handle_input(&JsString::from(ALT_RIGHT));
    assert_eq!(selected_id(&selector), Some(JsString::from("asst-4a")));
}

#[test]
fn tree_selector_folding_root_hides_subtree_and_preserves_nested_fold() {
    theme();
    let mut selector = tree_selector(branching_tree(), "asst-4a", None);

    selector.handle_input(&JsString::from(CTRL_LEFT)); // asst-4a -> user-3a
    selector.handle_input(&JsString::from(CTRL_LEFT)); // fold user-3a
    selector.handle_input(&JsString::from(CTRL_LEFT)); // user-3a -> user-2
    selector.handle_input(&JsString::from(CTRL_LEFT)); // user-2 -> user-1
    selector.handle_input(&JsString::from(CTRL_LEFT)); // fold user-1 (root)

    let rendered = plain(&selector.tree_list().borrow_mut().render(120));
    assert!(rendered.contains("first message"), "{rendered:?}");
    assert!(!rendered.contains("response 1"), "{rendered:?}");
    assert!(!rendered.contains("branch A"), "{rendered:?}");

    selector.handle_input(&JsString::from(CTRL_RIGHT)); // unfold root
    let rendered = plain(&selector.tree_list().borrow_mut().render(120));
    assert!(rendered.contains("response 1"), "{rendered:?}");
    // Nested fold on user-3a survived the root fold/unfold.
    assert!(!rendered.contains("branch A response"), "{rendered:?}");
}

#[test]
fn tree_selector_search_and_filter_changes_reset_folds() {
    theme();
    let mut selector = tree_selector(branching_tree(), "asst-4a", None);

    selector.handle_input(&JsString::from(CTRL_LEFT));
    selector.handle_input(&JsString::from(CTRL_LEFT)); // fold user-3a
    assert!(!plain(&selector.tree_list().borrow_mut().render(160)).contains("branch A response"));

    selector.handle_input(&JsString::from("b"));
    let rendered = plain(&selector.tree_list().borrow_mut().render(160));
    assert!(rendered.contains("branch A response"), "{rendered:?}");

    selector.handle_input(&JsString::from("\u{1b}"));
    selector.handle_input(&JsString::from(CTRL_LEFT));
    selector.handle_input(&JsString::from(CTRL_LEFT));
    assert!(!plain(&selector.tree_list().borrow_mut().render(160)).contains("branch A response"));

    selector.handle_input(&JsString::from("\u{14}")); // ctrl+t: no-tools filter
    let rendered = plain(&selector.tree_list().borrow_mut().render(160));
    assert!(rendered.contains("branch A response"), "{rendered:?}");
}

#[test]
fn tree_selector_backspace_removes_whole_query_graphemes() {
    theme();
    for backspace in ["\x7f", "\x1b[127;2u", "\x1b[27;2;127~"] {
        for grapheme in ["e\u{301}", "👩\u{200d}💻"] {
            let query = format!("find{grapheme}");
            let entries = vec![
                user_entry("one", None, &query),
                user_entry("two", Some("one"), &format!("{query} matching child")),
                user_entry("three", Some("one"), "find alternative"),
            ];
            let mut selector = tree_selector(entries, "one", None);
            pi_tui::Focusable::set_focused(&mut selector, true);
            for character in query.chars() {
                selector.handle_input(&JsString::from(character.to_string()));
            }
            assert_eq!(
                selector.tree_list().borrow().get_search_query(),
                &JsString::from(query.as_str())
            );
            let rendered = plain(&selector.render(120));
            assert!(rendered.contains(format!("Type to search: {query}")), "{rendered:?}");
            assert!(rendered.contains("matching child"), "{rendered:?}");
            assert!(!rendered.contains("find alternative"), "{rendered:?}");
            selector.handle_input(&JsString::from(CTRL_LEFT)); // fold the root while searching
            assert!(!plain(&selector.render(120)).contains("matching child"));

            selector.handle_input(&JsString::from(backspace));
            assert_eq!(
                selector.tree_list().borrow().get_search_query(),
                &JsString::from("find"),
                "{backspace:?}, {query}"
            );
            let rendered = plain(&selector.render(120));
            assert!(rendered.contains("Type to search: find\n"), "{rendered:?}");
            assert!(rendered.contains("find alternative"), "{rendered:?}");
            assert!(rendered.contains("matching child"), "{rendered:?}");

            selector.handle_input(&JsString::from("\x1b"));
            assert!(selector.tree_list().borrow().get_search_query().is_empty());
            selector.handle_input(&JsString::from(CTRL_LEFT)); // fold again without a query
            let folded = plain(&selector.render(120));
            assert!(!folded.contains("matching child"));
            selector.handle_input(&JsString::from(backspace));
            assert!(selector.tree_list().borrow().get_search_query().is_empty());
            assert_eq!(plain(&selector.render(120)), folded);
        }
    }
}

#[test]
fn tree_selector_label_input_keeps_search_query_while_focused() {
    theme();
    let mut tree = build_tree(vec![user_entry("one", None, "find👩\u{200d}💻")]);
    tree[0].label = Some("tag".into());
    let mut selector = tree_selector_from_tree(tree, "one");
    pi_tui::Focusable::set_focused(&mut selector, true);
    let query = JsString::from("find👩\u{200d}💻");
    selector.handle_input(&query);
    selector.handle_input(&JsString::from("L"));
    selector.handle_input(&JsString::from("\x7f"));
    assert_eq!(selector.tree_list().borrow().get_search_query(), &query);
    selector.handle_input(&JsString::from("\x1b"));
    assert_eq!(selector.tree_list().borrow().get_search_query(), &query);
    selector.handle_input(&JsString::from("\x7f"));
    assert_eq!(
        selector.tree_list().borrow().get_search_query(),
        &JsString::from("find")
    );
}

#[test]
fn tree_selector_user_only_compaction_view_orders_summary_before_retained_prompts() {
    theme();
    let entries = vec![
        user_entry("user-old", None, "compacted-away prompt"),
        assistant_entry("assistant-old", Some("user-old"), "compacted-away response"),
        user_entry("user-kept", Some("assistant-old"), "retained prompt"),
        assistant_entry("assistant-kept", Some("user-kept"), "retained response"),
        compaction_entry(
            "compaction-1",
            "assistant-kept",
            "user-kept",
            "generated compacted summary",
        ),
        user_entry("user-later", Some("compaction-1"), "later prompt"),
        assistant_entry("assistant-later", Some("user-later"), "later response"),
    ];
    let mut selector = tree_selector(entries, "assistant-later", Some(FilterMode::UserOnly));
    let rendered = plain(&selector.tree_list().borrow_mut().render(200));
    assert!(!rendered.contains("compacted-away prompt"), "{rendered:?}");
    let summary_index = rendered.find("generated compacted summary").expect("summary");
    let retained_index = rendered.find("retained prompt").expect("retained");
    let later_index = rendered.find("later prompt").expect("later");
    assert!(
        summary_index < retained_index && retained_index < later_index,
        "{rendered:?}"
    );
    assert!(rendered.contains("(3/3) [user]"), "{rendered:?}");

    selector.handle_input(&JsString::from("\u{4}"));
    let rendered = plain(&selector.tree_list().borrow_mut().render(200));
    assert!(rendered.contains("compacted-away prompt"), "{rendered:?}");
}

/// Transcript text and labels shown in `/tree` cannot drive the terminal: their control
/// characters render as spaces.
#[test]
fn tree_selector_blanks_control_characters_in_previews_and_labels() {
    theme();
    let mut tree = build_tree(vec![
        user_entry("user-1", None, "ask\u{1b}]2;U\u{7}me"),
        assistant_entry("asst-1", Some("user-1"), "reply\u{1b}]0;A\u{7}here"),
    ]);
    tree[0].label = Some("tag\u{1b}[2Jged".into());
    let selector = tree_selector_from_tree(tree, "asst-1");
    let raw = JsString::join(selector.tree_list().borrow_mut().render(160), "\n");
    for sequence in ["\u{1b}]2;", "\u{1b}]0;", "\u{1b}[2J"] {
        assert!(!raw.contains(sequence), "{sequence:?}: {raw:?}");
    }
    let rendered = strip_terminal_sequences(raw);
    for visible in ["ask ]2;U me", "reply ]0;A here", "[tag [2Jged]"] {
        assert!(rendered.contains(visible), "{visible}: {rendered:?}");
    }
}

#[test]
fn tree_selector_hides_tool_only_assistants_and_maps_tool_results() {
    theme();
    let entries = vec![
        user_entry("user-1", None, "hello"),
        tool_only_assistant_entry("asst-tool", Some("user-1")),
        tool_result_entry("result-1", Some("asst-tool"), "tc-asst-tool", "file contents"),
        assistant_entry("asst-1", Some("result-1"), "visible"),
    ];
    let selector = tree_selector(entries, "asst-1", None);
    let rendered = plain(&selector.tree_list().borrow_mut().render(160));
    assert!(!rendered.contains("assistant: (no content)"), "{rendered:?}");
    assert!(rendered.contains("[read: test.ts]"), "{rendered:?}");
    assert!(rendered.contains("assistant: visible"), "{rendered:?}");

    // A tool-only assistant is visible when it is the current leaf.
    let entries = vec![
        user_entry("user-1", None, "hello"),
        tool_only_assistant_entry("asst-tool", Some("user-1")),
    ];
    let leaf_selector = tree_selector(entries, "asst-tool", None);
    let rendered = plain(&leaf_selector.tree_list().borrow_mut().render(160));
    assert!(rendered.contains("assistant: (no content)"), "{rendered:?}");
}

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

#[tokio::test]
async fn session_selector_loads_current_scope_and_renders_sessions() {
    theme();
    let current = vec![
        session_info(
            "/sessions/a.jsonl",
            Some("alpha"),
            "first alpha message",
            7_200_000,
            false,
        ),
        session_info("/sessions/b.jsonl", None, "beta first message", 3 * 86_400_000, false),
    ];
    let mut selector = build_session_selector(current, Vec::new(), Some("/sessions/b.jsonl"));
    selector.load_current_sessions().await;
    let rendered = plain(&selector.render(120));
    assert!(rendered.contains("Resume Session (Current Folder)"), "{rendered:?}");
    assert!(rendered.contains("alpha"), "{rendered:?}");
    assert!(rendered.contains("beta first message"), "{rendered:?}");
    assert!(rendered.contains("2h"), "{rendered:?}");
    assert!(rendered.contains("3d"), "{rendered:?}");
    assert!(rendered.contains("3 2h"), "{rendered:?}");
}

#[tokio::test]
async fn session_selector_scope_toggle_loads_all_sessions() {
    theme();
    let current = vec![session_info("/sessions/a.jsonl", None, "current only", 60_000, false)];
    let all = vec![
        session_info("/sessions/a.jsonl", None, "current only", 60_000, false),
        session_info("/other/c.jsonl", Some("other"), "other folder", 120_000, false),
    ];
    let mut selector = build_session_selector(current, all, None);
    selector.load_current_sessions().await;

    selector.handle_input(&JsString::from("\t"));
    assert!(selector.has_pending_action());
    selector.run_pending_action().await;
    let rendered = plain(&selector.render(120));
    assert!(rendered.contains("Resume Session (All)"), "{rendered:?}");
    assert!(rendered.contains("› current only"), "{rendered:?}");
    assert!(rendered.contains("other"), "{rendered:?}");
    assert!(rendered.contains("/repo 3 2m"), "{rendered:?}");
}

#[tokio::test]
async fn session_selector_sort_name_and_path_toggles() {
    theme();
    let current = vec![
        session_info("/sessions/a.jsonl", None, "un-named", 60_000, false),
        session_info("/sessions/b.jsonl", Some("named"), "named session", 120_000, false),
    ];
    let mut selector = build_session_selector(current, Vec::new(), None);
    selector.load_current_sessions().await;

    selector.handle_input(&JsString::from("\u{13}"));
    assert_eq!(
        selector.sort_mode(),
        pi_coding_agent::modes::interactive::components::session_selector_search::SortMode::Relevance
    );
    assert!(plain(&selector.render(120)).contains("Sort: Fuzzy"));

    selector.handle_input(&JsString::from("\u{e}"));
    assert_eq!(
        selector.name_filter(),
        pi_coding_agent::modes::interactive::components::session_selector_search::NameFilter::Named
    );
    assert!(plain(&selector.render(120)).contains("Name: Named"));

    selector.handle_input(&JsString::from("\u{10}"));
    let rendered = plain(&selector.render(120));
    assert!(rendered.contains("path (on)"), "{rendered:?}");
    assert!(rendered.contains("/sessions/b.jsonl"), "{rendered:?}");
}

#[tokio::test]
async fn session_selector_search_filters_and_current_session_cannot_be_deleted() {
    theme();
    let current = vec![
        session_info("/sessions/a.jsonl", None, "alpha prompt", 60_000, false),
        session_info("/sessions/b.jsonl", None, "beta prompt", 120_000, false),
    ];
    let mut selector = build_session_selector(current, Vec::new(), Some("/sessions/b.jsonl"));
    selector.load_current_sessions().await;

    for character in ["a", "l", "p"] {
        selector.handle_input(&JsString::from(character));
    }
    let rendered = plain(&selector.render(120));
    assert!(rendered.contains("alpha prompt"), "{rendered:?}");
    assert!(!rendered.contains("beta prompt"), "{rendered:?}");

    // Clear the search with backspaces.
    for _ in 0..3 {
        selector.handle_input(&JsString::from("\u{7f}"));
    }
    // Select the current session (beta is second).
    selector.handle_input(&JsString::from("\u{1b}[B"));
    selector.handle_input(&JsString::from("\u{4}"));
    let rendered = plain(&selector.render(120));
    assert!(
        rendered.contains("Cannot delete the currently active session"),
        "{rendered:?}"
    );
}

#[tokio::test]
async fn session_selector_deletes_session_after_confirmation() {
    theme();
    let directory = tempfile::tempdir().expect("temp dir");
    let target = directory.path().join("delete-me.jsonl");
    std::fs::write(&target, "session").expect("session file");
    let target_path = target.to_string_lossy().into_owned();
    let current = vec![
        session_info("/sessions/a.jsonl", None, "keep", 60_000, false),
        session_info(&target_path, None, "delete me", 120_000, false),
    ];
    let mut selector = build_session_selector(current, Vec::new(), Some("/sessions/a.jsonl"));
    selector.load_current_sessions().await;

    selector.handle_input(&JsString::from("\u{1b}[B"));
    selector.handle_input(&JsString::from("\u{4}"));
    assert!(
        plain(&selector.render(120)).contains("Delete session?"),
        "confirmation hint"
    );
    // Other keys are ignored while confirming.
    selector.handle_input(&JsString::from("x"));
    assert!(plain(&selector.render(120)).contains("Delete session?"));

    selector.handle_input(&JsString::from("\r"));
    assert!(selector.has_pending_action());
    selector.run_pending_action().await;
    assert!(!target.exists());
    let rendered = plain(&selector.render(120));
    assert!(
        rendered.contains("Session deleted") || rendered.contains("Session moved to trash"),
        "{rendered:?}"
    );
}

#[tokio::test]
async fn session_selector_archive_requires_control_db_and_archives_with_one() {
    theme();
    let directory = tempfile::tempdir().expect("temp dir");
    let control_db = directory.path().join("control.db");
    let control_db_path = control_db.to_string_lossy().into_owned();
    let session_path = directory.path().join("session.jsonl");
    std::fs::write(&session_path, "session").expect("session file");
    let session_path = session_path.to_string_lossy().into_owned();
    let current = vec![session_info(&session_path, None, "archive me", 60_000, false)];

    let mut no_db = SessionSelectorComponent::new(
        session_loader(current.clone()),
        session_loader(Vec::new()),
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
            current_session_file_path: None,
        },
    );
    no_db.load_current_sessions().await;
    no_db.handle_input(&JsString::from("\u{1}"));
    no_db.run_pending_action().await;
    assert!(plain(&no_db.render(120)).contains("Session archive requires a control database."));

    let mut with_db = SessionSelectorComponent::new(
        session_loader(current),
        session_loader(Vec::new()),
        std::rc::Rc::new(|_| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        pi_coding_agent::modes::interactive::components::session_selector::SessionSelectorOptions {
            rename_session: None,
            show_rename_hint: None,
            keybindings: None,
            control_db_path: Some(JsString::from(control_db_path)),
            archived_sessions_loader: None,
            current_session_file_path: None,
        },
    );
    with_db.load_current_sessions().await;
    with_db.handle_input(&JsString::from("\u{1}"));
    with_db.run_pending_action().await;
    assert!(plain(&with_db.render(120)).contains("Session archived"));
}

/// The cwd column cannot drive the terminal: control characters in a session cwd show as spaces.
#[test]
fn session_selector_blanks_control_characters_in_the_cwd_column() {
    theme();
    let mut session = session_info("/sessions/a.jsonl", Some("named"), "prompt", 0, false);
    session.cwd = JsString::from("/work/a\u{1b}]2;X\u{7}b");
    let mut list = SessionList::new(
        vec![session],
        true,
        pi_coding_agent::modes::interactive::components::session_selector_search::SortMode::Recent,
        pi_coding_agent::modes::interactive::components::session_selector_search::NameFilter::All,
        KeybindingsManager::new(Vec::new(), None),
        None,
    );
    let raw = JsString::join(list.render(160), "\n");
    assert!(!raw.contains("\u{1b}]2;"), "{raw:?}");
    let rendered = strip_terminal_sequences(raw);
    assert!(rendered.contains("/work/a ]2;X b"), "{rendered:?}");
}

#[test]
fn session_selector_refuses_to_archive_the_active_session() {
    use std::{cell::RefCell, rc::Rc};

    theme();
    let path = "/sessions/current.jsonl";
    let current_path = JsString::from(path);
    let mut list = SessionList::new(
        vec![session_info(path, Some("Current"), "active prompt", 0, false)],
        false,
        pi_coding_agent::modes::interactive::components::session_selector_search::SortMode::Recent,
        pi_coding_agent::modes::interactive::components::session_selector_search::NameFilter::All,
        KeybindingsManager::new(Vec::new(), None),
        Some(&current_path),
    );
    let archived = Rc::new(RefCell::new(Vec::new()));
    let archived_sink = archived.clone();
    list.callbacks.on_archive_session = Some(Rc::new(move |path| archived_sink.borrow_mut().push(path)));
    let errors = Rc::new(RefCell::new(Vec::new()));
    let errors_sink = errors.clone();
    list.callbacks.on_error = Some(Rc::new(move |message| errors_sink.borrow_mut().push(message)));

    list.handle_input(&JsString::from("\u{1}"));

    assert!(archived.borrow().is_empty());
    assert_eq!(
        *errors.borrow(),
        vec![JsString::from("Cannot archive the active session")]
    );
}

#[test]
fn session_selector_restores_selection_after_empty_search_navigation() {
    use std::{cell::RefCell, rc::Rc};

    theme();
    for key in ["\u{1b}[B", "\u{1b}[6~"] {
        let mut list = SessionList::new(
            vec![session_info("/sessions/restored.jsonl", None, "hello", 60_000, false)],
            false,
            pi_coding_agent::modes::interactive::components::session_selector_search::SortMode::Recent,
            pi_coding_agent::modes::interactive::components::session_selector_search::NameFilter::All,
            KeybindingsManager::new(Vec::new(), None),
            None,
        );
        let selected = Rc::new(RefCell::new(None));
        let selected_sink = selected.clone();
        list.callbacks.on_select = Some(Rc::new(move |path| *selected_sink.borrow_mut() = Some(path)));

        for _ in 0..6 {
            list.handle_input(&JsString::from("z"));
        }
        list.handle_input(&JsString::from(key));
        for _ in 0..6 {
            list.handle_input(&JsString::from("\u{7f}"));
        }
        list.handle_input(&JsString::from("\r"));

        assert_eq!(
            selected.borrow().as_ref(),
            Some(&JsString::from("/sessions/restored.jsonl")),
            "navigation key {key:?}"
        );
    }
}

/// QA round 90: at 50 columns the scope list pushed `Sort:` off the header, so cycling the sort
/// mode showed no change. A narrow header keeps only the active scope.
#[tokio::test]
async fn session_selector_header_keeps_sort_and_name_visible_at_50_columns() {
    theme();
    let current = vec![session_info("/sessions/a.jsonl", None, "first", 60_000, false)];
    let mut selector = build_session_selector(current, Vec::new(), None);
    selector.load_current_sessions().await;

    let header = |selector: &mut SessionSelectorComponent, width: usize| {
        let rendered = plain(&selector.render(width)).to_utf8_lossy();
        let line = rendered
            .lines()
            .find(|line| line.contains("Resume Session") || line.contains("◉"))
            .unwrap_or_default()
            .trim_end()
            .to_owned();
        assert!(line.chars().count() <= width, "{line:?}");
        line
    };
    let narrow = header(&mut selector, 50);
    assert!(
        narrow.ends_with("◉ Current Folder  Name: All  Sort: Recent"),
        "{narrow:?}"
    );
    selector.handle_input(&JsString::from("\u{13}"));
    assert!(header(&mut selector, 50).ends_with("Sort: Fuzzy"));

    let wide = header(&mut selector, 120);
    assert!(
        wide.ends_with("◉ Current Folder | ○ All | ○ Archived  Name: All  Sort: Fuzzy"),
        "{wide:?}"
    );
}

/// QA round 29: an empty list caused by the search says so, and an unusable regex shows its error,
/// instead of claiming the folder has no sessions.
#[test]
fn session_selector_empty_message_names_the_search_problem() {
    theme();
    let rendered_message = |query: &str| {
        let mut list = SessionList::new(
            vec![session_info("/sessions/rose.jsonl", None, "rose", 60_000, false)],
            false,
            pi_coding_agent::modes::interactive::components::session_selector_search::SortMode::Recent,
            pi_coding_agent::modes::interactive::components::session_selector_search::NameFilter::All,
            KeybindingsManager::new(Vec::new(), None),
            None,
        );
        for key in query.chars() {
            list.handle_input(&JsString::from(key.to_string().as_str()));
        }
        let lines = list.render(120);
        pi_coding_agent::utils::ansi::strip_ansi(&lines[2])
            .to_utf8_lossy()
            .trim_end()
            .to_owned()
    };

    assert_eq!(
        rendered_message("re:["),
        "  Invalid search: Invalid regular expression: /[/i: Unterminated character class"
    );
    assert_eq!(rendered_message("re:"), "  Invalid search: Empty regex");
    assert_eq!(rendered_message("zzzz-no-such"), "  No sessions match the search.");
    assert!(
        rendered_message("").contains("rose"),
        "an empty query lists the session"
    );
}

#[tokio::test]
async fn session_selector_rename_appends_to_prefilled_name_and_submits() {
    theme();
    let current = vec![session_info(
        "/sessions/a.jsonl",
        Some("old name"),
        "alpha",
        60_000,
        false,
    )];
    type RenameCalls = Arc<std::sync::Mutex<Vec<(JsString, Option<JsString>)>>>;
    let renamed: RenameCalls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = renamed.clone();
    let rename: pi_coding_agent::modes::interactive::components::session_selector::RenameSessionFn =
        std::rc::Rc::new(move |path, name| {
            let sink = sink.clone();
            Box::pin(async move {
                sink.lock().unwrap().push((path, name));
                Ok(())
            })
        });
    let mut selector = SessionSelectorComponent::new(
        session_loader(current.clone()),
        session_loader(Vec::new()),
        std::rc::Rc::new(|_| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        pi_coding_agent::modes::interactive::components::session_selector::SessionSelectorOptions {
            rename_session: Some(rename),
            show_rename_hint: None,
            keybindings: None,
            control_db_path: None,
            archived_sessions_loader: None,
            current_session_file_path: None,
        },
    );
    selector.load_current_sessions().await;
    selector.handle_input(&JsString::from("\u{12}"));
    let rendered = plain(&selector.render(120));
    assert!(rendered.contains("Rename Session"), "{rendered:?}");
    assert!(rendered.contains("old name"), "{rendered:?}");

    selector.handle_input(&JsString::from("X"));
    selector.handle_input(&JsString::from("\r"));
    assert!(selector.has_pending_action());
    selector.run_pending_action().await;
    assert_eq!(
        *renamed.lock().unwrap(),
        vec![(JsString::from("/sessions/a.jsonl"), Some(JsString::from("old nameX")))]
    );
    assert!(plain(&selector.render(120)).contains("Resume Session"));

    // Clear with ctrl+k and submit an empty name (None).
    selector.handle_input(&JsString::from("\u{12}"));
    selector.handle_input(&JsString::from("\u{1}"));
    selector.handle_input(&JsString::from("\u{b}"));
    selector.handle_input(&JsString::from("\r"));
    selector.run_pending_action().await;
    assert_eq!(renamed.lock().unwrap().last().unwrap().1, None);
}

#[test]
fn footer_formats_tokens_like_the_source() {
    let cases = [
        (0.0, "0"),
        (999.0, "999"),
        (1000.0, "1.0k"),
        (1500.0, "1.5k"),
        (9999.0, "10.0k"),
        (10_000.0, "10k"),
        (12_345.0, "12k"),
        (999_999.0, "1000k"),
        (1_000_000.0, "1.0M"),
        (1_500_000.0, "1.5M"),
        (9_999_999.0, "10.0M"),
        (10_000_000.0, "10M"),
        (12_345_678.0, "12M"),
    ];
    for (count, expected) in cases {
        assert_eq!(format_tokens(count), expected, "count {count}");
    }
}

#[test]
fn footer_formats_cwd_relative_to_home() {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/tester".to_owned());
    assert_eq!(
        format_cwd_for_footer(&JsString::from(&home), Some(&JsString::from(&home))),
        "~"
    );
    assert_eq!(
        format_cwd_for_footer(
            &pi_js_compat::js_format!("{}/projects/pi", home),
            Some(&JsString::from(&home))
        ),
        format!("~{}projects{}pi", std::path::MAIN_SEPARATOR, std::path::MAIN_SEPARATOR)
    );
    assert_eq!(
        format_cwd_for_footer(&JsString::from("/opt/other"), Some(&JsString::from(&home))),
        "/opt/other"
    );
    assert_eq!(format_cwd_for_footer(&JsString::from("/opt/other"), None), "/opt/other");
    // Directory names cannot drive the terminal: control characters render as spaces.
    assert_eq!(
        format_cwd_for_footer(&JsString::from("/opt/a\u{1b}]2;X\u{7}b"), None),
        "/opt/a ]2;X b"
    );
    assert_eq!(
        format_cwd_for_footer(
            &pi_js_compat::js_format!("{}/a\u{1b}[2Jb", home),
            Some(&JsString::from(&home))
        ),
        format!("~{}a [2Jb", std::path::MAIN_SEPARATOR)
    );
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

#[tokio::test]
async fn footer_renders_override_stats_context_and_model() {
    theme();
    let directory = tempfile::tempdir().expect("temp dir");
    let fixture =
        agent_session_fixture::fixture(directory.path(), pi_agent_core::harness::types::ThinkingLevel::High).await;
    let session = std::sync::Arc::new(fixture.session);
    {
        let mut manager = session.session_manager();
        manager
            .set_session_name(Some(&JsString::from("Test Session")), None)
            .expect("session name");
        manager
            .append_message(AgentMessage::Assistant(Box::new(assistant_with_usage(
                10_000.0, 2000.0, 3000.0, 4000.0, 0.1234,
            ))))
            .expect("append assistant");
        manager
            .append_message(AgentMessage::ToolResult(pi_ai::types::ToolResultMessage {
                role: pi_ai::types::ToolResultRole::Tag,
                tool_call_id: "tool".to_owned(),
                tool_name: "read".to_owned(),
                content: vec![],
                details: None,
                is_error: false,
                timestamp: 0.0,
            }))
            .expect("append tool result");
    }

    let footer_data = std::sync::Arc::new(FooterDataProvider::new(JsString::from(
        (directory.path()).to_str().expect("fixture path must be UTF-8"),
    )));
    let mut footer = FooterComponent::new(std::sync::Arc::clone(&session), footer_data);
    let model = pi_ai::types::Model {
        id: "gpt-x".to_owned(),
        provider: "openai".to_owned(),
        reasoning: true,
        context_window: 200_000.0,
        ..session.model()
    };
    footer.set_session_override(FooterSessionOverride {
        cwd: JsString::from("/repo"),
        session_manager: Some(
            pi_coding_agent::core::readonly_session_manager::create_readonly_session_manager(
                session.session_manager_handle(),
            ),
        ),
        model: Some(model),
        thinking_level: JsString::from("high"),
        context_usage: Some(pi_coding_agent::core::footer_data_provider::ContextUsage {
            tokens: Some(50_000.0),
            context_window: 200_000.0,
            percent: Some(25.0),
        }),
    });
    let rendered = plain(&footer.render(120));
    assert!(rendered.contains("/repo • Test Session"), "{rendered:?}");
    assert!(rendered.contains("↑10k"), "{rendered:?}");
    assert!(rendered.contains("↓2.0k"), "{rendered:?}");
    assert!(rendered.contains("R3.0k"), "{rendered:?}");
    assert!(rendered.contains("W4.0k"), "{rendered:?}");
    assert!(rendered.contains("CH17.6%"), "{rendered:?}");
    assert!(rendered.contains("$0.123"), "{rendered:?}");
    assert!(rendered.contains("25.0%/200k (auto)"), "{rendered:?}");
    assert!(rendered.contains("gpt-x • effort high"), "{rendered:?}");

    footer.set_auto_compact_enabled(false);
    let rendered = plain(&footer.render(120));
    assert!(!rendered.contains("(auto)"), "{rendered:?}");
}

#[tokio::test]
async fn footer_truncates_to_width_and_appends_extension_status() {
    theme();
    let directory = tempfile::tempdir().expect("temp dir");
    let fixture =
        agent_session_fixture::fixture(directory.path(), pi_agent_core::harness::types::ThinkingLevel::Off).await;
    let session = std::sync::Arc::new(fixture.session);
    let footer_data = std::sync::Arc::new(FooterDataProvider::new(JsString::from(
        (directory.path()).to_str().expect("fixture path must be UTF-8"),
    )));
    footer_data.set_extension_status(
        &JsString::from("goal"),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            JsString::from("working on the port"),
        )),
    );
    footer_data.set_extension_status(
        &JsString::from("mission"),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            JsString::from("mission: maintain the project"),
        )),
    );
    let mut footer = FooterComponent::new(session, footer_data);
    let lines = footer.render(16);
    assert!(lines.iter().all(|line| pi_tui::visible_width(line) <= 16), "{lines:?}");
    assert!(lines.len() >= 4, "{lines:?}");
    let rendered = plain(&lines);
    assert!(rendered.contains("mission:"), "{rendered:?}");
    assert!(rendered.contains("working"), "{rendered:?}");
}

#[tokio::test]
async fn footer_renders_token_and_cost_boundaries() {
    theme();
    let directory = tempfile::tempdir().unwrap();
    let fixture =
        agent_session_fixture::fixture(directory.path(), pi_agent_core::harness::types::ThinkingLevel::Off).await;
    let session = Arc::new(fixture.session);
    let provider = Arc::new(FooterDataProvider::new(directory.path().to_str().unwrap()));
    let mut footer = FooterComponent::new(session, provider);
    let cases = [
        (0.0, "", 0.0, ""),
        (999.0, "↑999", 0.0004, "$0.000"),
        (1000.0, "↑1.0k", 0.0006, "$0.001"),
        (1500.0, "↑1.5k", 0.1234, "$0.123"),
        (9999.0, "↑10.0k", 0.1236, "$0.124"),
        (10000.0, "↑10k", -0.0006, "$-0.001"),
        (12345.0, "↑12k", 0.0, ""),
        (999999.0, "↑1000k", 0.0, ""),
        (1000000.0, "↑1.0M", 0.0, ""),
        (1500000.0, "↑1.5M", 0.0, ""),
        (9999999.0, "↑10.0M", 0.0, ""),
        (10000000.0, "↑10M", 0.0, ""),
        (12345678.0, "↑12M", 0.0, ""),
        (-0.0, "", -0.0, ""),
        (-1000.0, "↑-1000", 0.0, ""),
    ];
    for (tokens, token_text, cost, cost_text) in cases {
        let mut manager =
            pi_coding_agent::core::session_manager::SessionManager::in_memory(Some(&"/repo".into()), None).unwrap();
        manager
            .append_message(AgentMessage::Assistant(Box::new(assistant_with_usage(
                tokens, 0.0, 0.0, 0.0, cost,
            ))))
            .unwrap();
        footer.set_session_override(FooterSessionOverride {
            cwd: "/repo".into(),
            session_manager: Some(
                pi_coding_agent::core::readonly_session_manager::create_readonly_session_manager(Arc::new(
                    std::sync::Mutex::new(manager),
                )),
            ),
            model: None,
            thinking_level: "off".into(),
            context_usage: Some(pi_coding_agent::core::footer_data_provider::ContextUsage {
                tokens: None,
                context_window: 200000.0,
                percent: Some(25.0),
            }),
        });
        let lines = footer.render(120);
        let stats = strip_terminal_sequences(&lines[1]).to_utf8().unwrap();
        let expected = [token_text, cost_text, "25.0%/200k"]
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let stats = stats.split(" (auto)").next().unwrap();
        let stats = stats.split_once("] ").map_or(stats, |(_, tail)| tail);
        assert_eq!(stats, expected, "tokens {tokens}, cost {cost}");
    }
}

#[tokio::test]
async fn footer_tracks_live_displayed_provider_credentials_and_model() {
    theme();
    let directory = tempfile::tempdir().unwrap();
    let fixture =
        agent_session_fixture::fixture(directory.path(), pi_agent_core::harness::types::ThinkingLevel::High).await;
    let session = Arc::new(fixture.session);
    let provider = Arc::new(FooterDataProvider::new(directory.path().to_str().unwrap()));
    provider.set_available_provider_count(2.0);
    let mut footer = FooterComponent::new(session.clone(), provider);
    let model = pi_ai::types::Model {
        id: "display".into(),
        provider: "other".into(),
        reasoning: true,
        context_window: 200000.0,
        ..session.model()
    };
    footer.set_session_override(FooterSessionOverride {
        cwd: "/repo".into(),
        session_manager: None,
        model: Some(model),
        thinking_level: "high".into(),
        context_usage: None,
    });
    let storage = session.model_registry().auth_storage();
    for (credential, expected_sub) in [
        (
            pi_js_compat::js_json!({"type":"oauth","access":"access","refresh":"refresh","expires":9999999999999_f64}),
            true,
        ),
        (pi_js_compat::js_json!({"type":"api_key","key":"fixture"}), false),
    ] {
        storage.set("other", credential).unwrap();
        let lines = footer.render(120);
        let stats = strip_terminal_sequences(&lines[1]);
        assert_eq!(stats.contains("$0.000 (sub)"), expected_sub, "{stats:?}");
        assert!(stats.ends_with("(other) display • effort high"));
    }
    storage
        .set(
            "faux",
            pi_js_compat::js_json!({"type":"oauth","access":"access","refresh":"refresh","expires":9999999999999_f64}),
        )
        .unwrap();
    assert!(!strip_terminal_sequences(&footer.render(120)[1]).contains("(sub)"));
    session.agent().set_model(pi_ai::types::Model {
        id: "new-model".into(),
        reasoning: true,
        ..session.model()
    });
    session
        .agent()
        .set_thinking_level(pi_agent_core::harness::types::ThinkingLevel::Medium);
    footer.clear_session_override();
    let stats = strip_terminal_sequences(&footer.render(120)[1]);
    assert!(stats.contains("$0.000 (sub)"), "{stats:?}");
    assert!(stats.ends_with("(faux) new-model • effort medium"), "{stats:?}");
    storage.remove("faux").unwrap();
    assert!(!strip_terminal_sequences(&footer.render(120)[1]).contains("(sub)"));
    let secondary_directory = tempfile::tempdir().unwrap();
    let secondary = agent_session_fixture::fixture(
        secondary_directory.path(),
        pi_agent_core::harness::types::ThinkingLevel::High,
    )
    .await;
    let secondary_session = Arc::new(secondary.session);
    secondary_session.model_registry().auth_storage().set("faux", pi_js_compat::js_json!({"type":"oauth","access":"secondary","refresh":"refresh","expires":9999999999999_f64})).unwrap();
    footer.set_session(secondary_session);
    let stats = strip_terminal_sequences(&footer.render(120)[1]);
    assert!(stats.contains("$0.000 (sub)"), "{stats:?}");
    assert!(stats.ends_with("(faux) faux-1 • effort high"), "{stats:?}");
}

#[tokio::test]
async fn footer_renders_context_thresholds_and_raw_name() {
    let theme = theme();
    let directory = tempfile::tempdir().unwrap();
    let fixture =
        agent_session_fixture::fixture(directory.path(), pi_agent_core::harness::types::ThinkingLevel::Off).await;
    let session = Arc::new(fixture.session);
    let provider = Arc::new(FooterDataProvider::new(directory.path().to_str().unwrap()));
    let raw_name = JsString::from("M") + JsString::from_utf16(vec![0xd800]);
    session
        .session_manager()
        .set_session_name(Some(&raw_name), None)
        .unwrap();
    let manager = pi_coding_agent::core::readonly_session_manager::create_readonly_session_manager(
        session.session_manager_handle(),
    );
    let mut footer = FooterComponent::new(session, provider);
    use pi_coding_agent::modes::interactive::theme::ThemeColor;
    for (percent, expected, color) in [
        (None, "?/200k", None),
        (Some(0.0), "0.0%/200k", None),
        (Some(70.0), "70.0%/200k", None),
        (Some(70.1), "70.1%/200k", Some(ThemeColor::Warning)),
        (Some(90.0), "90.0%/200k", Some(ThemeColor::Warning)),
        (Some(90.1), "90.1%/200k", Some(ThemeColor::Error)),
        (Some(f64::NAN), "NaN%/200k", None),
    ] {
        footer.set_session_override(FooterSessionOverride {
            cwd: "/repo".into(),
            session_manager: Some(manager.clone()),
            model: None,
            thinking_level: "off".into(),
            context_usage: Some(pi_coding_agent::core::footer_data_provider::ContextUsage {
                tokens: None,
                context_window: 200000.0,
                percent,
            }),
        });
        let lines = footer.render(120);
        assert_eq!(
            strip_terminal_sequences(&lines[0]),
            JsString::from("/repo • ") + &raw_name
        );
        let text = format!("{expected} (auto)");
        assert!(strip_terminal_sequences(&lines[1]).contains(&text), "{:?}", lines[1]);
        if let Some(color) = color {
            assert!(lines[1].contains(theme.fg(color, &text)), "{:?}", lines[1]);
        } else {
            assert!(!lines[1].contains(theme.fg(ThemeColor::Warning, &text)));
            assert!(!lines[1].contains(theme.fg(ThemeColor::Error, &text)));
        }
    }
}

#[tokio::test]
async fn footer_renders_exact_width_and_raw_status_boundaries() {
    theme();
    let directory = tempfile::tempdir().unwrap();
    let fixture =
        agent_session_fixture::fixture(directory.path(), pi_agent_core::harness::types::ThinkingLevel::Off).await;
    let session = Arc::new(fixture.session);
    let provider = Arc::new(FooterDataProvider::new(directory.path().to_str().unwrap()));
    let raw = JsString::from_utf16(vec![0xd800]);
    provider.set_extension_status(
        &"goal".into(),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            raw.clone() + " A",
        )),
    );
    provider.set_extension_status(
        &"other".into(),
        Some(pi_coding_agent::core::footer_data_provider::ExtensionStatus::Text(
            "other status".into(),
        )),
    );
    let mut footer = FooterComponent::new(session, provider);
    footer.set_session_override(FooterSessionOverride {
        cwd: "/repo".into(),
        session_manager: None,
        model: None,
        thinking_level: "off".into(),
        context_usage: None,
    });
    for width in [80, 40, 12, 1, 0] {
        let lines = footer.render(width);
        assert!(
            lines.iter().all(|line| pi_tui::visible_width(line) <= width),
            "{lines:?}"
        );
        let plain = lines.iter().map(strip_terminal_sequences).collect::<Vec<_>>();
        match width {
            80 | 40 | 12 => {
                assert_eq!(plain[0], "/repo");
                assert_eq!(&plain[2..], &[JsString::from("other status"), raw.clone() + " A"]);
            }
            1 => assert_eq!(plain, vec![JsString::from("."); 4]),
            0 => assert_eq!(plain, vec![JsString::default(); 4]),
            _ => unreachable!(),
        }
    }
}

#[test]
fn tool_execution_elapsed_is_opt_in_before_results_and_freezes_on_completion() {
    use pi_coding_agent::modes::interactive::components::tool_execution::{
        ToolExecutionComponent, ToolExecutionOptions, ToolExecutionResult, ToolExecutionStartOptions,
    };
    use pi_js_compat::date::js_now_millis;
    theme();
    let component = ToolExecutionComponent::new(
        "mystery",
        "call-1",
        JsValue::from(serde_json::json!({"answer": 42})),
        ToolExecutionOptions::default(),
        None,
        std::sync::Arc::new(|| {}),
        "/tmp",
    );
    let mut component = component.borrow_mut();
    let start = js_now_millis() - 5_500.0;
    component.mark_execution_started(start, ToolExecutionStartOptions::default());
    assert!(!plain(&component.render(40)).contains("Elapsed:"));
    component.mark_execution_started(
        start,
        ToolExecutionStartOptions {
            show_live_elapsed: true,
        },
    );
    let rendered = plain(&component.render(40));
    assert!(rendered.contains("Elapsed: 5s"), "{rendered:?}");
    component.update_result(
        ToolExecutionResult {
            content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                "done",
            ))],
            details: None,
            is_error: false,
        },
        false,
        Some(start + 12_000.0),
    );
    let rendered = plain(&component.render(40));
    assert!(rendered.contains("Elapsed: 12s"), "{rendered:?}");
    assert!(rendered.contains("done"), "{rendered:?}");
}

#[test]
fn tool_execution_limits_long_text_blocks() {
    use pi_coding_agent::modes::interactive::components::tool_execution::limit_tool_result_content;

    theme();

    let text = (0..150)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    let content = vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
        text,
    ))];
    let limited = limit_tool_result_content(&content);
    let rendered = match &limited[0] {
        pi_ai::types::TextOrImageContent::Text(text) => text.text.clone(),
        pi_ai::types::TextOrImageContent::Image(_) => panic!("expected text"),
    };
    let lines = rendered.split('\n').collect::<Vec<_>>();
    assert_eq!(lines.len(), 101, "{lines:?}");
    assert_eq!(lines[50], "... (50 more lines hidden)");
    assert_eq!(lines[51], "line 100");
}

// Shared support is compiled once per integration target.
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
