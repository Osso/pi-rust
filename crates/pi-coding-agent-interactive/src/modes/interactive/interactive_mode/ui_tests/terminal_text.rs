use super::*;

/// A stored session name with ESC and BEL must not reach the terminal as a control sequence:
/// the title, footer, `/name` and `/session` show each control character as a space.
#[tokio::test(flavor = "current_thread")]
async fn status_warning_and_error_lines_drop_terminal_sequences() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            mode.show_status("job\u{1b}]2;S\u{7} done\u{9b}2J");
            mode.show_warning("w\u{1b}[2Jarn");
            mode.show_error("bad\u{7}\r\u{1b}]0;E\u{7} body\nnext");
            let chat = JsString::join(mode.chat_container.borrow_mut().render(100), "\n");
            for sequence in ["\u{1b}]2;", "\u{1b}]0;", "\u{1b}[2J", "\u{9b}", "\u{7}", "\r"] {
                assert!(!chat.contains(sequence), "{sequence:?}: {chat:?}");
            }
            let plain = pi_tui::utils::strip_terminal_sequences(chat);
            for visible in ["job done", "Warning: warn", "Error: bad body", "next"] {
                assert!(plain.contains(visible), "{visible}: {plain:?}");
            }
            // The C1 CSI sequence is removed whole, parameters included.
            assert!(!plain.contains("2J"), "{plain:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn tool_waiting_message_blanks_control_characters_in_the_tool_name() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let message = mode.get_tool_waiting_message("x\u{1b}]2;Y\u{7}z", None, false);
            assert_eq!(message, "Waiting for tool: x ]2;Y z...");
        })
        .await;
}

#[test]
fn terminal_title_blanks_control_characters_in_the_directory_name() {
    let app = &crate::config::package_config().app_title;
    let cwd = JsString::from("/work/repo\u{7}\u{1b}]2;X");
    assert_eq!(
        super::super::view_status::terminal_title(None, &cwd),
        js_format!("{} - repo  ]2;X", app)
    );
    let name = JsString::from("n\u{1b}");
    assert_eq!(
        super::super::view_status::terminal_title(Some(&name), &cwd),
        js_format!("{} - n  - repo  ]2;X", app)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn session_name_control_characters_are_blanked_on_screen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let name = JsString::from("evil\u{1b}]2;PWNED\u{7}tail");
            mode.handle_name_command(&name).unwrap();
            mode.update_terminal_title();
            let title = terminal.borrow().titles.last().cloned().unwrap();
            assert!(title.contains("evil ]2;PWNED tail"), "{title:?}");

            mode.handle_name_command(&JsString::default()).unwrap();
            let chat = JsString::join(mode.chat_container.borrow_mut().render(100), "\n");
            let info = format_session_info(&mode.session().get_session_stats(), Some(&name));
            let footer = JsString::join(mode.footer.borrow_mut().render(200), "\n");
            for screen in [chat, info, footer] {
                assert!(screen.contains("evil ]2;PWNED tail"), "{screen:?}");
                assert!(!screen.contains("\u{1b}]2;"), "{screen:?}");
            }
        })
        .await;
}

#[test]
fn session_info_displays_grouped_fractional_tokens_with_js_rounding() {
    use crate::core::agent_session::{SessionStats, SessionTokenStats};
    crate::modes::interactive::theme::init_theme(None, false).unwrap();
    let stats = SessionStats {
        session_file: None,
        session_id: "probe".into(),
        user_messages: 1,
        assistant_messages: 2,
        tool_calls: 0,
        tool_results: 0,
        total_messages: 3,
        tokens: SessionTokenStats {
            input: 1234.5675,
            output: -0.0001,
            cache_read: 1000.5,
            cache_write: 2.0005,
            total: 2237.068,
        },
        cost: 0.0,
        context_usage: None,
    };
    let actual = pi_tui::utils::strip_terminal_sequences(format_session_info(&stats, None));
    assert!(actual.contains("Input: 1,234.568\n"), "{actual:?}");
    assert!(actual.contains("Output: -0\n"), "{actual:?}");
    assert!(actual.contains("Cache Read: 1,000.5\n"), "{actual:?}");
    assert!(actual.contains("Cache Write: 2.001\n"), "{actual:?}");
    assert!(actual.contains("Total: 2,237.068\n"), "{actual:?}");
}

#[cfg(unix)]
#[test]
fn interactive_temp_consumers_use_changed_tmpdir() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pi-coding-agent/tests/fixtures/tmpdir_consumers.py"
    ));
    for operation in ["powershell", "image", "share", "editor"] {
        let sandbox = tempfile::tempdir().unwrap();
        let before = sandbox.path().join("before");
        let after = sandbox.path().join("after-😀");
        let bin = sandbox.path().join("bin");
        for path in [&before, &after, &bin] {
            std::fs::create_dir(path).unwrap();
        }
        for program in ["wl-paste", "xclip", "wslpath", "gh", "editor"] {
            let target = bin.join(program);
            std::fs::copy(fixture, &target).unwrap();
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let path = std::env::join_paths(
            std::iter::once(bin.clone()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "modes::interactive::interactive_mode::ui_tests::terminal_text::interactive_temp_consumers_child",
                "--ignored",
            ])
            .env("PI_TMPDIR_PROBE_OPERATION", operation)
            .env("PI_TMPDIR_PROBE_AFTER", &after)
            .env("PI_TMPDIR_PROBE_BIN", &bin)
            .env("PI_TMPDIR_PROBE_REPORT", sandbox.path().join("report.json"))
            .env("TMPDIR", &before)
            .env_remove("TMP")
            .env_remove("TEMP")
            .env("PATH", path)
            .env("WAYLAND_DISPLAY", "fixture")
            .env_remove("WSL_DISTRO_NAME")
            .output()
            .unwrap();
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{operation}: {}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
#[ignore = "child process probe"]
async fn interactive_temp_consumers_child() {
    let operation = std::env::var("PI_TMPDIR_PROBE_OPERATION").unwrap();
    let after = PathBuf::from(std::env::var_os("PI_TMPDIR_PROBE_AFTER").unwrap());
    let report = PathBuf::from(std::env::var_os("PI_TMPDIR_PROBE_REPORT").unwrap());
    let bin = PathBuf::from(std::env::var_os("PI_TMPDIR_PROBE_BIN").unwrap());
    if operation == "powershell" {
        pi_js_compat::process_env::set("WSL_DISTRO_NAME", "fixture");
        set_interactive_test_tmpdir(&after);
        let environment = crate::utils::clipboard_image::ClipboardEnvironment::from_process();
        let result = crate::utils::clipboard_image::read_clipboard_image(&environment, None).unwrap();
        assert!(result.is_none());
        let observed = read_tmpdir_consumer_report(&report);
        let staged = PathBuf::from(observed["path"].as_str().unwrap());
        assert_eq!(staged.parent(), Some(after.as_path()));
        assert!(!staged.exists());
        return;
    }
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = if operation == "share" {
                build_mode_with_persisted_session().await
            } else {
                build_mode().await
            };
            let _events = start(&mode).await;
            set_interactive_test_tmpdir(&after);
            if operation == "image" {
                mode.handle_clipboard_paste();
                let text = mode.editor().borrow().get_text().unwrap();
                let path = PathBuf::from(encode_node_utf8(&text));
                assert_eq!(path.parent(), Some(after.as_path()));
                assert_eq!(std::fs::read(&path).unwrap(), b"clipboard-image-bytes");
                mode.stop().unwrap();
                assert!(!path.exists());
            } else if operation == "editor" {
                mode.editor().borrow_mut().set_text(&"before edit".into()).unwrap();
                pi_js_compat::process_env::set("VISUAL", bin.join("editor").to_str().unwrap());
                mode.handle_open_external_editor().await.unwrap();
                let observed = read_tmpdir_consumer_report(&report);
                assert_eq!(observed["content"], "before edit");
                let path = PathBuf::from(observed["path"].as_str().unwrap());
                assert_eq!(path.parent(), Some(after.as_path()));
                assert!(!path.exists());
                assert_eq!(mode.editor().borrow().get_text().unwrap(), "after edit");
                mode.stop().unwrap();
            } else {
                mode.session()
                    .session_manager()
                    .append_message(AgentMessage::User(pi_ai::types::UserMessage {
                        role: pi_ai::types::UserRole::Tag,
                        content: pi_ai::types::UserContent::Text("share fixture".into()),
                        input_source: None,
                        provider_native: None,
                        timestamp: 0.0,
                    }))
                    .unwrap();
                mode.session()
                    .session_manager()
                    .append_message(AgentMessage::Assistant(Box::new(AssistantMessage::empty(
                        "faux", "faux", "faux-1", 1.0,
                    ))))
                    .unwrap();
                mode.handle_share_command_with_program(&JsString::from(bin.join("gh").to_str().unwrap()))
                    .await;
                let observed = read_tmpdir_consumer_report(&report);
                assert_eq!(observed["exists"], true);
                let path = PathBuf::from(observed["path"].as_str().unwrap());
                let directory = path.parent().unwrap();
                assert_eq!(directory.parent(), Some(after.as_path()));
                assert!(
                    directory
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("pi-share-")
                );
                assert!(!directory.exists());
                mode.stop().unwrap();
            }
        })
        .await;
}

#[cfg(unix)]
fn set_interactive_test_tmpdir(after: &Path) {
    pi_js_compat::process_env::set("TMPDIR", "");
    pi_js_compat::process_env::set("TMP", after.to_str().unwrap());
}

#[cfg(unix)]
fn read_tmpdir_consumer_report(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn loaded_resource_paths_shorten_only_home_descendants() {
    let home = pi_js_compat::node_os::homedir().expect("home directory");
    let in_home = js_format!("{}/.pi/AGENTS.md", home);
    assert_eq!(format_display_path(&home).unwrap(), "~");
    assert_eq!(format_display_path(&in_home).unwrap(), "~/.pi/AGENTS.md");

    let sibling = js_format!("{}-work/AGENTS.md", home);
    let sibling_cwd = js_format!("{}-work/project", home);
    assert_eq!(format_display_path(&sibling).unwrap(), sibling);
    assert_eq!(format_context_path(&sibling, &sibling_cwd).unwrap(), sibling);
}

#[cfg(unix)]
#[test]
fn loaded_resource_context_path_preserves_deleted_cwd_error() {
    const CHILD: &str = "PI_TEST_CONTEXT_PATH_DELETED_CWD";
    if std::env::var_os(CHILD).is_some() {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        dir.close().unwrap();
        let expected = pi_js_compat::process_cwd::cwd().unwrap_err();
        let error = format_context_path(&"/repo/AGENTS.md".into(), &"/repo".into()).unwrap_err();
        assert_eq!(error.value(), expected.value());

        let path = JsString::from("node_modules/pkg/extensions/index.ts");
        let mut source_info = crate::core::source_info::SourceInfo {
            path: path.clone(),
            source: "npm:pkg".into(),
            scope: crate::core::source_info::SourceScope::Project,
            origin: crate::core::source_info::SourceOrigin::TopLevel,
            base_dir: Some(path.clone()),
        };
        let error = get_short_path(&path, Some(&source_info)).unwrap_err();
        assert_eq!(error.value(), expected.value());

        source_info.source = "local".into();
        assert_eq!(get_short_path(&path, Some(&source_info)).unwrap(), path);
        return;
    }
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("loaded_resource_context_path_preserves_deleted_cwd_error")
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{result:?}"
    );
}
