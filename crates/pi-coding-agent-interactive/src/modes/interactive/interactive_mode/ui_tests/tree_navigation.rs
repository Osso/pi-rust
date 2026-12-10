use super::*;

#[tokio::test(flavor = "current_thread")]
async fn tree_selector_navigates_to_the_selected_entry() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            init_dark_theme();
            let mut settings_map = serde_json::Map::new();
            settings_map.insert("branchSummary".to_owned(), serde_json::json!({"skipPrompt": true}));
            let settings = SettingsManager::in_memory(
                settings_map
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            terminal.borrow_mut().send_input("hi");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("hello from faux")
            })
            .await;
            assert!(mode.session().messages().len() >= 2);

            terminal.borrow_mut().send_input("/tree");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| output.contains("Session Tree")).await;
            assert!(output.contains("Session Tree"));

            terminal.borrow_mut().send_input("\u{1b}[A");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Navigated to selected point")
            })
            .await;
            assert!(output.contains("Navigated to selected point"));
            assert_eq!(mode.session().messages().len(), 2);
            assert_eq!(mode.session().get_last_assistant_text(), Some("hello from faux".into()));
        })
        .await;
}

/// Setting a theme instance through the theme controller turns off auto-sync.
#[tokio::test(flavor = "current_thread")]
async fn extension_theme_instance_disables_terminal_theme_auto_sync() {
    tokio::task::LocalSet::new()
        .run_until(async {
            init_dark_theme();
            let settings = SettingsManager::in_memory(
                serde_json::from_value(serde_json::json!({"theme": "light/dark"})).unwrap(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            let _events = start(&mode).await;
            let raw =
                |terminal: &Rc<RefCell<CaptureTerminal>>| JsString::join(&terminal.borrow().writes, "").to_utf8_lossy();
            assert!(raw(&terminal).contains("\x1b[?2031h"), "auto-sync enabled at startup");
            assert!(!raw(&terminal).contains("\x1b[?2031l"));
            let custom = crate::modes::interactive::theme::current_theme();
            mode.set_theme_instance(custom);
            assert!(
                raw(&terminal).contains("\x1b[?2031l"),
                "auto-sync disabled by the in-memory theme"
            );
        })
        .await;
}

/// An image-only prompt yields no text and keeps a whitespace draft.
#[tokio::test(flavor = "current_thread")]
async fn tree_navigation_with_empty_editor_text_keeps_a_whitespace_draft() {
    tokio::task::LocalSet::new()
        .run_until(async {
            init_dark_theme();
            let (mode, _terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
            )
            .await;
            mode.editor().borrow_mut().set_text(&"    ".into()).unwrap();
            mode.show_tree_navigation_result(Some(JsString::default())).unwrap();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "    ");
            mode.show_tree_navigation_result(Some("restored".into())).unwrap();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "restored");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn tree_selection_uses_the_leaf_after_a_response_finishes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut settings_map = serde_json::Map::new();
            settings_map.insert("branchSummary".to_owned(), serde_json::json!({"skipPrompt": true}));
            let settings = SettingsManager::in_memory(
                settings_map
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, terminal, faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            let response_started = Arc::new(tokio::sync::Notify::new());
            let release_response = Arc::new(tokio::sync::Notify::new());
            let response_started_in_factory = Arc::clone(&response_started);
            let release_response_in_factory = Arc::clone(&release_response);
            faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                move |_, _, _, _| {
                    let response_started = Arc::clone(&response_started_in_factory);
                    let release_response = Arc::clone(&release_response_in_factory);
                    Box::pin(async move {
                        response_started.notify_one();
                        release_response.notified().await;
                        Ok(faux_assistant_message("late reply", Default::default()))
                    })
                },
            ))]);
            let session = mode.session();
            let prompt =
                tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            response_started.notified().await;
            let leaf_when_tree_opened = mode
                .session()
                .session_manager()
                .get_leaf_id()
                .cloned()
                .expect("user entry is current while response is open");
            mode.show_tree_selector(None, None);
            let selector = mode.editor_container.borrow().children()[0].clone();
            assert!(!Rc::ptr_eq(&selector, &mode.editor_handle.borrow()));

            release_response.notify_one();
            let output = pump(&mode, &mut events, &terminal, |output| output.contains("late reply")).await;
            assert!(output.contains("late reply"), "{output:?}");
            prompt.await.unwrap().unwrap();
            mode.session().wait_for_idle().await;
            let response_chat = chat_text(&mode);
            assert!(response_chat.contains("late reply"), "{response_chat:?}");
            let leaf_after_response = mode
                .session()
                .session_manager()
                .get_leaf_id()
                .cloned()
                .expect("assistant entry is current after response");
            assert_ne!(leaf_after_response, leaf_when_tree_opened);

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let selection_status = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let chat = chat_text(&mode);
                    if chat.contains("Already at this point") || chat.contains("Navigated to selected point") {
                        return chat;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("tree selection should finish");
            assert!(
                selection_status.contains("Navigated to selected point"),
                "selection status: {selection_status:?}"
            );
            assert!(
                !selection_status.contains("Already at this point"),
                "selection used the leaf captured before the response: {selection_status:?}"
            );
            let editor_restored = mode
                .editor_container
                .borrow()
                .children()
                .first()
                .is_some_and(|child| Rc::ptr_eq(child, &mode.editor_handle.borrow()));
            assert!(editor_restored, "selection restores the editor");
            mode.stop().unwrap();
        })
        .await;
}

pub(super) async fn gated_input_loader(
    prompt: &'static str,
    started: &Arc<tokio::sync::Notify>,
    release: &Arc<tokio::sync::Notify>,
    input_result: InputEventResult,
) -> Arc<StaticResourceLoader> {
    use crate::core::extensions::{ExtensionContext, ExtensionFactory, InputEvent};

    let started = Arc::clone(started);
    let release = Arc::clone(release);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        let input_result = input_result.clone();
        api.on_input(
            move |event: InputEvent,
                  _: ExtensionContext|
                  -> BoxFuture<'static, Result<Option<InputEventResult>, HandlerError>> {
                let started = Arc::clone(&started);
                let release = Arc::clone(&release);
                let input_result = input_result.clone();
                Box::pin(async move {
                    if event.text != prompt {
                        return Ok(Some(InputEventResult::Continue));
                    }
                    started.notify_one();
                    release.notified().await;
                    Ok(Some(input_result))
                })
            },
        )
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let runtime = crate::core::extensions::create_extension_runtime();
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"/tmp/tree-queued-prompt".into(),
    )
    .await
    .unwrap();
    Arc::new(StaticResourceLoader {
        extensions: Some(crate::core::extensions::LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    })
}

#[tokio::test(flavor = "current_thread")]
async fn branch_summary_cleanup_does_not_wait_for_queued_prompt_preflight() {
    tokio::task::LocalSet::new()
        .run_until(async {
            const QUEUED_PROMPT: &str = "Queued during branch summary";
            let input_started = Arc::new(tokio::sync::Notify::new());
            let release_input = Arc::new(tokio::sync::Notify::new());
            let input_result = InputEventResult::Continue;
            let loader = gated_input_loader(QUEUED_PROMPT, &input_started, &release_input, input_result).await;
            let (mode, terminal, faux, _temp) = build_mode_with_loader(loader, None).await;
            let mut events = start(&mode).await;
            let session = mode.session();
            session
                .prompt("Earlier branch", PromptOptions::default())
                .await
                .unwrap();
            session.wait_for_idle().await;
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("hello from faux")
            })
            .await;
            let selected_id = session.get_user_messages_for_forking()[0].entry_id.clone();

            let summary_started = Arc::new(tokio::sync::Notify::new());
            let release_summary = Arc::new(tokio::sync::Notify::new());
            let started = summary_started.clone();
            let release = release_summary.clone();
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let started = started.clone();
                    let release = release.clone();
                    Box::pin(async move {
                        started.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Abandoned branch summary", Default::default()))
                    })
                })),
                faux_assistant_message("Queued prompt answered", Default::default()).into(),
            ]);
            let escape_called = Rc::new(Cell::new(false));
            mode.default_editor.borrow_mut().on_escape = Some(Rc::new({
                let escape_called = escape_called.clone();
                move || escape_called.set(true)
            }));

            mode.show_tree_selector(Some(selected_id), Some(TreeFilterMode::Default));
            terminal.borrow_mut().send_input("\r");
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Summarize branch?")
            })
            .await;
            terminal.borrow_mut().send_input("\x1b[B");
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            tokio::time::timeout(Duration::from_secs(5), summary_started.notified())
                .await
                .expect("branch summarization should start");
            assert!(status_text(&mode).contains("Summarizing branch..."));
            mode.submit(QUEUED_PROMPT.into()).await.unwrap();
            let pending = JsString::join(mode.pending_messages_container.borrow_mut().render(100), "\n");
            assert!(pending.contains(QUEUED_PROMPT), "{pending:?}");

            release_summary.notify_one();
            tokio::time::timeout(Duration::from_secs(5), input_started.notified())
                .await
                .expect("queued prompt should enter input preflight");
            assert_branch_summary_released_ui(&mode, &terminal, &escape_called);

            release_input.notify_one();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Queued prompt answered")
            })
            .await;
            session.wait_for_idle().await;
            assert_eq!(session.get_last_assistant_text(), Some("Queued prompt answered".into()));
            assert!(
                session
                    .get_user_messages_for_forking()
                    .iter()
                    .any(|message| message.text == QUEUED_PROMPT)
            );
            mode.stop().unwrap();
        })
        .await;
}

fn assert_branch_summary_released_ui(
    mode: &Rc<InteractiveMode>,
    terminal: &RefCell<CaptureTerminal>,
    escape_called: &Cell<bool>,
) {
    assert!(chat_text(mode).contains("Navigated to selected point"));
    let status = status_text(mode);
    assert!(
        !status.contains("Summarizing branch..."),
        "summary loader remains: {status:?}"
    );
    assert!(
        !mode
            .interaction
            .prompt_activity_sources
            .borrow()
            .contains(&PromptActivitySource::BranchSummary),
        "branch-summary activity must end before queued preflight finishes"
    );
    terminal.borrow_mut().send_input("\x1b");
    mode.ui.process_events();
    assert!(
        escape_called.get(),
        "Escape must use its previous handler during queued preflight"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn branch_summary_failure_preserves_concurrent_compaction_status() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            let session = mode.session();
            session.prompt("branch", PromptOptions::default()).await.unwrap();
            session.wait_for_idle().await;

            let leaf_id = session
                .session_manager()
                .get_leaf_id()
                .cloned()
                .expect("assistant entry is current");
            let selected_entry_id = session
                .session_manager()
                .get_entry(&leaf_id)
                .and_then(SessionEntry::parent_id)
                .cloned()
                .expect("assistant entry has a parent user entry");
            let summary_started = Arc::new(tokio::sync::Notify::new());
            let release_summary = Arc::new(tokio::sync::Notify::new());
            let summary_started_in_factory = Arc::clone(&summary_started);
            let release_summary_in_factory = Arc::clone(&release_summary);
            faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                move |_, _, _, _| {
                    let summary_started = Arc::clone(&summary_started_in_factory);
                    let release_summary = Arc::clone(&release_summary_in_factory);
                    Box::pin(async move {
                        summary_started.notify_one();
                        release_summary.notified().await;
                        Err(CallbackError::new("branch summary failed"))
                    })
                },
            ))]);
            let selection_mode = Rc::clone(&mode);
            let selection = tokio::task::spawn_local(async move {
                selection_mode
                    .handle_tree_selection(selected_entry_id, TreeFilterMode::Default)
                    .await
            });
            let mut selector = None;
            for _ in 0..50 {
                mode.handle_ui_requests().await;
                let children = mode.editor_container.borrow().children().to_vec();
                if children
                    .first()
                    .is_some_and(|child| !Rc::ptr_eq(child, &mode.editor_handle.borrow()))
                {
                    selector = children.first().cloned();
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let selector = selector.expect("branch-summary choice selector mounted");
            selector.borrow_mut().handle_input(&JsString::from("\u{1b}[B"));
            selector.borrow_mut().handle_input(&JsString::from("\r"));
            tokio::time::timeout(Duration::from_secs(5), summary_started.notified())
                .await
                .expect("branch summarization should start");

            mode.handle_event(AgentSessionEvent::CompactionStart(
                crate::core::agent_session::CompactionStartEvent {
                    event_type: "compaction_start",
                    reason: "manual".to_owned(),
                    source_hint: None,
                },
            ));
            assert!(status_text(&mode).contains("Compacting context"));

            release_summary.notify_one();
            tokio::time::timeout(Duration::from_secs(5), selection)
                .await
                .expect("tree selection should finish")
                .unwrap()
                .unwrap();
            assert!(
                status_text(&mode).contains("Compacting context"),
                "branch-summary cleanup removed another status: {:?}",
                status_text(&mode)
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
            mode.stop().unwrap();
        })
        .await;
}
