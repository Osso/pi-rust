#[tokio::test(flavor = "current_thread")]
#[ignore = "invoked by name/inventory command parents"]
async fn display_commands_child() {
    tokio::task::LocalSet::new().run_until(async {
        let case = std::env::var("PI_DISPLAY_CASE").unwrap();
        let cwd = std::env::var("PI_DISPLAY_ROOT").unwrap();
        let extension_runtime = crate::core::extensions::create_extension_runtime();
        let event_bus: Arc<dyn crate::core::event_bus::EventBus> = Arc::new(crate::core::event_bus::EventBusController::new());
        let mut extensions = Vec::new();
        if case == "inventories" {
            for path in ["/fixture/日本/zebra.rs", "<first-party:inventory>"] {
                let factory: crate::core::extensions::ExtensionFactory = Arc::new(|_| Box::pin(async { Ok(()) }));
                extensions.push(crate::core::extensions::load_extension_from_factory(factory, &cwd.clone().into(), event_bus.clone(), extension_runtime.clone(), &path.into()).await.unwrap());
            }
        }
        let loader = Arc::new(StaticResourceLoader { extensions: Some(crate::core::extensions::types::LoadExtensionsResult { extensions, errors: Vec::new(), runtime: extension_runtime }), ..Default::default() });
        let (mode, terminal, _faux, _temp) = build_mode_with_extra_providers(loader, None,
            SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
            Vec::new(), serde_json::Map::new(), true, TestModeSetup { cwd: Some(cwd.clone()), ..Default::default() },
        ).await;
        mode.session().session_manager().persist_for_recovery().unwrap();
        let colors: Vec<_> = crate::modes::interactive::theme::REQUIRED_COLORS.iter().map(|name| ((*name).into(), crate::modes::interactive::theme::ColorValue::Index(0.0))).collect();
        crate::modes::interactive::theme::set_theme_instance(Arc::new(Theme::new(&colors, &colors, crate::modes::interactive::theme::ColorMode::Color256, None, None).unwrap()));
        let events = Arc::new(Mutex::new(Vec::<JsValue>::new()));
        let observed = events.clone();
        let subscription = mode.session().subscribe(Arc::new(move |event| {
            if let AgentSessionEvent::SessionInfoChanged(event) = event { observed.lock().unwrap().push(event.name.clone().map(JsValue::String).unwrap_or(JsValue::Null)); }
        }));
        if case == "name-failure" {
            let snapshots = display_name_failures(&mode, &events, &cwd).await;
            println!("DISPLAY_RESULT {}", pi_js_compat::js_json::stringify_lossless(&pi_js_compat::js_json!({"snapshots":snapshots})));
            mode.session().unsubscribe(subscription);
            mode.stop().unwrap();
            return;
        }
        let tools = pi_js_compat::js_json::to_value(&mode.session().get_all_tools()).unwrap();
        let extension_values = mode.session().resource_loader().get_extensions().extensions.iter().map(|extension| {
            let extension = extension.read();
            pi_js_compat::js_json!({"path":extension.path,"sourceInfo":extension.source_info,"commands":extension.commands.len(),"tools":extension.tools.len(),"handlers":extension.handlers.len()})
        }).collect::<Vec<_>>();
        let commands: Vec<(&str, &str)> = if case == "names" {
            vec![("name", ""), ("name", "  First 日本  "), ("name", ""), ("name", "one\n two"), ("name", "two\0parts"), ("unname", ""), ("name", ""), ("unname", "")]
        } else { vec![("tools", ""), ("tools", ""), ("extensions", ""), ("extensions", "")] };
        let mut steps = Vec::new();
        let mut snapshots = Vec::new();
        for (index, (command, args)) in commands.iter().enumerate() {
            if case == "inventories" && index == 1 { mode.session().set_active_tools_by_name(&[]).unwrap(); }
            steps.push(pi_js_compat::js_json!({"command":command,"args":args,"active":mode.session().get_active_tool_names()}));
            assert!(mode.handle_slash_command(&(*command).into(), &(*args).into()).await.unwrap());
            let session = mode.session();
            let manager = session.session_manager();
            let mut reopened = SessionManager::open(manager.get_session_file().unwrap(), None, None).unwrap();
            reopened.set_metadata_control_db_path(manager.get_metadata_control_db_path(), Default::default()).unwrap();
            let frames = [25,120].into_iter().map(|width| mode.chat_container.borrow_mut().render(width).into_iter().map(|line| line.units().to_vec()).collect::<Vec<_>>()).collect::<Vec<_>>();
            snapshots.push(pi_js_compat::js_json!({
                "frames":frames,
                "name":manager.get_session_name(),"persistedName":reopened.get_session_name(),"events":events.lock().unwrap().clone(),
                "titles":terminal.borrow().titles.iter().map(|title| title.units().to_vec()).collect::<Vec<_>>()
            }));
        }
        let session = mode.session();
        let manager = session.session_manager();
        let request = pi_js_compat::js_json!({"sessionPath":manager.get_session_file(),"controlDb":manager.get_metadata_control_db_path(),"colors":crate::modes::interactive::theme::REQUIRED_COLORS,"tools":tools,"extensions":extension_values,"steps":steps});
        println!("DISPLAY_RESULT {}", pi_js_compat::js_json::stringify_lossless(&pi_js_compat::js_json!({"request":request,"snapshots":snapshots})));
        drop(manager);
        session.unsubscribe(subscription);
        mode.stop().unwrap();
    }).await;
}

async fn display_name_failures(mode: &InteractiveMode, events: &Mutex<Vec<JsValue>>, cwd: &str) -> Vec<JsValue> {
    mode.handle_slash_command(&"name".into(), &"Before failure".into())
        .await
        .unwrap();
    let invalid_db = Path::new(cwd).join("directory-not-database");
    std::fs::create_dir(&invalid_db).unwrap();
    let session = mode.session();
    session.session_manager()
        .set_metadata_control_db_path(Some(&js_path(&invalid_db)), Default::default())
        .unwrap_err();
    let mut snapshots = Vec::new();
    for (command, args) in [("name", "After failure"), ("unname", "")] {
        let before = mode.chat_container.borrow_mut().render(120);
        let error = mode.handle_slash_command(&command.into(), &args.into()).await.unwrap_err();
        let after = mode.chat_container.borrow_mut().render(120);
        snapshots.push(pi_js_compat::js_json!({
            "error":error.message,
            "name":session.session_manager().get_session_name(),
            "events":events.lock().unwrap().clone(),
            "beforeFrame":before,
            "afterFrame":after
        }));
    }
    snapshots
}
