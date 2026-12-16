use super::*;

pub(super) struct EmptyBody;

impl pi_ai::request::HttpBody for EmptyBody {
    fn next_chunk(&mut self) -> pi_ai::request::BoxFuture<'_, Option<Result<Vec<u8>, CallbackError>>> {
        Box::pin(async { None })
    }
}

struct RecordingFetch {
    requests: Arc<Mutex<Vec<HttpRequest>>>,
}

impl Fetch for RecordingFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> pi_ai::request::BoxFuture<'_, Result<pi_ai::request::HttpResponse, CallbackError>> {
        self.requests.lock().expect("requests").push(request);
        Box::pin(async {
            Ok(pi_ai::request::HttpResponse {
                status: 200,
                status_text: "OK".to_owned(),
                headers: Vec::new(),
                body: Box::new(EmptyBody),
            })
        })
    }
}

#[test]
fn changelog_display_returns_only_entries_newer_than_the_seen_version() {
    let temp = tempfile::tempdir().expect("temp dir");
    let path = temp.path().join("CHANGELOG.md");
    std::fs::write(&path, "## [1.1.0]\n- Added feature\n\n## [1.0.0]\n- Older feature\n").expect("changelog");

    let display = changelog_display_for(Some(&JsString::from("1.0.0")), &path);
    assert!(display.update_version);
    let markdown = display.markdown.expect("new entry markdown");
    assert!(markdown.contains("Added feature"), "{markdown:?}");
    assert!(!markdown.contains("Older feature"), "{markdown:?}");

    let display = changelog_display_for(Some(&JsString::from("1.1.0")), &path);
    assert!(!display.update_version);
    assert!(display.markdown.is_none());

    let display = changelog_display_for(None, &path);
    assert!(display.update_version);
    assert!(display.markdown.is_none(), "fresh installs record without rendering");

    let display = changelog_display_for(Some(&JsString::from("unreadable")), &path);
    assert!(display.update_version);
    assert!(
        display.markdown.is_none(),
        "invalid saved versions record without rendering"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn startup_changelog_skips_sessions_with_agent_messages() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let saved_version = JsString::from("unreadable");
            mode.settings_mut(|settings| settings.set_last_changelog_version(&saved_version));
            let message = AgentMessage::User(pi_ai::types::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text("Previous request".into()),
                input_source: None,
                provider_native: None,
                timestamp: 1000.0,
            });
            mode.session().agent().set_messages(vec![message]);

            assert!(mode.get_changelog_for_display().unwrap().is_none());
            assert_eq!(
                mode.settings(|settings| settings.get_last_changelog_version().cloned()),
                Some(saved_version)
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn startup_notices_render_new_changelog_entries() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            *mode.changelog_markdown.borrow_mut() = Some(JsString::from("## [1.2.3]\n- Added feature"));
            mode.startup_notices_shown.set(false);
            mode.show_startup_notices_if_needed();
            let rendered = pi_tui::utils::strip_terminal_sequences(JsString::join(
                mode.chat_container.borrow_mut().render(120),
                "\n",
            ));
            assert!(rendered.contains("What's New"), "{rendered:?}");
            assert!(rendered.contains("Added feature"), "{rendered:?}");
            let children = mode.chat_container.borrow().children().len();
            mode.show_startup_notices_if_needed();
            assert_eq!(mode.chat_container.borrow().children().len(), children);

            mode.chat_container.borrow_mut().clear();
            mode.settings_mut(|settings| settings.set_collapse_changelog(true));
            mode.startup_notices_shown.set(false);
            mode.show_startup_notices_if_needed();
            let rendered = pi_tui::utils::strip_terminal_sequences(JsString::join(
                mode.chat_container.borrow_mut().render(120),
                "\n",
            ));
            assert!(
                rendered.contains("Updated to v1.2.3. Use /changelog to view full changelog."),
                "{rendered:?}"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn install_telemetry_reports_the_version_through_the_configured_fetch() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let requests = Arc::new(Mutex::new(Vec::new()));
            *mode.http_fetch.borrow_mut() = Some(Arc::new(RecordingFetch {
                requests: Arc::clone(&requests),
            }));
            mode.report_install_telemetry(&JsString::from("0.84.1"));
            for _ in 0..50 {
                if !requests.lock().expect("requests").is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            {
                let recorded = requests.lock().expect("requests");
                assert_eq!(recorded.len(), 1);
                assert_eq!(recorded[0].url, "https://pi.dev/api/report-install?version=0.84.1");
                assert_eq!(
                    recorded[0].headers,
                    vec![(
                        "User-Agent".to_owned(),
                        encode_node_utf8(&crate::utils::pi_user_agent::get_pi_user_agent(&"0.84.1".into()))
                    )]
                );
            }
            requests.lock().expect("requests").clear();
            mode.settings_mut(|settings| settings.set_enable_install_telemetry(false));
            mode.report_install_telemetry(&JsString::from("0.84.1"));
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(requests.lock().expect("requests").is_empty());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn prompt_activity_keeps_the_editor_prompt_static() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            let working = |mode: &Rc<InteractiveMode>| {
                let editor = mode.editor();
                let rendered =
                    pi_tui::utils::strip_terminal_sequences(JsString::join(editor.borrow_mut().render(80), "\n"));
                pi_tui::components::loader::DEFAULT_FRAMES
                    .iter()
                    .any(|frame| rendered.contains(*frame))
            };
            assert!(!working(&mode));
            mode.set_prompt_activity(PromptActivitySource::SummaryMaterialization, true);
            assert!(!working(&mode), "prompt activity must use the status area");
            mode.set_prompt_activity(PromptActivitySource::SummaryMaterialization, false);
            assert!(!working(&mode));

            mode.interaction.working_visible.set(false);
            mode.set_prompt_activity(PromptActivitySource::Compaction, true);
            assert!(!working(&mode), "hidden working state must not animate");
            mode.interaction.working_visible.set(true);
            mode.set_prompt_activity(PromptActivitySource::Compaction, false);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn hidden_loader_indicator_keeps_spinner_out_of_status() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _, _faux, _temp) = build_mode().await;
            let loader = mode.create_working_loader(Some(hidden_loader_indicator()));
            let rendered =
                pi_tui::utils::strip_terminal_sequences(JsString::join(loader.borrow_mut().render(80), "\n"));

            assert!(rendered.contains("Thinking..."), "{rendered:?}");
            assert!(
                !pi_tui::components::loader::DEFAULT_FRAMES
                    .iter()
                    .any(|frame| rendered.contains(*frame)),
                "{rendered:?}"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn completed_thinking_duration_survives_model_request_end_before_tool_call() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestStart));
            clock.advance(6_000.0);
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestEnd));

            let mut assistant = faux_assistant_message("", Default::default());
            assistant.content = vec![
                pi_ai::types::AssistantContent::Thinking(pi_ai::types::ThinkingContent::new("planning")),
                pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                    "call-1",
                    "read",
                    JsObject::default(),
                )),
            ];
            let pi_ai::types::AssistantContent::Thinking(block) = &mut assistant.content[0] else {
                unreachable!()
            };
            block.tokens_per_second = Some(1.66);
            block.tokens_per_second_estimated = Some(false);
            assistant.stop_reason = pi_ai::types::StopReason::ToolUse;
            let message = AgentMessage::Assistant(Box::new(assistant));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: message.clone(),
            }));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd { message }));

            let chat = chat_text(&mode);
            assert!(chat.contains("Thought for 6s · 1.7 tok/s"), "{chat:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn completed_thinking_omits_rate_without_block_measurement() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestStart));
            clock.advance(6_000.0);
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestEnd));

            let mut assistant = faux_assistant_message("", Default::default());
            assistant.content = vec![
                pi_ai::types::AssistantContent::Thinking(pi_ai::types::ThinkingContent::new("planning")),
                pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                    "call-1",
                    "read",
                    JsObject::default(),
                )),
            ];
            assistant.usage.reasoning = Some(30.0);
            assistant.stop_reason = pi_ai::types::StopReason::ToolUse;
            let message = AgentMessage::Assistant(Box::new(assistant));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: message.clone(),
            }));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd { message }));

            let chat = chat_text(&mode);
            assert!(chat.contains("Thought for 6s"), "{chat:?}");
            assert!(!chat.contains("tok/s"), "{chat:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn completed_thinking_duration_follows_text_only_final_reply() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestStart));
            clock.advance(6_000.0);
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestEnd));

            let mut assistant = faux_assistant_message("", Default::default());
            assistant.content = vec![
                pi_ai::types::AssistantContent::Thinking(pi_ai::types::ThinkingContent::new("planning")),
                pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new("Final answer")),
            ];
            let pi_ai::types::AssistantContent::Thinking(block) = &mut assistant.content[0] else {
                unreachable!()
            };
            block.tokens_per_second = Some(5.0);
            block.tokens_per_second_estimated = Some(false);
            let message = AgentMessage::Assistant(Box::new(assistant));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: message.clone(),
            }));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd { message }));

            let chat = chat_text(&mode);
            let answer = chat.find("Final answer").expect("final reply text");
            let line = chat.find("Thought for 6s · 5.0 tok/s").expect("thinking line");
            assert!(answer < line, "{chat:?}");
            mode.stop().unwrap();
        })
        .await;
}

/// QA r83: an image attached for a text-only model reached the provider as a placeholder with no
/// notice to the user (Supervisor-approved warning, 2026-12-08).
#[tokio::test(flavor = "current_thread")]
async fn image_prompt_for_a_text_only_model_shows_a_warning() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let image_message = || {
                AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Blocks(vec![
                        pi_ai::types::UserContentBlock::Text(pi_ai::types::TextContent::new("describe")),
                        pi_ai::types::UserContentBlock::Image(pi_ai::types::ImageContent::new(
                            "iVBORw0KGgo=",
                            "image/png",
                        )),
                    ]),
                    input_source: None,
                    provider_native: None,
                    timestamp: 0.0,
                })
            };
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: image_message(),
            }));
            assert!(!chat_text(&mode).contains("does not support images"));

            let mut text_only = mode.session().model();
            text_only.input = vec![pi_ai::types::Modality::Text];
            let model_id = text_only.id.clone();
            mode.session().agent().set_model(text_only);
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: image_message(),
            }));
            let chat = chat_text(&mode);
            assert!(
                chat.contains(format!(
                    "Warning: {model_id} does not support images; it saw a placeholder instead"
                )),
                "{chat:?}"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn wait_agent_only_turn_omits_thinking_duration() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestStart));
            clock.advance(6_000.0);
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestEnd));

            let mut assistant = faux_assistant_message("", Default::default());
            assistant.content = vec![
                pi_ai::types::AssistantContent::Thinking(pi_ai::types::ThinkingContent::new("planning")),
                pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                    "wait-1",
                    "wait_agent",
                    JsObject::default(),
                )),
            ];
            assistant.stop_reason = pi_ai::types::StopReason::ToolUse;
            let message = AgentMessage::Assistant(Box::new(assistant));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: message.clone(),
            }));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd { message }));

            let chat = chat_text(&mode);
            assert!(!chat.contains("Thought for"), "{chat:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn custom_working_indicator_renders_in_the_status_loader() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _, _faux, _temp) = build_mode().await;
            let default_loader = mode.create_working_loader(mode.get_working_loader_indicator(WorkingLoaderView::Main));
            let default_rendered =
                pi_tui::utils::strip_terminal_sequences(JsString::join(default_loader.borrow_mut().render(80), "\n"));
            assert!(
                pi_tui::components::loader::DEFAULT_FRAMES
                    .iter()
                    .any(|frame| default_rendered.contains(*frame)),
                "{default_rendered:?}"
            );

            mode.set_working_indicator(Some(WorkingIndicatorOptions {
                frames: Some(vec![JsString::from("CUSTOM")]),
                interval_ms: Some(80.0),
            }));
            let custom_loader = mode.create_working_loader(mode.get_working_loader_indicator(WorkingLoaderView::Main));
            let custom_rendered =
                pi_tui::utils::strip_terminal_sequences(JsString::join(custom_loader.borrow_mut().render(80), "\n"));
            assert!(custom_rendered.contains("CUSTOM"), "{custom_rendered:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn editor_layout_callback_positions_the_working_editor() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            let position = mode.default_editor.borrow_mut().editor_mut().get_prompt_position();
            assert!(position.is_some(), "editor layout must place the prompt cell");
        })
        .await;
}

#[derive(Default)]
struct WorkingSurfaceCalls {
    origin: Option<(i64, i64)>,
    indicators: Vec<Option<pi_tui::LoaderIndicatorOptions>>,
}

struct WorkingSurfaceEditor(Arc<Mutex<WorkingSurfaceCalls>>);

impl Component for WorkingSurfaceEditor {
    fn render(&mut self, _width: usize) -> Vec<JsString> {
        vec![JsString::from("working-surface-editor")]
    }
}

impl EditorComponent for WorkingSurfaceEditor {
    fn get_text(&self) -> Result<JsString, CallbackError> {
        Ok(JsString::default())
    }

    fn set_text(&mut self, _text: &JsString) -> Result<(), CallbackError> {
        Ok(())
    }

    fn supports_working_prompt(&self) -> bool {
        true
    }

    fn set_working_indicator(&mut self, options: Option<pi_tui::LoaderIndicatorOptions>) {
        self.0.lock().unwrap().indicators.push(options);
    }

    fn set_screen_origin(&mut self, row: i64, col: i64) {
        self.0.lock().unwrap().origin = Some((row, col));
    }

    fn clear_screen_origin(&mut self) {
        self.0.lock().unwrap().origin = None;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn custom_editor_gets_its_layout_origin_and_no_indicator_options() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            let calls = Arc::new(Mutex::new(WorkingSurfaceCalls::default()));
            let factory: ExtensionEditorFactory = Arc::new({
                let calls = Arc::clone(&calls);
                move |_, _, _| {
                    Rc::new(RefCell::new(WorkingSurfaceEditor(Arc::clone(&calls)))) as Rc<RefCell<dyn EditorComponent>>
                }
            });
            mode.set_custom_editor_component(Some(factory)).unwrap();
            mode.set_working_indicator(Some(WorkingIndicatorOptions {
                frames: Some(vec![JsString::from("a"), JsString::from("b")]),
                interval_ms: None,
            }));
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("working-surface-editor")
            })
            .await;
            // Read the current editor on every layout.
            assert!(
                calls.lock().unwrap().origin.is_some(),
                "replacement editor must be positioned"
            );
            // Working editor synchronization never forwards the extension's frames.
            assert!(calls.lock().unwrap().indicators.iter().all(Option::is_none));
            assert!(!calls.lock().unwrap().indicators.is_empty());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn anthropic_subscription_auth_warning_is_shown_once() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let mut credentials = serde_json::Map::new();
            credentials.insert(
                "anthropic".to_owned(),
                serde_json::json!({"type": "oauth", "access": "token", "refresh": "refresh", "expires": 0}),
            );
            let (mode, terminal, _faux, _temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                vec![pi_ai::providers::anthropic::anthropic_provider()],
                credentials,
                false,
                TestModeSetup::default(),
            )
            .await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            let model = mode
                .session()
                .model_registry()
                .get_all()
                .into_iter()
                .find(|model| model.provider == "anthropic")
                .expect("anthropic model");

            mode.maybe_warn_about_anthropic_subscription_auth(Some(model.clone()))
                .await;
            let rendered = pi_tui::utils::strip_terminal_sequences(JsString::join(
                mode.chat_container.borrow_mut().render(200),
                "\n",
            ));
            assert!(
                rendered.contains("Anthropic subscription auth is active."),
                "{rendered:?}"
            );
            assert!(mode.anthropic_subscription_warning_shown.get());

            mode.chat_container.borrow_mut().clear();
            mode.maybe_warn_about_anthropic_subscription_auth(Some(model)).await;
            let rendered = pi_tui::utils::strip_terminal_sequences(JsString::join(
                mode.chat_container.borrow_mut().render(200),
                "\n",
            ));
            assert!(!rendered.contains("Anthropic subscription auth is active."));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn anthropic_subscription_auth_warning_respects_the_settings_opt_out() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let mut settings = serde_json::Map::new();
            settings.insert("warnings".to_owned(), serde_json::json!({"anthropicExtraUsage": false}));
            let mut credentials = serde_json::Map::new();
            credentials.insert(
                "anthropic".to_owned(),
                serde_json::json!({"type": "oauth", "access": "token", "refresh": "refresh", "expires": 0}),
            );
            let (mode, _terminal, _faux, _temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(
                    settings
                        .into_iter()
                        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                        .collect::<pi_js_compat::js_json::JsObject>(),
                    SettingsManagerCreateOptions::default(),
                ),
                vec![pi_ai::providers::anthropic::anthropic_provider()],
                credentials,
                false,
                TestModeSetup::default(),
            )
            .await;
            let model = mode
                .session()
                .model_registry()
                .get_all()
                .into_iter()
                .find(|model| model.provider == "anthropic")
                .expect("anthropic model");
            mode.maybe_warn_about_anthropic_subscription_auth(Some(model)).await;
            assert!(!mode.anthropic_subscription_warning_shown.get());
            assert!(mode.chat_container.borrow().children().is_empty());
        })
        .await;
}
