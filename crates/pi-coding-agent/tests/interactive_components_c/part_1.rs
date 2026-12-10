use super::*;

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
