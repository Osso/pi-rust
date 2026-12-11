#[tokio::test(flavor = "current_thread")]
#[ignore = "invoked by help/notices/telemetry process parents"]
async fn help_notices_child() {
    tokio::task::LocalSet::new().run_until(async {
        let case = std::env::var("PI_HELP_CASE").unwrap();
        let root = std::env::var("PI_PACKAGE_DIR").unwrap();
        let settings = help_settings(&case);
        let runtime = crate::core::extensions::create_extension_runtime();
        let extensions = if case.starts_with("hotkeys") { vec![help_hotkeys_extension(&case, &root, runtime.clone()).await] } else { Vec::new() };
        let loader = Arc::new(StaticResourceLoader { extensions: Some(crate::core::extensions::types::LoadExtensionsResult { extensions, errors: Vec::new(), runtime }), ..Default::default() });
        let (mode, _terminal, _faux, _temp) = build_mode_with_extra_providers(loader, None,
            SettingsManager::in_memory(settings.as_object().unwrap().clone(), SettingsManagerCreateOptions::default()),
            Vec::new(), serde_json::Map::new(), false, TestModeSetup { cwd: Some(root.clone()), ..Default::default() },
        ).await;
        if case == "resumed" { mode.session().agent().set_messages(vec![AgentMessage::User(pi_ai::types::UserMessage { role: Default::default(), content: pi_ai::types::UserContent::Text("Resumed".into()), input_source: None, provider_native: None, timestamp: 0.0 })]); }
        install_color256_index_theme();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let signals = Arc::new(Mutex::new(Vec::new()));
        *mode.http_fetch.borrow_mut() = Some(Arc::new(HelpRecordingFetch { requests: requests.clone(), signals: signals.clone(), fail: case == "telemetry-failure" }));
        if case == "telemetry-timeout" { tokio::time::pause(); }
        let markdown = help_notice_markdown(&case);
        *mode.changelog_markdown.borrow_mut() = if case == "changelog-refresh" { Some("Cached startup excerpt".into()) } else { markdown.clone() };
        let existing = case == "notice-full";
        if existing { mode.chat_container.borrow_mut().add_child(component(Text::new("Existing chat", 0, 0))); }
        let shortcuts = mode.session().extension_runner().get_shortcuts(&mode.keybindings.get_effective_config()).into_iter().map(|(key,shortcut)| pi_js_compat::js_json!({"key":key,"description":shortcut.description,"extensionPath":shortcut.extension_path})).collect::<Vec<_>>();
        let request = pi_js_compat::js_json!({"case":case,"root":root,"settings":settings,"markdown":markdown,"resumed":case == "resumed","existing":existing,"offline":std::env::var("PI_OFFLINE").ok(),"telemetry":std::env::var("PI_TELEMETRY").unwrap(),"colors":crate::modes::interactive::theme::REQUIRED_COLORS,"shortcuts":shortcuts});
        let mut frames = Vec::new();
        let display = run_help_case(&mode, &case, &root, &mut frames);
        for _ in 0..3 { tokio::task::yield_now().await; }
        frames.push(help_frames(&mode));
        let requests = requests.lock().unwrap().iter().map(|request: &HttpRequest| pi_js_compat::js_json!({"url":request.url,"method":request.method,"headers":request.headers})).collect::<Vec<_>>();
        let timeout = if case == "telemetry-timeout" { Some(help_timeout_abort_probe(&signals).await) } else { None };
        let output = pi_js_compat::js_json!({"frames":frames,"markdown":display,"seen":mode.settings(|settings| settings.get_last_changelog_version().cloned()),"requests":requests,"shown":mode.startup_notices_shown.get(),"timeout":timeout});
        println!("HELP_RESULT {}", pi_js_compat::js_json::stringify_lossless(&pi_js_compat::js_json!({"request":request,"output":output})));
        mode.stop().unwrap();
    }).await;
}

fn help_settings(case: &str) -> JsValue {
    let mut settings = pi_js_compat::js_json!({"collapseChangelog":case == "notice-collapse" || case == "notice-fallback","codeBlockIndent":"  "});
    let last_version = match case {
        "empty-version" => Some(""),
        "upgraded" | "resumed" => Some("1.0.0"),
        "current" => Some("9.8.7"),
        _ => None,
    };
    if let Some(version) = last_version {
        settings
            .as_object_mut()
            .unwrap()
            .insert("lastChangelogVersion".into(), JsValue::String(version.into()));
    }
    if case == "hotkeys-indent" {
        settings
            .as_object_mut()
            .unwrap()
            .insert("markdown".into(), pi_js_compat::js_json!({"codeBlockIndent":"    "}));
    }
    settings
}

async fn help_hotkeys_extension(
    case: &str,
    root: &str,
    runtime: crate::core::extensions::ExtensionRuntime,
) -> crate::core::extensions::types::Extension {
    let indent_probe = case == "hotkeys-indent";
    let pipe_probe = case == "hotkeys-pipe";
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        for (key, description) in [
            ("alt+shift+q", Some("説明".into())),
            ("alt+shift+w", None),
            ("alt+shift+e", Some("".into())),
        ] {
            api.register_shortcut(key.into(), description, Arc::new(|_| Box::pin(async { Ok(()) })))
                .unwrap();
        }
        if pipe_probe {
            api.register_shortcut(
                "alt+shift+t".into(),
                Some("Left | right".into()),
                Arc::new(|_| Box::pin(async { Ok(()) })),
            )
            .unwrap();
        }
        if indent_probe {
            api.register_shortcut(
                "alt+shift+r".into(),
                Some("Indentation probe\n\n```text\nindent check\n```\n".into()),
                Arc::new(|_| Box::pin(async { Ok(()) })),
            )
            .unwrap();
        }
        Box::pin(async { Ok(()) })
    });
    let bus: Arc<dyn crate::core::event_bus::EventBus> = Arc::new(crate::core::event_bus::EventBusController::new());
    crate::core::extensions::load_extension_from_factory(
        factory,
        &root.into(),
        bus,
        runtime,
        &"/fixture/hotkeys.rs".into(),
    )
    .await
    .unwrap()
}

fn install_color256_index_theme() {
    let colors: Vec<_> = crate::modes::interactive::theme::REQUIRED_COLORS
        .iter()
        .map(|name| ((*name).into(), crate::modes::interactive::theme::ColorValue::Index(0.0)))
        .collect();
    crate::modes::interactive::theme::set_theme_instance(Arc::new(
        Theme::new(
            &colors,
            &colors,
            crate::modes::interactive::theme::ColorMode::Color256,
            None,
            None,
        )
        .unwrap(),
    ));
}

fn help_notice_markdown(case: &str) -> Option<JsString> {
    match case {
        "notice-empty" => Some(JsString::default()),
        "notice-fallback" => Some("No version header\n- Fallback".into()),
        value if value.starts_with("notice") => Some("  ## [9.8.7]\n- Notice\n\n```txt\ncode\n```\n  ".into()),
        _ => None,
    }
}

/// Runs the help/changelog/notice/telemetry action under test and returns the displayed changelog.
fn run_help_case(
    mode: &InteractiveMode,
    case: &str,
    root: &str,
    frames: &mut Vec<Vec<Vec<Vec<u16>>>>,
) -> Option<JsString> {
    if case.starts_with("hotkeys") {
        mode.handle_hotkeys_command();
        None
    } else if case == "changelog-refresh" {
        mode.handle_changelog_command().unwrap();
        frames.push(help_frames(mode));
        std::fs::write(
            Path::new(root).join("CHANGELOG.md"),
            "## [9.8.8]\n- Changed guide [New doc](docs/new.md#section)\n",
        )
        .unwrap();
        mode.handle_changelog_command().unwrap();
        None
    } else if case.starts_with("changelog") {
        mode.handle_changelog_command().unwrap();
        None
    } else if case.starts_with("notice") {
        mode.show_startup_notices_if_needed();
        frames.push(help_frames(mode));
        mode.show_startup_notices_if_needed();
        None
    } else if case.starts_with("telemetry") {
        mode.report_install_telemetry(&"9.8.7+build".into());
        None
    } else {
        mode.get_changelog_for_display().unwrap()
    }
}

/// Reports whether the telemetry fetch signal was aborted initially, just before, and after its 5 s deadline.
async fn help_timeout_abort_probe(signals: &Mutex<Vec<Option<pi_js_compat::abort::AbortSignal>>>) -> [bool; 3] {
    let signal = signals.lock().unwrap()[0].clone().expect("fetch abort signal");
    let initially_aborted = signal.aborted();
    tokio::time::advance(Duration::from_millis(4999)).await;
    tokio::task::yield_now().await;
    let early_abort = signal.aborted();
    // Tokio's millisecond timer wheel can deliver at the next tick.
    tokio::time::advance(Duration::from_millis(2)).await;
    tokio::task::yield_now().await;
    [initially_aborted, early_abort, signal.aborted()]
}

fn help_frames(mode: &InteractiveMode) -> Vec<Vec<Vec<u16>>> {
    [25, 120]
        .into_iter()
        .map(|width| {
            mode.chat_container
                .borrow_mut()
                .render(width)
                .into_iter()
                .map(|line| line.units().to_vec())
                .collect()
        })
        .collect()
}
struct HelpRecordingFetch {
    requests: Arc<Mutex<Vec<HttpRequest>>>,
    signals: Arc<Mutex<Vec<Option<pi_js_compat::abort::AbortSignal>>>>,
    fail: bool,
}
impl Fetch for HelpRecordingFetch {
    fn fetch(
        &self,
        request: HttpRequest,
        signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> pi_ai::request::BoxFuture<'_, Result<pi_ai::request::HttpResponse, CallbackError>> {
        self.requests.lock().unwrap().push(request);
        self.signals.lock().unwrap().push(signal);
        Box::pin(async move {
            if self.fail {
                Err(CallbackError::new("fixture network rejection"))
            } else {
                Ok(pi_ai::request::HttpResponse {
                    status: 200,
                    status_text: "OK".into(),
                    headers: Vec::new(),
                    body: Box::new(EmptyBody),
                })
            }
        })
    }
}
