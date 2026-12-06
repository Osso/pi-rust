#[derive(Debug, PartialEq)]
enum StartupPromptEvent {
    AgentStart,
    User(pi_ai::types::UserContent),
    SteeringQueued,
    AgentEnd,
}

impl StartupPromptEvent {
    fn from_session_event(event: &AgentSessionEvent) -> Option<Self> {
        match event {
            AgentSessionEvent::AgentEnd(_) => Some(Self::AgentEnd),
            AgentSessionEvent::SteeringMessageQueued(_) => Some(Self::SteeringQueued),
            _ => match agent_event(event) {
                Some(AgentEvent::AgentStart) => Some(Self::AgentStart),
                Some(AgentEvent::MessageStart {
                    message: AgentMessage::User(user),
                }) => Some(Self::User(user.content.clone())),
                _ => None,
            },
        }
    }
}

async fn build_startup_prompt_mode(
    options: InteractiveModeOptions,
    loader: Arc<StaticResourceLoader>,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    let mut settings = SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default());
    settings.set_quiet_startup(true);
    let setup = TestModeSetup {
        interactive_options: options,
        ..Default::default()
    };
    build_mode_with_extra_providers(loader, None, settings, Vec::new(), serde_json::Map::new(), false, setup).await
}

async fn stop_startup_prompt_mode(mode: &InteractiveMode, run: tokio::task::JoinHandle<Result<(), CallbackError>>) {
    mode.shutdown_requested.set(true);
    tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .expect("interactive shutdown")
        .expect("interactive task")
        .expect("interactive result");
}

#[tokio::test(flavor = "current_thread")]
async fn startup_cli_prompts_open_separate_turns() {
    use pi_ai::types::{TextContent, TextOrImageContent, UserContent};

    tokio::task::LocalSet::new()
        .run_until(async {
            let first = "Inspect the image";
            let second = "Describe the top left";
            let png =
                "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";
            let image = ImageContent::new(png, "image/png");
            let (mode, _, _, _temp) = build_startup_prompt_mode(
                InteractiveModeOptions {
                    initial_message: Some(first.into()),
                    initial_images: Some(vec![image.clone()]),
                    initial_messages: vec![second.into()],
                    ..Default::default()
                },
                StaticResourceLoader::new(),
            )
            .await;
            let faux = faux_provider(RegisterFauxProviderOptions {
                api: Some("faux".into()),
                provider: Some("faux".into()),
                tokens_per_second: Some(40.0),
                ..Default::default()
            });
            faux.set_responses(vec![
                faux_assistant_message("I can see a red pixel in the supplied image.", Default::default()).into(),
                faux_assistant_message("Red.", Default::default()).into(),
            ]);
            mode.session()
                .agent()
                .set_stream_fn(Arc::new(move |model, context, options| {
                    let stream = faux.provider.stream_simple(model, context, options);
                    Box::pin(async move { stream.map_err(pi_agent_core::AgentError::from) })
                }));

            let receiver = capture_startup_prompt_events(&mode);
            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            let observed = read_two_prompt_turns(receiver).await;
            stop_startup_prompt_mode(&mode, run).await;
            let first_content = UserContent::Blocks(vec![
                TextOrImageContent::Text(TextContent::new(first)),
                TextOrImageContent::Image(image),
            ]);
            let second_content = UserContent::Blocks(vec![TextOrImageContent::Text(TextContent::new(second))]);
            assert_eq!(
                observed.expect("both startup prompts reach agent_end"),
                [
                    StartupPromptEvent::AgentStart,
                    StartupPromptEvent::User(first_content),
                    StartupPromptEvent::AgentEnd,
                    StartupPromptEvent::AgentStart,
                    StartupPromptEvent::User(second_content),
                    StartupPromptEvent::AgentEnd,
                ]
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn startup_cli_prompts_display_rejections_and_continue() {
    use crate::core::agent_session::WorkingDirectoryRecoveryHandlers;

    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, _temp) = build_startup_prompt_mode(
                InteractiveModeOptions {
                    initial_message: Some("First request".into()),
                    initial_messages: vec!["/not-a-startup-command".into(), "Last request".into()],
                    ..Default::default()
                },
                StaticResourceLoader::new(),
            )
            .await;
            let reject_first = AtomicBool::new(true);
            mode.session()
                .set_working_directory_recovery_handlers(WorkingDirectoryRecoveryHandlers {
                    before_run: Arc::new(move || {
                        let reject = reject_first.swap(false, Ordering::SeqCst);
                        Box::pin(async move {
                            if reject {
                                return Err(CallbackError::from_rejection(AbortReason::Value(JsValue::String(
                                    "non-Error rejection".into(),
                                ))));
                            }
                            Ok(None)
                        })
                    }),
                    after_turn: Arc::new(|| Box::pin(async { Ok(()) })),
                });
            let reply = "Reply to the last request";
            faux.set_responses(vec![faux_assistant_message(reply, Default::default()).into()]);

            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            let replied = wait_for_terminal_text(&terminal, reply).await;
            let chat = chat_text(&mode);
            stop_startup_prompt_mode(&mode, run).await;
            assert!(replied, "last startup request must still run: {chat:?}");
            let unknown_error = chat.find("Error: Unknown error occurred").expect("non-Error rejection");
            let unknown_command = chat
                .find("Error: Unknown slash command: /not-a-startup-command")
                .expect("Error.message from the rejected slash command");
            let reply_start = chat.find(reply).expect("reply to the last request in chat");
            assert!(
                unknown_error < unknown_command && unknown_command < reply_start,
                "{chat:?}"
            );
        })
        .await;
}

fn capture_startup_prompt_events(mode: &InteractiveMode) -> tokio::sync::mpsc::UnboundedReceiver<StartupPromptEvent> {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    mode.session().subscribe(Arc::new(move |event| {
        if let Some(event) = StartupPromptEvent::from_session_event(event) {
            let _ = sender.send(event);
        }
    }));
    receiver
}

async fn read_two_prompt_turns(
    mut receiver: tokio::sync::mpsc::UnboundedReceiver<StartupPromptEvent>,
) -> Result<Vec<StartupPromptEvent>, tokio::time::error::Elapsed> {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut observed = Vec::new();
        let mut user_count = 0;
        loop {
            let event = receiver.recv().await.expect("prompt event");
            user_count += usize::from(matches!(event, StartupPromptEvent::User(_)));
            let finished = user_count >= 2 && event == StartupPromptEvent::AgentEnd;
            observed.push(event);
            if finished {
                break observed;
            }
        }
    })
    .await
}

async fn submit_editor_input_while_hook_waits(
    options: InteractiveModeOptions,
    held_input: &'static str,
    input_result: InputEventResult,
    editor_prompt: &str,
) -> Vec<StartupPromptEvent> {
    use pi_ai::providers::faux::FauxResponseStep;
    use tokio::sync::Notify;

    let held_input_is_from_editor = options.initial_message.is_none();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let loader = gated_input_loader(held_input, &started, &release, input_result).await;
    let (mode, terminal, faux, _temp) = build_startup_prompt_mode(options, loader).await;
    faux.set_responses(vec![
        FauxResponseStep::Factory(Arc::new(|_, _, _, _| {
            Box::pin(async {
                // Keep the first turn streaming while any competing submission can run.
                tokio::time::sleep(Duration::from_millis(250)).await;
                Ok(faux_assistant_message("First reply", Default::default()))
            })
        })),
        faux_assistant_message("Second reply", Default::default()).into(),
    ]);
    let receiver = capture_startup_prompt_events(&mode);
    let run = tokio::task::spawn_local(Rc::clone(&mode).run());
    if held_input_is_from_editor {
        assert!(wait_for_terminal_text(&terminal, "faux-1").await, "startup");
        terminal.borrow_mut().send_read(format!("{held_input}\r").as_bytes());
    }
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("input hook starts");
    assert!(!mode.session().is_streaming(), "no turn has started at submit time");

    // The key after Enter proves that the terminal loop has dispatched the submission.
    terminal
        .borrow_mut()
        .send_read(format!("{editor_prompt}\rN").as_bytes());
    tokio::time::timeout(Duration::from_secs(5), async {
        while mode.editor().borrow().get_text().unwrap() != "N" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("editor accepts the next key while the input hook waits");
    release.notify_one();

    let observed = read_two_prompt_turns(receiver).await;
    stop_startup_prompt_mode(&mode, run).await;
    observed.expect("both prompts reach agent_end")
}

fn assert_separate_prompt_turns(observed: Vec<StartupPromptEvent>, first: &str, second: &str) {
    use pi_ai::types::{TextContent, TextOrImageContent, UserContent};

    let user_event = |text| {
        StartupPromptEvent::User(UserContent::Blocks(vec![TextOrImageContent::Text(TextContent::new(
            text,
        ))]))
    };
    assert_eq!(
        observed,
        [
            StartupPromptEvent::AgentStart,
            user_event(first),
            StartupPromptEvent::AgentEnd,
            StartupPromptEvent::AgentStart,
            user_event(second),
            StartupPromptEvent::AgentEnd,
        ],
        "each prompt must open its own turn without steering"
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn editor_submission_waits_for_all_cli_startup_prompts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let handled = "Load project notes";
            let startup_prompt = "Summarize the repository";
            let editor_prompt = "List the test suites";
            let observed = submit_editor_input_while_hook_waits(
                InteractiveModeOptions {
                    initial_message: Some(handled.into()),
                    initial_messages: vec![startup_prompt.into()],
                    ..Default::default()
                },
                handled,
                InputEventResult::Handled,
                editor_prompt,
            )
            .await;
            assert_separate_prompt_turns(observed, startup_prompt, editor_prompt);
        })
        .await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn idle_editor_submission_waits_for_the_previous_turn_without_steering() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let first = "Read the project notes";
            let second = "List the test suites";
            let observed = submit_editor_input_while_hook_waits(
                InteractiveModeOptions::default(),
                first,
                InputEventResult::Continue,
                second,
            )
            .await;
            assert_separate_prompt_turns(observed, first, second);
        })
        .await;
}

#[derive(Default)]
struct ImportCallbackCounts {
    before_switch: std::sync::atomic::AtomicUsize,
    factory: std::sync::atomic::AtomicUsize,
}

fn import_loader_running(loader: &ComponentRef) -> bool {
    let mut component = loader.borrow_mut();
    let loader = component.as_any_mut().unwrap().downcast_mut::<pi_tui::components::loader::Loader>().unwrap();
    loader.is_running()
}

fn import_session_identity(mode: &InteractiveMode) -> serde_json::Value {
    serde_json::json!({"id":mode.session().session_id(),"file":mode.session().session_file()})
}

async fn drive_fixture_import(
    mode: &Rc<InteractiveMode>,
    terminal: &Rc<RefCell<CaptureTerminal>>,
    request: &serde_json::Value,
    factory_failure: &Arc<Mutex<Option<CallbackError>>>,
    callbacks: Arc<ImportCallbackCounts>,
) {
    println!("IMPORT_REQUEST {request}");
    let case = request["importFailure"].as_str().unwrap().to_owned();
    let dialogs = Rc::new(RefCell::new(Vec::<Vec<Vec<u16>>>::new()));
    let rejected = Rc::new(RefCell::new(None::<JsValue>));
    let capture_dialogs = dialogs.clone();
    let capture_rejection = rejected.clone();
    let observer = Rc::downgrade(mode);
    let success = case == "success" || case == "cwd-success";
    let session_before = import_session_identity(mode);
    mode.status_container.borrow_mut().add_child(component(Text::new("pre-import status", 0, 0)));
    let loader = mode.create_working_loader(None);
    *mode.loading_animation.borrow_mut() = Some(loader.clone());
    mode.status_container.borrow_mut().add_child(loader.clone());
    let initially_running = import_loader_running(&loader);
    let after_command = Rc::new(Cell::new(None));
    let capture_after_command = after_command.clone();
    terminal.borrow_mut().lifecycle_observer = Some(Rc::new(move |event| {
        if event == "stop" {
            let mode = observer.upgrade().unwrap();
            let render = |view: &mut dyn Component| {
                view.render(120)
                    .into_iter()
                    .map(|line| line.units().to_vec())
                    .collect::<Vec<_>>()
            };
            let mut output = serde_json::json!({"chat":render(&mut *mode.chat_container.borrow_mut()),"status":render(&mut *mode.status_container.borrow_mut()),"dialogs":*capture_dialogs.borrow(),"rejected":*capture_rejection.borrow(),
                "sessionBefore":session_before,"sessionAfter":import_session_identity(&mode),
                "loaderInitiallyRunning":initially_running,"loaderAfterCommand":capture_after_command.get(),
                "beforeSwitchCalls":callbacks.before_switch.load(Ordering::SeqCst),"runtimeFactoryCalls":callbacks.factory.load(Ordering::SeqCst)});
            if success {
                output["messages"] = serde_json::to_value(mode.session().messages()).unwrap();
                output["copiedFile"] = serde_json::json!(
                    std::fs::read_to_string(encode_node_utf8(&mode.session().session_file().unwrap())).unwrap()
                );
            }
            println!("IMPORT_RESULT {output}");
        }
        Ok(())
    }));
    if case == "factory" || case == "cwd-retry-error" {
        *factory_failure.lock().unwrap() = Some(CallbackError::new("File not found: imported dependency"));
    }
    if case == "factory-string" || case == "factory-object" {
        let value = if case == "factory-string" {
            JsValue::String(JsString::from("import failure ") + JsString::from_utf16(vec![0xd800]))
        } else {
            pi_js_compat::js_json!({"reason":"bad import"})
        };
        *factory_failure.lock().unwrap() = Some(CallbackError::from_rejection(
            pi_js_compat::abort::AbortReason::Value(value),
        ));
    }
    let command = if case == "usage" {
        JsString::from("/import \"\"")
    } else {
        js_format!("/import '{}' ignored", request["importPath"].as_str().unwrap())
    };
    let actor = mode.clone();
    let operation = tokio::task::spawn_local(async move { actor.handle_import_command(command).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut last_dialog = Vec::<JsString>::new();
        while !operation.is_finished() {
            mode.handle_ui_requests().await;
            let lines = mode.editor_container.borrow_mut().render(120);
            let frame = JsString::join(&lines, "\n");
            let is_dialog = frame.contains("Import session") || frame.contains("Session cwd not found");
            if is_dialog && lines != last_dialog {
                last_dialog = lines.clone();
                dialogs
                    .borrow_mut()
                    .push(lines.into_iter().map(|line| line.units().to_vec()).collect());
                let cancel = case == "cancel" || (case == "cwd-cancel" && dialogs.borrow().len() == 2);
                terminal.borrow_mut().send_input(if cancel { "\u{1b}" } else { "\r" });
                mode.ui.process_events();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("import UI operation settles");
    if let Err(error) = operation.await.unwrap() {
        *rejected.borrow_mut() = Some(error.thrown_value().as_error().unwrap().value());
    }
    after_command.set(Some(import_loader_running(&loader)));
    mode.stop().unwrap();
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "invoked by startup/import process-boundary parents"]
async fn startup_capture_child() {
    use crate::core::resource_loader::{
        DefaultResourceLoader, DefaultResourceLoaderOptions, InlineExtension, ResourceLoader,
    };
    tokio::task::LocalSet::new().run_until(async {
        let mut request: serde_json::Value = serde_json::from_str(&std::env::var("PI_INTERACTIVE_STARTUP_CASE").unwrap()).unwrap();
        let cwd = request["cwd"].as_str().unwrap();
        let callbacks = Arc::new(ImportCallbackCounts::default());
        let factory = startup_fixture_factory(&request, callbacks.clone());
        let settings = SettingsManager::in_memory(pi_js_compat::js_json!({"quietStartup":request["quiet"].as_bool().unwrap()}).as_object().unwrap().clone(), SettingsManagerCreateOptions::default());
        let loader = Arc::new(DefaultResourceLoader::new(DefaultResourceLoaderOptions {
            cwd: cwd.into(), agent_dir: cwd.into(), settings_manager: Some(Arc::new(Mutex::new(SettingsManager::in_memory(settings.get_global_settings(), SettingsManagerCreateOptions::default())))),
            extension_factories: vec![InlineExtension::Factory { extension_path: None, factory }],
            no_extensions: true, no_skills: true, no_prompt_templates: true, no_themes: true, no_context_files: true,
            ..Default::default()
        }).unwrap());
        loader.reload().await.unwrap();
        let factory_failure = Arc::new(Mutex::new(None));
        let factory_counts = callbacks.clone();
        let runtime_request_observer: RuntimeRequestObserver = Arc::new(move |_| { factory_counts.factory.fetch_add(1, Ordering::SeqCst); });
        let (initial, terminal, _faux, _temp) = build_mode_with_extra_providers(loader.clone(), None, settings, Vec::new(), serde_json::Map::new(), request["importFailure"].is_string() && request["importFailure"].as_str() != Some("memory"), TestModeSetup { cwd: Some(cwd.into()), runtime_factory_failure: Some(factory_failure.clone()), runtime_request_observer: Some(runtime_request_observer), ..Default::default() }).await;
        let models: Vec<_> = initial.session().model_registry().get_all().into_iter().filter(|model| model.provider == "faux").collect();
        request["models"] = serde_json::to_value(&models).unwrap();
        request["colors"] = serde_json::json!(crate::modes::interactive::theme::REQUIRED_COLORS);
        if request["scoped"].as_bool().unwrap() {
            initial.session().set_scoped_models(models.into_iter().enumerate().map(|(index, model)| crate::core::model_resolver::ScopedModel { model, thinking_level: Some(if index == 0 { ThinkingLevel::Off } else { ThinkingLevel::Medium }) }).collect());
        }
        if request["restored"].as_bool().unwrap() {
            let message: AgentMessage = js_json::from_value(&pi_js_compat::js_json!({"role":"user","content":"Restored startup message","timestamp":0})).unwrap();
            initial.session().session_manager().append_message(message.clone()).unwrap();
            initial.session().agent().set_messages(vec![message]);
        }
        terminal.borrow_mut().columns = 120;
        terminal.borrow_mut().rows = 40;
        let terminal_trait: Rc<RefCell<dyn Terminal>> = terminal.clone();
        let mode = InteractiveMode::new(initial.runtime.clone(), InteractiveModeOptions { verbose: request["verbose"].as_bool().unwrap(), ..Default::default() }, Some(terminal_trait)).await.unwrap();
        println!("\nSTARTUP_BEGIN");
        mode.init().await.unwrap();
        println!("STARTUP_END");
        if request["importFailure"].is_string() {
            callbacks.factory.store(0, Ordering::SeqCst);
            callbacks.before_switch.store(0, Ordering::SeqCst);
            drive_fixture_import(&mode, &terminal, &request, &factory_failure, callbacks).await;
            return;
        }
        let render = |container: &mut dyn Component| container.render(120).into_iter().map(|line| line.units().to_vec()).collect::<Vec<_>>();
        let mut event_frames = Vec::new();
        if let Some(case) = request["eventCase"].as_str().map(str::to_owned) {
            let replay = case.starts_with("replay-");
            let messages = if replay { build_display_replay_messages(&case) } else { Vec::new() };
            let events = if replay || case.starts_with("editor-") { Vec::new() } else { build_display_fixture_events(&case) };
            if replay {
                request["replayMessages"] = serde_json::to_value(&messages).unwrap();
                for message in messages { mode.session().session_manager().append_message(message).unwrap(); }
                mode.rebuild_chat_from_messages();
                event_frames.push(capture_event_display_frame(&mode, &terminal));
            }
            request["events"] = serde_json::to_value(&events).unwrap();
            for event in events {
                mode.handle_event(event).await;
                event_frames.push(capture_event_display_frame(&mode, &terminal));
            }
            event_frames.extend(drive_editor_display_fixture(&mode,&terminal,&case,&mut request).await);
        }
        let mut output = serde_json::json!({
            "header":render(&mut *mode.header_container.borrow_mut()),"resources":render(&mut *mode.loaded_resources_container.borrow_mut()),"chat":render(&mut *mode.chat_container.borrow_mut()),
            "count":mode.footer_data_provider.get_available_provider_count(),"titles":terminal.borrow().titles.iter().map(|title|title.units().to_vec()).collect::<Vec<_>>(),"console":[],
            "skills":loader.get_skills().skills.iter().map(|skill|skill.name.clone()).collect::<Vec<_>>()
        });
        if request["eventCase"].is_string() { output["eventFrames"] = serde_json::json!(event_frames); }
        if request["watchChanges"].as_bool().unwrap() {
            mode.ui.flush_pending().unwrap();
            terminal.borrow_mut().writes.clear();
            let colors: Vec<_> = crate::modes::interactive::theme::REQUIRED_COLORS.iter().map(|name|((*name).into(),crate::modes::interactive::theme::ColorValue::Index(0.0))).collect();
            crate::modes::interactive::theme::set_theme_instance(Arc::new(Theme::new(&colors,&colors,crate::modes::interactive::theme::ColorMode::Color256,None,None).unwrap()));
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            let theme_repaint = !terminal.borrow().writes.is_empty();
            let editor = mode.editor().borrow_mut().render(120).into_iter().map(|line|line.units().to_vec()).collect::<Vec<_>>();
            terminal.borrow_mut().writes.clear();
            std::fs::write(Path::new(request["cwd"].as_str().unwrap()).join(".git/HEAD"), "ref: refs/heads/after-startup\n").unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while !terminal.borrow().output().contains("after-startup") && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
                mode.handle_ui_requests().await;
                mode.ui.flush_pending().unwrap();
            }
            output["changes"] = serde_json::json!({"themeRepaint":theme_repaint,"editor":editor,"branchRepaint":terminal.borrow().output().contains("after-startup")});
        }
        println!("STARTUP_RESULT {}", serde_json::json!({"request":request,"output":output}));
        mode.stop().unwrap();
    }).await;
}

fn startup_fixture_factory(request: &serde_json::Value, callbacks: Arc<ImportCallbackCounts>) -> crate::core::extensions::ExtensionFactory {
    use crate::core::extensions::types::{
        HandlerHandle, ResourcesDiscoverEvent, ResourcesDiscoverResult, SessionBeforeSwitchEvent,
        SessionBeforeSwitchResult,
    };
    let path = JsString::from(request["skillPath"].as_str().unwrap());
    let importing = request["importFailure"].is_string();
    let cancel_switch = request["importFailure"].as_str() == Some("hook-cancel");
    let cancel_retry = request["importFailure"].as_str() == Some("cwd-retry-cancel");
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let path = path.clone();
        let handler: HandlerHandle<ResourcesDiscoverEvent, ResourcesDiscoverResult> = Arc::new(
            move |_, _| -> BoxFuture<'static, Result<Option<ResourcesDiscoverResult>, HandlerError>> {
                let path = path.clone();
                Box::pin(async move {
                    Ok(Some(ResourcesDiscoverResult {
                        skill_paths: Some(vec![path]),
                        prompt_paths: None,
                        theme_paths: None,
                    }))
                })
            },
        );
        api.on_resources_discover(handler).unwrap();
        if importing {
            let callbacks = callbacks.clone();
            let handler: HandlerHandle<SessionBeforeSwitchEvent, SessionBeforeSwitchResult> = Arc::new(
                move |_, _| -> BoxFuture<'static, Result<Option<SessionBeforeSwitchResult>, HandlerError>> {
                    let attempt = callbacks.before_switch.fetch_add(1, Ordering::SeqCst);
                    let cancel = cancel_switch || (cancel_retry && attempt == 1);
                    Box::pin(async move { Ok(cancel.then_some(SessionBeforeSwitchResult { cancel: Some(true) })) })
                },
            );
            api.on_session_before_switch(handler).unwrap();
        }
        Box::pin(async { Ok(()) })
    });
    factory
}
