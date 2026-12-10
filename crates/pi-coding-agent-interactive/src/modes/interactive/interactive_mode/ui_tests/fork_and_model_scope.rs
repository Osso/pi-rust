use super::*;

#[tokio::test(flavor = "current_thread")]
async fn fork_selector_forks_from_the_selected_user_message() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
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

            terminal.borrow_mut().send_input("/fork");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Fork from Message")
            })
            .await;

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Forked to new session")
            })
            .await;
            assert!(output.contains("Forked to new session"));
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "hi");
            assert!(mode.session().messages().is_empty());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn fork_selector_keeps_focus_while_before_fork_is_pending() {
    use crate::core::extensions::types::SessionBeforeForkResult;
    use crate::core::extensions::{
        ExtensionFactory, LoadExtensionsResult, create_extension_runtime, load_extension_from_factory,
    };

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let handler_entered = Arc::clone(&entered);
    let handler_release = Arc::clone(&release);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let entered = Arc::clone(&handler_entered);
        let release = Arc::clone(&handler_release);
        let registered = api.on_session_before_fork(move |_, _| {
            let entered = Arc::clone(&entered);
            let release = Arc::clone(&release);
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                Ok(None)
            }) as BoxFuture<'static, Result<Option<SessionBeforeForkResult>, HandlerError>>
        });
        Box::pin(async move { registered.map_err(HandlerError::new) })
    });
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"/tmp/held-before-fork".into(),
    )
    .await
    .expect("load fork hook");
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    });

    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode_with_loader(loader, None).await;
            let mut events = start(&mode).await;
            terminal.borrow_mut().send_read(b"draft to fork\r");
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("hello from faux")
            })
            .await;
            terminal.borrow_mut().send_read(b"/fork\r");
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Fork from Message")
            })
            .await;

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("session_before_fork must start");
            terminal.borrow_mut().send_input("early draft");
            mode.ui.process_events();
            let draft_while_pending = mode.editor().borrow().get_text().unwrap();
            let slot_while_pending = JsString::join(mode.editor_container.borrow_mut().render(80), "\n");

            release.notify_one();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Forked to new session")
            })
            .await;
            assert_eq!(
                draft_while_pending, "",
                "editor accepted input during session_before_fork"
            );
            assert!(slot_while_pending.contains("Fork from Message"));
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "draft to fork");
            terminal.borrow_mut().send_input("!");
            mode.ui.process_events();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "draft to fork!");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn scoped_models_selector_updates_session_scope_and_persists_selection() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            init_dark_theme();
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            terminal.borrow_mut().send_input("/scoped-models");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Model Configuration")
            })
            .await;
            assert!(output.contains("Model Configuration"));

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let scoped = mode.session().scoped_models();
            assert_eq!(scoped.len(), 1, "first toggle keeps only the selected model");
            assert_eq!(scoped[0].model.id, "faux-1");

            terminal.borrow_mut().send_input("\x13");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Model selection saved to settings")
            })
            .await;
            assert!(output.contains("Model selection saved to settings"));
            let value = settings_file(&mode, agent_dir.path());
            assert_eq!(value.get("enabledModels"), Some(&serde_json::json!(["faux/faux-1"])));

            terminal.borrow_mut().send_input("\u{1b}");
            mode.ui.process_events();
            pump(&mode, &mut events, &terminal, |_| true).await;
            assert!(Rc::ptr_eq(
                mode.editor_container
                    .borrow()
                    .children()
                    .first()
                    .expect("editor mounted"),
                &mode.editor_handle.borrow()
            ));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn scoped_models_selector_preserves_thinking_levels_when_toggling_and_saving() {
    tokio::task::LocalSet::new()
        .run_until(async {
            init_dark_theme();
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            let first_model = mode
                .session()
                .model_registry()
                .find("faux", "faux-1")
                .expect("first model");
            mode.session()
                .set_scoped_models(vec![crate::core::model_resolver::ScopedModel {
                    model: first_model,
                    thinking_level: Some(ThinkingLevel::High),
                }]);

            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            terminal.borrow_mut().send_input("/scoped-models");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Model Configuration")
            })
            .await;
            assert!(output.contains("Model Configuration"));

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            assert!(mode.session().scoped_models().is_empty());

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let scoped = mode.session().scoped_models();
            assert_eq!(scoped.len(), 1);
            assert_eq!(scoped[0].model.id, "faux-1");
            assert_eq!(scoped[0].thinking_level, Some(ThinkingLevel::High));

            terminal.borrow_mut().send_input("\x13");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Model selection saved to settings")
            })
            .await;
            assert!(output.contains("Model selection saved to settings"));
            assert_eq!(
                settings_file(&mode, agent_dir.path()).get("enabledModels"),
                Some(&serde_json::json!(["faux/faux-1:high"])),
            );

            terminal.borrow_mut().send_input("\u{1b}");
            mode.ui.process_events();
            pump(&mode, &mut events, &terminal, |_| true).await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn settings_selector_updates_session_auto_compact_and_thinking_level() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            assert!(mode.session().auto_compaction_enabled());
            open_settings(&mode, &mut events, &terminal).await;

            activate_setting(&mode, &terminal, "Auto-compact");
            pump(&mode, &mut events, &terminal, |_| true).await;
            assert!(!mode.session().auto_compaction_enabled());

            let before = mode.session().thinking_level();
            activate_setting(&mode, &terminal, "Thinking level");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\x1b[B");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            pump(&mode, &mut events, &terminal, |_| true).await;
            assert_ne!(mode.session().thinking_level(), before);
        })
        .await;
}
