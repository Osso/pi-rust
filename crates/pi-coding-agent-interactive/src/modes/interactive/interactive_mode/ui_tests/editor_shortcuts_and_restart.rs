use super::*;

#[derive(Default)]
pub(super) struct TestEditorComponent;

impl Component for TestEditorComponent {
    fn render(&mut self, _width: usize) -> Vec<JsString> {
        vec![JsString::from("custom-editor")]
    }
}

impl EditorComponent for TestEditorComponent {
    fn get_text(&self) -> Result<JsString, CallbackError> {
        Ok(JsString::default())
    }

    fn set_text(&mut self, _text: &JsString) -> Result<(), CallbackError> {
        Ok(())
    }
}

struct TestDetachHandle {
    detached: Arc<std::sync::atomic::AtomicBool>,
}

impl crate::core::tool_detach_registry::ToolDetachHandle for TestDetachHandle {
    fn detach(&self) -> Result<bool, CallbackError> {
        self.detached.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(true)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn ctrl_b_moves_cursor_without_a_detachable_tool() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start_ui(&mode).await;
            assert!(!mode.session().has_detachable_tool());

            terminal.borrow_mut().send_read(b"abc\x02X");
            mode.ui.process_events();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "abXc");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn background_tool_keybinding_detaches_the_running_tool_and_shows_the_hint() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            let output = pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            assert!(output.contains("Press ctrl+o to show full startup help and loaded resources."));
            terminal.borrow_mut().send_input("\u{f}");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("ctrl+b to background tools")
            })
            .await;
            assert!(output.contains("ctrl+b to background tools"), "output:\n{output:?}");

            let context = mode.session().extension_runner().create_context();
            let registry = context
                .tool_detach_registry()
                .expect("registry getter")
                .expect("session registry");
            let detached = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let subscription = registry.register(Arc::new(TestDetachHandle {
                detached: Arc::clone(&detached),
            }));
            assert!(mode.session().has_detachable_tool());

            terminal.borrow_mut().send_input("\u{2}");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Detached tool to background job")
            })
            .await;
            assert!(
                detached.load(std::sync::atomic::Ordering::SeqCst),
                "output:\n{output:?}"
            );
            drop(subscription);
        })
        .await;
}

type RestartOutcome = Arc<Mutex<Option<Result<(), JsString>>>>;
type RestartCalls = Arc<Mutex<Vec<(Option<JsString>, JsString)>>>;

async fn build_mode_with_restart_extension() -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    tempfile::TempDir,
    RestartOutcome,
    RestartCalls,
) {
    let runtime = crate::core::extensions::create_extension_runtime();
    let outcome: RestartOutcome = Arc::new(Mutex::new(None));
    let command_outcome = Arc::clone(&outcome);
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let command_outcome = Arc::clone(&command_outcome);
        api.register_command(
            "restart-test",
            None,
            None,
            Arc::new(
                move |_args: JsString, ctx: crate::core::extensions::ExtensionCommandContext| {
                    let command_outcome = Arc::clone(&command_outcome);
                    Box::pin(async move {
                        let result = match ctx.restart(Some(crate::core::extensions::types::RestartOptions {
                            notice: None,
                            process: None,
                        })) {
                            Ok(future) => future.await.map_err(|error| error.message),
                            Err(error) => Err(error.message),
                        };
                        *command_outcome.lock().unwrap() = Some(result);
                        Ok(())
                    })
                        as crate::core::extensions::BoxFuture<
                            'static,
                            Result<(), crate::core::extensions::HandlerError>,
                        >
                },
            ),
        )
        .expect("restart command");
        Box::pin(async { Ok(()) })
    });
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &JsString::from("/tmp"),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &JsString::from("/tmp/restart-extension"),
    )
    .await
    .expect("extension");
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(crate::core::extensions::LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    }) as Arc<dyn crate::core::resource_loader::ResourceLoader>;
    let calls: RestartCalls = Arc::new(Mutex::new(Vec::new()));
    let (mode, terminal, _faux, temp) = build_mode_with_extra_providers(
        loader,
        None,
        SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
        Vec::new(),
        serde_json::Map::new(),
        true,
        TestModeSetup::default(),
    )
    .await;
    (mode, terminal, temp, outcome, calls)
}

#[tokio::test(flavor = "current_thread")]
async fn extension_command_name_ends_at_the_first_whitespace_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _temp, _outcome, _calls) = build_mode_with_restart_extension().await;
            assert!(mode.is_extension_command(&"/restart-test".into()));
            assert!(mode.is_extension_command(&"/restart-test\targ".into()));
            assert!(!mode.is_extension_command(&"/ restart-test".into()));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn command_restart_always_restarts_the_process_and_propagates_errors() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _temp, outcome, calls) = build_mode_with_restart_extension().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            let session_file = mode.session().session_file().expect("persisted session file");

            {
                let calls = Arc::clone(&calls);
                let runtime = mode.runtime.clone();
                runtime.set_process_restarter(Arc::new(move |options| {
                    let calls = Arc::clone(&calls);
                    Box::pin(async move {
                        calls
                            .lock()
                            .unwrap()
                            .push((options.prompt.clone(), options.session_file.clone()));
                        Err(CallbackError::new("restart failed"))
                    })
                }));
            }

            terminal.borrow_mut().send_input("/restart-test");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();

            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            while outcome.lock().unwrap().is_none() && tokio::time::Instant::now() < deadline {
                mode.ui.process_events();
                mode.ui.flush_pending().unwrap();
                mode.poll_timers();
                while let Ok(event) = events.try_recv() {
                    mode.handle_session_event(event);
                }
                mode.handle_ui_requests().await;
                mode.drain_actions().await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }

            assert_eq!(
                outcome.lock().unwrap().clone(),
                Some(Err(JsString::from("restart failed"))),
                "the extension caller observes the restart failure"
            );
            let calls = calls.lock().unwrap().clone();
            assert_eq!(calls, vec![(None, session_file)], "restart must use the process path");
        })
        .await;
}
pub(super) async fn build_mode_for_stop(
    settings: crate::core::settings_manager::Settings,
) -> (Rc<InteractiveMode>, Rc<RefCell<CaptureTerminal>>, tempfile::TempDir) {
    let (mode, terminal, _faux, temp) = build_mode_with_extra_providers(
        StaticResourceLoader::new(),
        None,
        SettingsManager::in_memory(settings, SettingsManagerCreateOptions::default()),
        Vec::new(),
        serde_json::Map::new(),
        false,
        TestModeSetup::default(),
    )
    .await;
    (mode, terminal, temp)
}

pub(super) fn stop_settings(value: Value) -> crate::core::settings_manager::Settings {
    value
        .as_object()
        .expect("settings object")
        .clone()
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>()
}

pub(super) struct DisposingFooter(pub(super) std::sync::Arc<std::sync::atomic::AtomicBool>);

impl crate::core::extensions::types::ExtensionUiComponent for DisposingFooter {
    fn render(&self, _width: usize) -> Vec<JsString> {
        Vec::new()
    }

    fn dispose(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
