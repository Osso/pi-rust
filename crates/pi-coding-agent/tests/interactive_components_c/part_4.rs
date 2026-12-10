use super::*;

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
