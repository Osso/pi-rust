#[tokio::test(flavor = "current_thread")]
#[ignore = "invoked by export/copy/share process-boundary parents"]
async fn transfer_command_child() {
    tokio::task::LocalSet::new().run_until(async {
        let case = std::env::var("PI_TRANSFER_CASE").unwrap();
        let cwd = std::env::var("PI_TRANSFER_ROOT").unwrap();
        let root = Path::new(&cwd);
        let (gh, tmp) = write_transfer_fixture_programs(root, &case);
        let (mode, terminal, faux, _temp) = build_mode_with_extra_providers(
            StaticResourceLoader::new(), None,
            SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
            Vec::new(), serde_json::Map::new(), case != "export-memory", TestModeSetup { cwd: Some(cwd.clone()), ..Default::default() },
        ).await;
        seed_transfer_session(&mode, &case, root, &cwd);
        install_transfer_theme(root);
        mode.chat_container.borrow_mut().clear();
        let focus_changes = Rc::new(RefCell::new(Vec::new()));
        if case.starts_with("share") {
            *mode.editor_handle.borrow_mut() = component(ShareFocusProbe { changes: focus_changes.clone(), focused: false });
        }
        mode.restore_editor();
        mode.ui.start().unwrap();
        focus_changes.borrow_mut().clear();
        let export_path = root.join(if case == "export-jsonl" { "exported branch.jsonl" } else { "exported branch.JSONL" });
        let loader_frame = Rc::new(RefCell::new(Vec::<Vec<u16>>::new()));
        let gh_program = js_path(&gh);
        let before_export = crate::utils::iso_time::now_iso_string();
        if case.starts_with("export") {
            mode.handle_export_command(js_format!("/export '{}' ignored", export_path.to_str().unwrap())).await;
        } else if case.starts_with("copy") {
            mode.handle_copy_command().await;
            if case == "copy-text" {
                wait_for_transfer_clipboard(root).await;
            }
        } else if case == "share-cancel" {
            let drive = async {
                wait_for_transfer_gh(root).await;
                *loader_frame.borrow_mut() = mode.editor_container.borrow_mut().render(120).into_iter().map(|line| line.units().to_vec()).collect();
                terminal.borrow_mut().send_input("\u{1b}");
                mode.ui.process_events();
            };
            tokio::join!(mode.handle_share_command_with_program(&gh_program), drive);
        } else {
            mode.handle_share_command_with_program(&gh_program).await;
        }
        let artifact = (case == "export-jsonl").then(|| std::fs::read_to_string(&export_path).unwrap());
        let clock = artifact.as_ref().and_then(|text| text.lines().next()).and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok()).and_then(|header| header["timestamp"].as_str().map(str::to_owned));
        let html = matches!(case.as_str(), "export-jsonl" | "export-html") && std::fs::read_to_string(&export_path).unwrap().trim_start().to_ascii_lowercase().starts_with("<!doctype html>");
        let output = serde_json::json!({
            "chat": mode.chat_container.borrow_mut().render(120).into_iter().map(|line| line.units().to_vec()).collect::<Vec<_>>(),
            "loaderFrame": *loader_frame.borrow(),
            "editorFocusChanges": *focus_changes.borrow(),
            "editorFocused": mode.ui.get_focused_component().is_some_and(|focus| Rc::ptr_eq(&focus, &mode.editor_handle.borrow())),
            "temporaryExists": tmp.read_dir().unwrap().any(|entry| {
                entry.unwrap().file_name().to_string_lossy().starts_with("pi-share-")
            }), "terminated": root.join("terminated").exists(),
            "clipboard": std::fs::read(root.join("clipboard")).unwrap_or_default(), "artifact": artifact, "html": html,
            "clock": clock, "beforeExport": before_export, "afterExport": crate::utils::iso_time::now_iso_string(), "cwd": cwd,
        });
        let request = serde_json::json!({"cwd":cwd,"case":case,"sessionPath":mode.session().session_file(),"model":faux.get_model(None).unwrap(),"exportPath":export_path,"clock":clock});
        println!("TRANSFER_RESULT {}", serde_json::json!({"request":request,"output":output}));
        mode.stop().unwrap();
    }).await;
}

fn seed_transfer_session(mode: &InteractiveMode, case: &str, root: &Path, cwd: &str) {
    let session = mode.session();
    let mut manager = session.session_manager();
    if case == "export-jsonl" {
        let source = root.join("source.jsonl");
        let header = format!(
            r#"{{"type":"session","version":3,"id":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa","timestamp":"2020-01-01T00:00:00.000Z","cwd":{}}}"#,
            serde_json::json!(cwd)
        );
        std::fs::write(&source, format!("{header}\n{}\n{}\n{}\n",
            r#"{"type":"message","id":"abcdef01","parentId":null,"timestamp":"2020-01-01T00:00:01.000Z","message":{"role":"user","content":"Transfer fixture 日本 \ud800","timestamp":0}}"#,
            r#"{"type":"message","id":"abcdef02","parentId":"abcdef01","timestamp":"2020-01-01T00:00:02.000Z","message":{"role":"user","content":"Inactive branch","timestamp":1}}"#,
            r#"{"type":"message","id":"abcdef03","parentId":"abcdef01","timestamp":"2020-01-01T00:00:03.000Z","message":{"role":"user","content":"Active branch","timestamp":2}}"#,
        )).unwrap();
        manager.set_session_file(&js_path(&source)).unwrap();
    } else if case != "copy-none" {
        manager
            .append_message(pi_agent_core::agent::types::AgentMessage::User(
                pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::default(),
                    content: pi_ai::types::UserContent::Text(
                        JsString::from("Transfer fixture 日本 ") + JsString::from_utf16(vec![0xd800]),
                    ),
                    timestamp: 0.0,
                    input_source: None,
                    provider_native: None,
                },
            ))
            .unwrap();
    }
    if case == "copy-text" || case == "copy-error" {
        let text = if case == "copy-error" {
            "x".repeat(80_000)
        } else {
            "  clipboard text  ".to_owned()
        };
        manager
            .append_message(pi_agent_core::agent::types::AgentMessage::Assistant(Box::new(
                faux_assistant_message(
                    faux_text(text),
                    pi_ai::providers::faux::FauxAssistantMessageOptions::default(),
                ),
            )))
            .unwrap();
    }
    manager.persist_for_recovery().unwrap();
    let (context, identities) = manager.build_session_context_with_identities();
    session
        .agent()
        .set_messages_with_identities(context.messages, identities)
        .unwrap();
}

fn install_transfer_theme(root: &Path) {
    let colors: serde_json::Map<_, _> = crate::modes::interactive::theme::REQUIRED_COLORS
        .iter()
        .map(|name| ((*name).to_owned(), serde_json::json!(0)))
        .collect();
    let theme_path = root.join("transfer-theme.json");
    std::fs::write(
        &theme_path,
        serde_json::json!({"name":"transfer-fixture","colors":colors}).to_string(),
    )
    .unwrap();
    let theme = crate::modes::interactive::theme::load_theme_from_path(
        &js_path(&theme_path),
        Some(crate::modes::interactive::theme::ColorMode::Color256),
    )
    .unwrap();
    crate::modes::interactive::theme::set_registered_themes(vec![Arc::new(theme)]).unwrap();
    crate::modes::interactive::theme::init_theme(Some(&"transfer-fixture".into()), false).unwrap();
}

fn write_transfer_fixture_programs(root: &Path, case: &str) -> (PathBuf, PathBuf) {
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let tmp = root.join("tmp");
    std::fs::create_dir(&tmp).unwrap();
    let gh = bin.join("gh");
    let script = match case {
        "share-auth" => "#!/bin/sh\nexit 1\n".to_owned(),
        "share-error" => {
            "#!/bin/sh\nif [ \"$1\" = auth ]; then exit 0; fi\nprintf '  denied  \\n' >&2\nexit 1\n".to_owned()
        }
        "share-cancel" => format!(
            "#!/bin/sh\nif [ \"$1\" = auth ]; then exit 0; fi\ntrap 'printf terminated > {:?}; exit 0' TERM\nprintf ready > {:?}\nwhile :; do :; done\n",
            root.join("terminated"),
            root.join("ready")
        ),
        _ => "#!/bin/sh\nif [ \"$1\" = auth ]; then exit 0; fi\nprintf 'https://gist.github.com/fixture/abc123\\n'\n"
            .to_owned(),
    };
    if case != "share-missing" {
        write_transfer_program(&gh, &script);
    }
    write_transfer_program(
        &bin.join("which"),
        if case == "copy-error" {
            "#!/bin/sh\nexit 1\n"
        } else {
            "#!/bin/sh\ntest \"$1\" = wl-copy\n"
        },
    );
    let clipboard_script = if case == "copy-error" {
        "#!/bin/sh\nexit 1\n".to_owned()
    } else {
        format!(
            "#!/usr/bin/python3\nimport pathlib, sys\npathlib.Path({:?}).write_bytes(sys.stdin.buffer.read())\n",
            root.join("clipboard").to_str().unwrap()
        )
    };
    write_transfer_program(&bin.join("wl-copy"), &clipboard_script);
    (gh, tmp)
}

async fn wait_for_transfer_clipboard(root: &Path) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while std::fs::read(root.join("clipboard")).ok().as_deref() != Some(b"clipboard text") {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("fake clipboard received text");
}

async fn wait_for_transfer_gh(root: &Path) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !root.join("ready").exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("fake gh ready");
}

fn write_transfer_program(path: &Path, source: &str) {
    crate::shared_executable_script::write_executable_script(path, source);
}

// Capture focus transitions even if the command restores focus within one poll.
struct ShareFocusProbe {
    changes: Rc<RefCell<Vec<bool>>>,
    focused: bool,
}

impl Component for ShareFocusProbe {
    fn render(&mut self, _: usize) -> Vec<JsString> {
        vec!["private share editor".into()]
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn pi_tui::tui::Focusable> {
        Some(self)
    }
}

impl pi_tui::tui::Focusable for ShareFocusProbe {
    fn focused(&self) -> bool {
        self.focused
    }

    fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.changes.borrow_mut().push(focused);
    }
}
