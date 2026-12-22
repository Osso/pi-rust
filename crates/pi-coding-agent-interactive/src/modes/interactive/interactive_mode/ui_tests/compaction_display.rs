use super::*;

#[test]
fn retry_failure_message_uses_singular_for_one_attempt() {
    let cancelled = JsString::from("Retry cancelled");
    assert_eq!(
        InteractiveMode::retry_failure_message(1, Some(&cancelled)),
        "Retry failed after 1 attempt: Retry cancelled"
    );
    assert_eq!(
        InteractiveMode::retry_failure_message(2, Some(&JsString::from(""))),
        "Retry failed after 2 attempts: Unknown error"
    );
}

fn compaction_source(
    source_type: crate::core::compaction::CompactionSourceType,
    provider: &str,
    model: &str,
) -> crate::core::compaction::CompactionSourceInfo {
    crate::core::compaction::CompactionSourceInfo {
        r#type: source_type,
        provider: provider.to_owned(),
        model: model.to_owned(),
    }
}

fn compaction_result(
    source: Option<crate::core::compaction::CompactionSourceInfo>,
) -> crate::core::compaction::CompactionResult {
    crate::core::compaction::CompactionResult {
        summary: "summary".into(),
        first_kept_entry_id: JsString::from("entry-1"),
        tokens_before: 123.0,
        duration_ms: None,
        estimated_tokens_after: None,
        kept_from_previous_context_tokens: None,
        compacted_result_tokens: None,
        compacted_result_bytes: None,
        source,
        provider_native: None,
        details: None,
    }
}

#[test]
fn compaction_labels_match_the_generic_source() {
    let cancel_hint = JsString::from("(escape to cancel)");
    for (reason, expected) in [
        ("manual", "Compacting context... (escape to cancel)"),
        ("threshold", "Auto-compacting... (escape to cancel)"),
        (
            "overflow",
            "Context overflow detected, Auto-compacting... (escape to cancel)",
        ),
        (
            "idle",
            "Compacting idle context before its prompt cache expires... (escape to cancel)",
        ),
    ] {
        assert_eq!(
            format_compaction_start_label(&JsString::from(reason), &cancel_hint),
            expected
        );
    }

    let local = compaction_source(
        crate::core::compaction::CompactionSourceType::Local,
        "anthropic",
        "claude-sonnet-4-5",
    );
    assert_eq!(
        format_compaction_failure_message(
            "Context overflow recovery failed: Turn prefix summarization failed: Request timed out.",
            &JsString::from("overflow"),
            Some(&compaction_source(
                crate::core::compaction::CompactionSourceType::Local,
                "ollama",
                "qwen3:4b-instruct-128k",
            )),
        ),
        [
            "Context overflow recovery failed after compaction timeout.",
            "Model: ollama/qwen3:4b-instruct-128k.",
            "The compaction request did not finish before the timeout.",
            "No compaction was saved; the previous context is still too large.",
            "Original error: Turn prefix summarization failed: Request timed out.",
        ]
        .join("\n")
    );
    assert_eq!(
        format_compaction_failure_message("Compaction failed: Request timed out.", &JsString::from("idle"), None),
        [
            "Compaction failed after timeout.",
            "The compaction request did not finish before the timeout.",
            "No compaction was saved; context remains unchanged.",
            "Original error: Request timed out.",
        ]
        .join("\n")
    );
    assert_eq!(
        format_compaction_failure_message("Compaction failed: boom", &JsString::from("manual"), None),
        [
            "Compaction failed.",
            "No compaction was saved; context remains unchanged.",
            "Original error: boom.",
        ]
        .join("\n")
    );

    assert_eq!(
        format_compaction_source_log_message(Some(&local)),
        "Compaction completed (anthropic/claude-sonnet-4-5)"
    );
    assert_eq!(format_compaction_source_log_message(None), "Compaction completed");
}

#[tokio::test(flavor = "current_thread")]
async fn editor_border_uses_the_session_thinking_level_color() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let border = |mode: &Rc<InteractiveMode>| {
                let style = mode.default_editor.borrow().get_border_color();
                style(&JsString::from("x"))
            };
            for level in [ThinkingLevel::Off, ThinkingLevel::High] {
                if mode.session().get_available_thinking_levels().contains(&level) {
                    mode.session().set_thinking_level(level).unwrap();
                }
                let level = mode.session().thinking_level();
                mode.update_editor_border_color();
                let color = crate::modes::interactive::theme::thinking_border_theme_color(level);
                assert_eq!(border(&mode), with_theme(|theme| theme.fg(color, "x")), "{level:?}");
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn compaction_start_renders_the_source_loader_and_binds_escape() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let mut settings = serde_json::Map::new();
            settings.insert("terminal".to_owned(), serde_json::json!({"showTerminalProgress": true}));
            let (mode, terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(
                    settings
                        .into_iter()
                        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                        .collect::<pi_js_compat::js_json::JsObject>(),
                    SettingsManagerCreateOptions::default(),
                ),
            )
            .await;
            let _events = start(&mode).await;
            let sentinel = Rc::new(Cell::new(false));
            let sentinel_flag = Rc::clone(&sentinel);
            mode.default_editor.borrow_mut().on_escape = Some(Rc::new(move || {
                sentinel_flag.set(true);
            }));

            let source_hint = compaction_source(
                crate::core::compaction::CompactionSourceType::Local,
                "anthropic",
                "claude-sonnet-4-5",
            );
            mode.handle_event(AgentSessionEvent::CompactionStart(
                crate::core::agent_session::CompactionStartEvent {
                    event_type: "compaction_start",
                    reason: "manual".to_owned(),
                    applies_background_result: false,
                    source_hint: Some(source_hint.clone()),
                },
            ));

            let status = status_text(&mode);
            assert!(
                status.contains("Compacting context... (escape to cancel)"),
                "{status:?}"
            );
            assert!(mode.interaction.auto_compaction_loader.borrow().is_some());
            assert_eq!(
                mode.interaction.auto_compaction_source_hint.borrow().as_ref(),
                Some(&source_hint)
            );
            assert_eq!(*terminal.borrow().progress, vec![true]);

            let escape = mode.default_editor.borrow().on_escape.clone().expect("escape handler");
            escape();
            assert!(
                !sentinel.get(),
                "escape must abort compaction instead of the prior handler"
            );

            mode.handle_event(AgentSessionEvent::CompactionEnd(Box::new(
                crate::core::agent_session::CompactionEndEvent {
                    event_type: "compaction_end",
                    reason: "manual".to_owned(),
                    result: None,
                    aborted: true,
                    will_retry: false,
                    error_message: None,
                },
            )));

            assert!(mode.interaction.auto_compaction_loader.borrow().is_none());
            assert!(status_text(&mode).is_empty());
            assert_eq!(*terminal.borrow().progress, vec![true, false]);
            assert!(chat_text(&mode).contains("Compaction cancelled"));
            let restored = mode
                .default_editor
                .borrow()
                .on_escape
                .clone()
                .expect("restored escape handler");
            restored();
            assert!(
                sentinel.get(),
                "compaction end must restore the previous escape handler"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn compaction_end_reports_the_source_and_reason_specific_failures() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            assert_successful_compaction_source(&mode).await;

            mode.handle_event(AgentSessionEvent::CompactionStart(
                crate::core::agent_session::CompactionStartEvent {
                    event_type: "compaction_start",
                    reason: "threshold".to_owned(),
                    applies_background_result: false,
                    source_hint: Some(compaction_source(
                        crate::core::compaction::CompactionSourceType::Local,
                        "ollama",
                        "qwen3:4b-instruct-128k",
                    )),
                },
            ));
            mode.handle_event(AgentSessionEvent::CompactionEnd(Box::new(
                crate::core::agent_session::CompactionEndEvent {
                    event_type: "compaction_end",
                    reason: "threshold".to_owned(),
                    result: None,
                    aborted: false,
                    will_retry: false,
                    error_message: Some(
                        "Auto-compaction failed: Turn prefix summarization failed: Request timed out.".into(),
                    ),
                },
            )));
            let chat = chat_text(&mode);
            let normalized = JsString::join(chat.split('\n').map(|text| text.trim()), "\n");
            assert!(
                normalized.contains(
                    [
                        "Compaction failed after timeout.",
                        "Model: ollama/qwen3:4b-instruct-128k.",
                        "The compaction request did not finish before the timeout.",
                        "No compaction was saved; the previous context is still too large.",
                        "Original error: Turn prefix summarization failed: Request timed out.",
                    ]
                    .join("\n")
                ),
                "{chat:?}"
            );

            mode.handle_event(AgentSessionEvent::CompactionStart(
                crate::core::agent_session::CompactionStartEvent {
                    event_type: "compaction_start",
                    reason: "manual".to_owned(),
                    applies_background_result: false,
                    source_hint: None,
                },
            ));
            mode.handle_event(AgentSessionEvent::CompactionEnd(Box::new(
                crate::core::agent_session::CompactionEndEvent {
                    event_type: "compaction_end",
                    reason: "manual".to_owned(),
                    result: None,
                    aborted: false,
                    will_retry: false,
                    error_message: Some("Compaction failed: boom".into()),
                },
            )));
            let chat = chat_text(&mode);
            let normalized = JsString::join(chat.split('\n').map(|text| text.trim()), "\n");
            assert!(
                normalized.contains(
                    [
                        "Compaction failed.",
                        "No compaction was saved; context remains unchanged.",
                        "Original error: boom.",
                    ]
                    .join("\n")
                ),
                "{chat:?}"
            );
        })
        .await;
}

async fn assert_successful_compaction_source(mode: &Rc<InteractiveMode>) {
    let local_source = compaction_source(
        crate::core::compaction::CompactionSourceType::Local,
        "anthropic",
        "claude-sonnet-4-5",
    );
    mode.handle_event(AgentSessionEvent::CompactionStart(
        crate::core::agent_session::CompactionStartEvent {
            event_type: "compaction_start",
            reason: "manual".to_owned(),
            applies_background_result: false,
            source_hint: Some(local_source.clone()),
        },
    ));
    mode.handle_event(AgentSessionEvent::CompactionEnd(Box::new(
        crate::core::agent_session::CompactionEndEvent {
            event_type: "compaction_end",
            reason: "manual".to_owned(),
            result: Some(compaction_result(Some(local_source))),
            aborted: false,
            will_retry: false,
            error_message: None,
        },
    )));
    let chat = chat_text(mode);
    assert!(
        chat.contains("Compaction completed (anthropic/claude-sonnet-4-5)"),
        "{chat:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn child_view_overrides_the_footer_session() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let temp = tempfile::tempdir().expect("temp dir");
            let cwd = temp.path().join("repo");
            std::fs::create_dir_all(&cwd).expect("cwd");
            let (path, _session_dir) = write_child_session(temp.path(), &js_path(&cwd), &["child prompt"]);
            let store = test_store();
            spawn_agent(&store, "Child", Some(1), Some(&path), None);
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let _events = start(&mode).await;
            let main_footer =
                pi_tui::utils::strip_terminal_sequences(JsString::join(mode.footer.borrow_mut().render(200), "\n"));
            assert!(main_footer.contains("faux-1"), "{main_footer:?}");

            assert!(mode.select_agent_slot(1).unwrap());
            let footer =
                pi_tui::utils::strip_terminal_sequences(JsString::join(mode.footer.borrow_mut().render(200), "\n"));
            assert!(footer.contains("faux-2"), "{footer:?}");
            assert!(!footer.contains("faux-1"), "{footer:?}");
            assert!(footer.contains('↑'), "child usage must be shown: {footer:?}");
            let chat = chat_text(&mode);
            assert!(chat.contains("child prompt"), "{chat:?}");

            assert!(mode.select_agent_view(&JsString::from("main")).unwrap());
            let footer =
                pi_tui::utils::strip_terminal_sequences(JsString::join(mode.footer.borrow_mut().render(200), "\n"));
            assert!(footer.contains("faux-1"), "{footer:?}");
        })
        .await;
}

/// Already displayed assistant messages take the new thinking label.
#[tokio::test(flavor = "current_thread")]
async fn hidden_thinking_label_relabels_displayed_messages() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.interaction.hide_thinking_block.set(true);
            let mut message = faux_assistant_message("Done.", Default::default());
            message.content.insert(
                0,
                pi_ai::types::AssistantContent::Thinking(pi_ai::types::ThinkingContent::new("secret plan")),
            );
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: AgentMessage::Assistant(Box::new(message.clone())),
            }));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(Box::new(message)),
            }));
            assert!(chat_text(&mode).contains("Thinking..."), "{:?}", chat_text(&mode));
            mode.handle_ui_request(UiRequest::SetHiddenThinkingLabel(Some("Reviewing...".into())))
                .await;
            let chat = chat_text(&mode);
            assert!(chat.contains("Reviewing..."), "{chat:?}");
            assert!(!chat.contains("Thinking..."), "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn signed_thinking_end_refreshes_hidden_public_narration() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.interaction.hide_thinking_block.set(true);
            *mode.interaction.hidden_thinking_label.borrow_mut() = "PRIVATE".into();
            let mut partial = faux_assistant_message("", Default::default());
            partial.content = vec![pi_ai::types::AssistantContent::Thinking(
                pi_ai::types::ThinkingContent::new("PUBLIC"),
            )];
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: AgentMessage::Assistant(Box::new(partial.clone())),
            }));
            let tail = || JsString::join(mode.transcript_tail_container.borrow_mut().render(80), "\n");
            assert!(tail().contains("PRIVATE"));
            for (index, signature) in [(0, None), (9, Some("Eg0KC0IJbmFycmF0aW9u"))] {
                let mut ignored = partial.clone();
                let pi_ai::types::AssistantContent::Thinking(thinking) = &mut ignored.content[0] else {
                    unreachable!()
                };
                thinking.thinking_signature = signature.map(str::to_owned);
                mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageUpdate {
                    message: AgentMessage::Assistant(Box::new(ignored.clone())),
                    assistant_message_event: Box::new(pi_ai::types::AssistantMessageEvent::ThinkingEnd {
                        content_index: index,
                        content: "PUBLIC".into(),
                        partial: ignored,
                    }),
                }));
                assert!(tail().contains("PRIVATE"));
            }
            let pi_ai::types::AssistantContent::Thinking(thinking) = &mut partial.content[0] else {
                unreachable!()
            };
            thinking.thinking_signature = Some("Eg0KC0IJbmFycmF0aW9u".into());
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageUpdate {
                message: AgentMessage::Assistant(Box::new(partial.clone())),
                assistant_message_event: Box::new(pi_ai::types::AssistantMessageEvent::ThinkingEnd {
                    content_index: 0,
                    content: "PUBLIC".into(),
                    partial,
                }),
            }));
            let output = tail();
            assert!(
                output.contains("PUBLIC"),
                "signed public narration must render despite hide-thinking: {output:?}"
            );
            assert!(!output.contains("PRIVATE"));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn changing_thinking_visibility_updates_the_streaming_component() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let mut partial = faux_assistant_message("", Default::default());
            partial.content = vec![pi_ai::types::AssistantContent::Thinking(
                pi_ai::types::ThinkingContent::new("secret reasoning"),
            )];
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: AgentMessage::Assistant(Box::new(partial)),
            }));
            let tail = || JsString::join(mode.transcript_tail_container.borrow_mut().render(80), "\n");
            assert!(tail().contains("secret reasoning"));

            mode.set_thinking_block_hidden(true);
            let hidden = tail();
            assert!(!hidden.contains("secret reasoning"), "{hidden:?}");

            mode.set_thinking_block_hidden(false);
            let visible = tail();
            assert!(visible.contains("secret reasoning"), "{visible:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn showing_thinking_reveals_a_delta_received_while_hidden() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.set_thinking_block_hidden(true);
            let empty = faux_assistant_message("", Default::default());
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: AgentMessage::Assistant(Box::new(empty.clone())),
            }));
            let mut partial = empty;
            partial.content = vec![pi_ai::types::AssistantContent::Thinking(
                pi_ai::types::ThinkingContent::new("late reasoning"),
            )];
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageUpdate {
                message: AgentMessage::Assistant(Box::new(partial.clone())),
                assistant_message_event: Box::new(pi_ai::types::AssistantMessageEvent::ThinkingDelta {
                    content_index: 0,
                    delta: "late reasoning".into(),
                    partial,
                }),
            }));
            let tail = || JsString::join(mode.transcript_tail_container.borrow_mut().render(80), "\n");
            assert!(!tail().contains("late reasoning"), "{:?}", tail());

            mode.set_thinking_block_hidden(false);
            let visible = tail();
            assert!(visible.contains("late reasoning"), "{visible:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn message_end_moves_the_streaming_component_into_the_chat_container() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let message = AgentMessage::Assistant(Box::new(faux_assistant_message(
                "streamed answer",
                pi_ai::providers::faux::FauxAssistantMessageOptions::default(),
            )));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: message.clone(),
            }));
            assert_eq!(mode.transcript_tail_container.borrow().children().len(), 1);
            assert!(mode.chat_container.borrow().children().is_empty());

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd { message }));
            assert!(mode.transcript_tail_container.borrow().children().is_empty());
            assert_eq!(mode.chat_container.borrow().children().len(), 1);
            assert!(chat_text(&mode).contains("streamed answer"));
        })
        .await;
}
