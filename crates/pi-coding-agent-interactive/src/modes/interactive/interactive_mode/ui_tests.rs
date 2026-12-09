mod scripted_registry {
    use crate as pi_coding_agent;
    include!(concat!(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
        "/tests/support/scripted_registry.rs"
    ));
}
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use pi_agent_core::agent::{Agent, AgentInitialState, AgentOptions};
use pi_agent_core::harness::types::ThinkingLevel;
use pi_ai::providers::faux::{
    FauxModelDefinition, RegisterFauxProviderOptions, faux_assistant_message, faux_provider, faux_text,
};
use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{Context, Model};
use pi_tui::terminal::{Terminal, TerminalEvent, TerminalRawModeError};

use super::*;
use crate::core::agent_session::{AgentSession, AgentSessionConfig};
use crate::core::agent_session_runtime::{
    AgentSessionRuntimeDiagnostic, CreateAgentSessionRuntimeOptions, CreateAgentSessionRuntimeResult,
    create_agent_session_runtime,
};
use crate::core::agent_session_services::AgentSessionServices;
use crate::core::auth_storage::AuthStorage;
use crate::core::extensions::InputEventResult;
use crate::core::model_registry::ModelRegistry;
use crate::core::resource_loader::StaticResourceLoader;
use crate::core::session_manager::SessionManager;
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};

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
        super::view_status::terminal_title(None, &cwd),
        js_format!("{} - repo  ]2;X", app)
    );
    let name = JsString::from("n\u{1b}");
    assert_eq!(
        super::view_status::terminal_title(Some(&name), &cwd),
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
                "modes::interactive::interactive_mode::ui_tests::interactive_temp_consumers_child",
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

type TerminalLifecycleObserver = Rc<dyn Fn(&'static str) -> Result<(), CallbackError>>;

pub(super) struct CaptureTerminal {
    rows: usize,
    columns: usize,
    writes: Vec<JsString>,
    titles: Vec<JsString>,
    events: Vec<TerminalEvent>,
    progress: Vec<bool>,
    start_error: Option<TerminalRawModeError>,
    lifecycle_observer: Option<TerminalLifecycleObserver>,
}

impl CaptureTerminal {
    pub(super) fn send_input(&mut self, data: &str) {
        self.events.push(TerminalEvent::Input(JsString::from(data.to_owned())));
    }

    fn send_read(&mut self, bytes: &[u8]) {
        use pi_tui::stdin_buffer::{StdinBuffer, StdinBufferEvent};

        let mut buffer = StdinBuffer::new();
        self.events
            .extend(buffer.process_bytes(bytes).into_iter().map(|event| match event {
                StdinBufferEvent::Data(sequence) => TerminalEvent::Input(sequence),
                StdinBufferEvent::Paste(_) => panic!("expected key input"),
            }));
        assert!(buffer.buffer().is_empty(), "expected complete key sequences");
    }

    pub(super) fn output(&self) -> JsString {
        pi_tui::utils::strip_terminal_sequences(JsString::join(&self.writes, ""))
    }
}

impl Terminal for CaptureTerminal {
    fn start(&mut self) -> Result<(), CallbackError> {
        if let Some(observer) = &self.lifecycle_observer {
            observer("start")?;
        }
        match &self.start_error {
            Some(error) => Err(error.clone().into()),
            None => Ok(()),
        }
    }
    fn stop(&mut self) -> Result<(), CallbackError> {
        if let Some(observer) = &self.lifecycle_observer {
            observer("stop")?;
        }
        Ok(())
    }
    fn drain_input(&mut self, _max_ms: u64, _idle_ms: u64) {}
    fn write(&mut self, data: &JsString) {
        self.writes.push(data.clone());
    }
    fn columns(&self) -> usize {
        self.columns
    }
    fn rows(&self) -> usize {
        self.rows
    }
    fn kitty_protocol_active(&self) -> bool {
        false
    }
    fn move_by(&mut self, _lines: isize) {}
    fn hide_cursor(&mut self) {}
    fn show_cursor(&mut self) {}
    fn clear_line(&mut self) {}
    fn clear_from_cursor(&mut self) {}
    fn clear_screen(&mut self) {}
    fn set_title(&mut self, title: &JsString) {
        self.titles.push(title.clone());
    }
    fn set_progress(&mut self, active: bool) {
        self.progress.push(active);
    }
    fn poll_events(&mut self) -> Vec<TerminalEvent> {
        std::mem::take(&mut self.events)
    }
}

fn completed_fixture_response(text: &str) -> pi_ai::providers::faux::FauxResponseStep {
    faux_assistant_message(
        vec![
            faux_text(text),
            pi_ai::providers::faux::faux_tool_call(
                "end_turn",
                pi_js_compat::js_json::JsObject::from_iter([("reason".into(), JsValue::String(text.into()))]),
                Some(format!("end-{text}")),
            ),
        ],
        Default::default(),
    )
    .into()
}

#[tokio::test(flavor = "current_thread")]
async fn fixture_streams_keep_their_responses_across_other_registry_refreshes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (first, _first_terminal, first_faux, _first_temp) = build_mode().await;
            let (second, _second_terminal, second_faux, _second_temp) = build_mode().await;
            first_faux.set_responses(vec![completed_fixture_response("first session")]);
            second_faux.set_responses(vec![completed_fixture_response("second session")]);
            second.session().model_registry().refresh().unwrap();
            first
                .session()
                .prompt("first request", PromptOptions::default())
                .await
                .unwrap();
            assert_eq!(
                first.session().get_last_assistant_text(),
                Some("first session".into()),
                "messages: {:?}",
                first.session().messages()
            );
            first.session().model_registry().refresh().unwrap();
            second
                .session()
                .prompt("second request", PromptOptions::default())
                .await
                .unwrap();
            assert_eq!(
                second.session().get_last_assistant_text(),
                Some("second session".into())
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn clipboard_temp_file_waits_for_agent_settlement_after_steered_submission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, temp) = build_mode().await;
            let mut events = start(&mode).await;
            let file = temp.path().join("pi-clipboard-image.png");
            std::fs::write(&file, "data").expect("clipboard file");
            mode.clipboard_temp_files.borrow_mut().track(js_path(&file));

            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let observed_file = Arc::new(Mutex::new(None));
            let response_entered = Arc::clone(&entered);
            let response_release = Arc::clone(&release);
            let file_seen_by_model = file.clone();
            let model_file_state = Arc::clone(&observed_file);
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let entered = Arc::clone(&response_entered);
                    let release = Arc::clone(&response_release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Working", Default::default()))
                    })
                })),
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let file = file_seen_by_model.clone();
                    let observed_file = Arc::clone(&model_file_state);
                    Box::pin(async move {
                        *observed_file.lock().expect("file-state lock") = Some(file.exists());
                        Ok(faux_assistant_message("Described", Default::default()))
                    })
                })),
            ]);

            let session = mode.session();
            let initial =
                tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("initial response should start");

            let steer = js_format!("describe {}", js_path(&file));
            let submit_mode = Rc::clone(&mode);
            let submit_text = steer.clone();
            let submission = tokio::task::spawn_local(async move {
                submit_mode.submit_main_loop_input(&submit_text).await;
            });
            pump(&mode, &mut events, &terminal, |_| submission.is_finished()).await;
            submission.await.expect("interactive submission task");
            assert!(file.exists(), "the queued prompt still needs the clipboard file");

            release.notify_one();
            pump(&mode, &mut events, &terminal, |_| !file.exists()).await;
            tokio::time::timeout(Duration::from_secs(5), initial)
                .await
                .expect("agent run should settle")
                .expect("prompt task")
                .expect("prompt result");

            assert_eq!(*observed_file.lock().expect("file-state lock"), Some(true));
            assert!(!file.exists(), "settlement should remove the referenced file");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_submit_cleans_clipboard_file_after_agent_settlement() {
    assert_streaming_submission_cleans_clipboard_file(false).await;
}

/// Alt+Enter follow-ups perform the same cleanup of referenced files.
#[tokio::test(flavor = "current_thread")]
async fn streaming_follow_up_cleans_clipboard_file_after_agent_settlement() {
    assert_streaming_submission_cleans_clipboard_file(true).await;
}

async fn assert_streaming_submission_cleans_clipboard_file(follow_up: bool) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, temp) = build_mode().await;
            let mut events = start(&mode).await;
            let file = temp.path().join("pi-clipboard-image.png");
            std::fs::write(&file, "data").expect("clipboard file");
            mode.clipboard_temp_files.borrow_mut().track(js_path(&file));

            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let observed_file = Arc::new(Mutex::new(None));
            let first_entered = Arc::clone(&entered);
            let first_release = Arc::clone(&release);
            let file_seen_by_model = file.clone();
            let model_file_state = Arc::clone(&observed_file);
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let entered = Arc::clone(&first_entered);
                    let release = Arc::clone(&first_release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Working", Default::default()))
                    })
                })),
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let file = file_seen_by_model.clone();
                    let observed_file = Arc::clone(&model_file_state);
                    Box::pin(async move {
                        *observed_file.lock().expect("file-state lock") = Some(file.exists());
                        Ok(faux_assistant_message("Described", Default::default()))
                    })
                })),
            ]);

            let session = mode.session();
            let initial =
                tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("initial response should start");

            let prompt = js_format!("describe {}", js_path(&file));
            let submit_mode = Rc::clone(&mode);
            let submit_text = prompt.clone();
            let submission = tokio::task::spawn_local(async move {
                if follow_up {
                    submit_mode.editor().borrow_mut().set_text(&submit_text).unwrap();
                    submit_mode.handle_follow_up().await
                } else {
                    submit_mode.submit(submit_text).await
                }
            });
            pump(&mode, &mut events, &terminal, |_| submission.is_finished()).await;
            submission.await.expect("streaming submission task").unwrap();
            assert!(file.exists(), "the queued prompt still needs the clipboard file");

            release.notify_one();
            pump(&mode, &mut events, &terminal, |_| !file.exists()).await;
            tokio::time::timeout(Duration::from_secs(5), initial)
                .await
                .expect("agent run should settle")
                .expect("prompt task")
                .expect("prompt result");

            assert_eq!(*observed_file.lock().expect("file-state lock"), Some(true));
            assert!(!file.exists(), "settlement should remove the referenced file");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn clipboard_temp_file_is_removed_after_successful_idle_submission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, temp) = build_mode().await;
            let mut events = start(&mode).await;
            let file = temp.path().join("pi-clipboard-image.png");
            std::fs::write(&file, "data").expect("clipboard file");
            mode.clipboard_temp_files.borrow_mut().track(js_path(&file));
            faux.set_responses(vec![faux_assistant_message("Described", Default::default()).into()]);

            let prompt = js_format!("describe {}", js_path(&file));
            let submit_mode = Rc::clone(&mode);
            let submit_text = prompt.clone();
            let submission = tokio::task::spawn_local(async move {
                submit_mode.submit_main_loop_input(&submit_text).await;
            });
            pump(&mode, &mut events, &terminal, |_| submission.is_finished()).await;
            submission.await.expect("interactive submission task");

            assert!(!file.exists(), "a successful idle submission should clean the file");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn restoring_queued_messages_keeps_collapsed_paste_content() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let pasted = (1..=20)
                .map(|line| format!("line {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            mode.editor()
                .borrow_mut()
                .handle_input(&js_format!("\x1b[200~{}\x1b[201~", pasted));
            assert_ne!(
                mode.editor().borrow().get_text().unwrap(),
                pasted.as_str(),
                "paste is collapsed"
            );
            mode.compaction_queued_messages
                .borrow_mut()
                .push(CompactionQueuedMessage {
                    text: "queued".into(),
                    mode: "followUp",
                });

            assert_eq!(mode.restore_queued_messages_to_editor(false).unwrap(), 1);

            assert_eq!(
                mode.editor().borrow().get_expanded_text().unwrap(),
                js_format!("queued\n\n{}", pasted)
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn queued_message_refresh_keeps_pending_bash_output_visible() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let bash = component(pi_tui::Text::new("pending bash output", 0, 0));
            mode.pending_messages_container.borrow_mut().add_child(Rc::clone(&bash));
            mode.pending_bash_components.borrow_mut().push(bash);
            mode.compaction_queued_messages
                .borrow_mut()
                .push(CompactionQueuedMessage {
                    text: "queued".into(),
                    mode: "followUp",
                });

            mode.update_pending_messages_display();

            let rendered = JsString::join(mode.pending_messages_container.borrow_mut().render(80), "\n");
            let rendered = encode_node_utf8(&pi_tui::utils::strip_terminal_sequences(&rendered));
            assert!(rendered.contains("pending bash output"), "{rendered}");
            assert!(rendered.contains("queued"), "{rendered}");
        })
        .await;
}

/// The `/cd` status is `Changed working directory to <session working directory>`.
#[tokio::test(flavor = "current_thread")]
async fn cd_reports_the_changed_working_directory_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, temp) = build_mode().await;
            let target = temp.path().join("cd-target");
            std::fs::create_dir(&target).unwrap();
            let target = js_path(&target);
            let task = tokio::task::spawn_local({
                let mode = mode.clone();
                async move { mode.handle_cd_command("/cd cd-target/".into()).await }
            });
            tokio::time::timeout(Duration::from_secs(5), async {
                while !task.is_finished() {
                    mode.handle_ui_requests().await;
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("cd drains");
            task.await.unwrap();
            assert_eq!(mode.cwd(), target);
            let chat = encode_node_utf8(&chat_text(&mode));
            assert!(
                chat.contains(&format!("Changed working directory to {}", encode_node_utf8(&target))),
                "{chat}"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cd_rejects_empty_and_extra_arguments_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let cwd = mode.cwd();
            for text in [r#"/cd """#, "/cd one two"] {
                mode.handle_cd_command(text.into()).await;
                assert_eq!(mode.cwd(), cwd, "{text} must not relocate");
            }
            let chat = encode_node_utf8(&chat_text(&mode));
            assert_eq!(chat.matches("Usage: /cd <path>").count(), 2, "{chat}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn mode_disposal_cleans_clipboard_files_and_unsubscribes_pending_settlement() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, temp) = build_mode().await;
            let mut events = start(&mode).await;
            let referenced = temp.path().join("pi-clipboard-image.png");
            let unreferenced = temp.path().join("unreferenced.png");
            std::fs::write(&referenced, "data").expect("referenced clipboard file");
            std::fs::write(&unreferenced, "data").expect("unreferenced clipboard file");
            mode.clipboard_temp_files.borrow_mut().track(js_path(&referenced));
            mode.clipboard_temp_files.borrow_mut().track(js_path(&unreferenced));

            // Steering aborts the blocked first stream before any block starts, so every scripted
            // response waits until after disposal; otherwise the run can settle before `stop()`.
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Semaphore::new(0));
            let gated = |text: &'static str| {
                let entered = Arc::clone(&entered);
                let release = Arc::clone(&release);
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let entered = Arc::clone(&entered);
                    let release = Arc::clone(&release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.acquire().await.expect("release gate").forget();
                        Ok(faux_assistant_message(text, Default::default()))
                    })
                }))
            };
            faux.set_responses(vec![gated("Working"), gated("Described")]);

            let session = mode.session();
            let initial =
                tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("initial response should start");
            let steer = js_format!("describe {}", js_path(&referenced));
            let submit_mode = Rc::clone(&mode);
            let submit_text = steer.clone();
            let submission = tokio::task::spawn_local(async move {
                submit_mode.submit_main_loop_input(&submit_text).await;
            });
            pump(&mode, &mut events, &terminal, |_| submission.is_finished()).await;
            submission.await.expect("interactive submission task");
            assert!(
                referenced.exists(),
                "the queued prompt should keep its file before disposal"
            );

            mode.stop().unwrap();
            assert!(!referenced.exists());
            assert!(!unreferenced.exists(), "disposal should clean every tracked file");

            release.add_permits(2);
            tokio::time::timeout(Duration::from_secs(5), initial)
                .await
                .expect("agent run should settle")
                .expect("prompt task")
                .expect("prompt result");
            let queued_cleanup = mode.ui_requests.borrow_mut().as_mut().is_some_and(|receiver| {
                let mut queued = false;
                while let Ok(request) = receiver.try_recv() {
                    queued |= matches!(request, UiRequest::ClipboardTempFilesSettled(_));
                }
                queued
            });
            assert!(!queued_cleanup, "settlement must not call back into a disposed mode");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn hidden_coordination_queue_keeps_user_input_and_delivery_intact() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_hide_coordination_messages(true));
            let gate = Arc::new(tokio::sync::Notify::new());
            let entered = Arc::new(tokio::sync::Notify::new());
            let stream_gate = Arc::clone(&gate);
            let stream_entered = Arc::clone(&entered);
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let gate = Arc::clone(&stream_gate);
                    let entered = Arc::clone(&stream_entered);
                    Box::pin(async move {
                        entered.notify_one();
                        gate.notified().await;
                        Ok(pi_ai::providers::faux::faux_assistant_message(
                            "done",
                            Default::default(),
                        ))
                    })
                })),
                pi_ai::providers::faux::faux_assistant_message("queued", Default::default()).into(),
            ]);
            let session = mode.session();
            let task = tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            entered.notified().await;
            let envelope = JsString::from("From:\n- agent: peer\n\nMessage:\nsecret coordination");
            mode.session()
                .prompt(
                    envelope.clone(),
                    PromptOptions {
                        streaming_behavior: Some(StreamingBehavior::FollowUp),
                        source: Some(pi_ai::types::InputSource::Extension),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            mode.session().follow_up("visible user input", Some(&[])).await.unwrap();
            mode.update_pending_messages_display();
            let output = pi_tui::utils::strip_terminal_sequences(JsString::join(
                mode.pending_messages_container.borrow_mut().render(100),
                "\n",
            ));
            assert!(!output.contains("secret coordination"), "{output:?}");
            assert!(output.contains("visible user input"), "{output:?}");
            assert_eq!(
                mode.session().get_follow_up_messages(),
                vec![envelope.clone(), "visible user input".into()]
            );
            mode.compaction_queued_messages
                .borrow_mut()
                .push(CompactionQueuedMessage {
                    text: envelope.clone(),
                    mode: "steer",
                });
            let (steering, follow_up) = mode.get_all_queued_messages(true);
            let texts = |messages: Vec<crate::core::agent_session::QueuedMessagePreview>| {
                messages.into_iter().map(|message| message.text).collect::<Vec<_>>()
            };
            assert_eq!(
                texts(steering),
                vec![envelope.clone()],
                "compaction input is not filtered"
            );
            assert_eq!(texts(follow_up), vec![JsString::from("visible user input")]);
            assert_eq!(mode.get_all_queued_messages(false).1.len(), 2);
            mode.settings_mut(|settings| settings.set_hide_coordination_messages(false));
            assert_eq!(mode.get_all_queued_messages(true).1.len(), 2);
            gate.notify_one();
            task.await.unwrap().unwrap();
        })
        .await;
}

/// A follow-up typed in the editor is previewed as typed, even when its text looks like an agent
/// envelope; only extension-delivered follow-ups name a sender.
#[tokio::test(flavor = "current_thread")]
async fn local_follow_up_preview_never_takes_a_sender_from_its_text() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, faux, _temp) = build_mode().await;
            let gate = Arc::new(tokio::sync::Notify::new());
            let entered = Arc::new(tokio::sync::Notify::new());
            let stream_gate = Arc::clone(&gate);
            let stream_entered = Arc::clone(&entered);
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let gate = Arc::clone(&stream_gate);
                    let entered = Arc::clone(&stream_entered);
                    Box::pin(async move {
                        entered.notify_one();
                        gate.notified().await;
                        Ok(pi_ai::providers::faux::faux_assistant_message(
                            "done",
                            Default::default(),
                        ))
                    })
                })),
                pi_ai::providers::faux::faux_assistant_message("first", Default::default()).into(),
                pi_ai::providers::faux::faux_assistant_message("second", Default::default()).into(),
            ]);
            let session = mode.session();
            let task = tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            entered.notified().await;
            mode.submit_streaming_prompt(
                &"- agent: fake-sender\nMessage:\nLOCAL_FOLLOW".into(),
                StreamingBehavior::FollowUp,
            )
            .await
            .unwrap();
            mode.session()
                .prompt(
                    "- agent: helper\nMessage:\nPlease check the build",
                    PromptOptions {
                        streaming_behavior: Some(StreamingBehavior::FollowUp),
                        source: Some(pi_ai::types::InputSource::Extension),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            mode.update_pending_messages_display();
            let output = encode_node_utf8(&pi_tui::utils::strip_terminal_sequences(JsString::join(
                mode.pending_messages_container.borrow_mut().render(100),
                "\n",
            )));
            assert!(output.contains("Follow-up: - agent: fake-sender"), "{output}");
            assert!(!output.contains("Follow-up from fake-sender"), "{output}");
            assert!(
                output.contains("Follow-up from helper: Please check the build"),
                "{output}"
            );
            gate.notify_one();
            task.await.unwrap().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn coordination_transcript_hides_and_restores_existing_components() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_hide_coordination_messages(true));
            let message: AgentMessage = pi_js_compat::js_json::from_value(&pi_js_compat::js_json!({
                "role":"user", "content":"From:\n- agent: peer\n\nMessage:\ncoordination body",
                "inputSource":"extension", "timestamp":0,
            }))
            .unwrap();
            mode.add_message_to_chat(&message, false);
            assert!(mode.chat_container.borrow_mut().render(100).is_empty());
            let children = mode.chat_container.borrow().children().to_vec();
            mode.settings_mut(|settings| settings.set_hide_coordination_messages(false));
            let frame = JsString::join(mode.chat_container.borrow_mut().render(100), "\n");
            assert!(frame.contains("coordination body"), "{frame:?}");
            assert_eq!(children.len(), mode.chat_container.borrow().children().len());
            assert!(Rc::ptr_eq(&children[0], &mode.chat_container.borrow().children()[0]));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn coordination_question_reply_is_visible_and_compacted_when_hidden() {
    let local = tokio::task::LocalSet::new();
    local
            .run_until(async {
                let (mode, _terminal, _faux, _temp) = build_mode().await;
                mode.settings_mut(|settings| settings.set_hide_coordination_messages(true));
                let message: AgentMessage = pi_js_compat::js_json::from_value(&pi_js_compat::js_json!({
                    "role":"user",
                    "content":"From:\n- session: abc\n- agent: main\n\nMessage:\nUser answered questions (request request-123):\n- Preferred model? → Kimi",
                    "inputSource":"extension",
                    "timestamp":0,
                }))
                .unwrap();

                mode.add_message_to_chat(&message, false);
                let frame = JsString::join(mode.chat_container.borrow_mut().render(100), "\n");
                assert!(frame.contains("User answered questions:"), "{frame:?}");
                assert!(frame.contains("Preferred model? → Kimi"), "{frame:?}");
                assert!(!frame.contains("From:"), "{frame:?}");
                assert!(!frame.contains("request-123"), "{frame:?}");
            })
            .await;
}

#[tokio::test(flavor = "current_thread")]
async fn periodic_coordination_message_shows_only_the_audit_tag() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_hide_coordination_messages(false));
            let message: AgentMessage = pi_js_compat::js_json::from_value(&pi_js_compat::js_json!({
                "role":"user",
                "content":"From:\n- agent: main\n\nMessage:\n[periodic-checks: complete]\nFull audit report follows",
                "inputSource":"extension",
                "timestamp":0,
            }))
            .unwrap();

            mode.add_message_to_chat(&message, false);
            let frame = JsString::join(mode.chat_container.borrow_mut().render(100), "\n");
            assert!(frame.contains("[periodic-checks: complete]"), "{frame:?}");
            assert!(!frame.contains("Full audit report follows"), "{frame:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_dialog_restores_previous_editor_children_and_focus() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let previous = component(Text::new("previous panel", 0, 0));
            let focus = component(pi_tui::Input::new(Default::default()));
            *mode.editor_container.borrow_mut() =
                Container::with_children(vec![Rc::clone(&previous), Rc::clone(&focus)]);
            mode.ui.set_focus(Some(Rc::clone(&focus)));
            let (respond, receiver) = tokio::sync::oneshot::channel();
            mode.handle_ui_request(UiRequest::Input {
                title: "nested input".into(),
                placeholder: None,
                timeout: None,
                secret: false,
                signal: None,
                respond,
            })
            .await;
            mode.ui
                .get_focused_component()
                .unwrap()
                .borrow_mut()
                .handle_input(&JsString::from("\u{1b}"));
            assert_eq!(receiver.await.unwrap(), None);
            let children = mode.editor_container.borrow().children().to_vec();
            assert_eq!(children.len(), 2);
            assert!(Rc::ptr_eq(&children[0], &previous));
            assert!(Rc::ptr_eq(&children[1], &focus));
            assert!(Rc::ptr_eq(&mode.ui.get_focused_component().unwrap(), &focus));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn resume_selector_rename_of_the_active_session_updates_the_live_session_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (built, _terminal, _faux, temp) = build_mode_with_persisted_session().await;
            let control_db = js_path(&temp.path().join("selector-control.sqlite"));
            let terminal: Rc<RefCell<dyn Terminal>> = Rc::new(RefCell::new(CaptureTerminal {
                rows: 24,
                columns: 80,
                writes: Vec::new(),
                titles: Vec::new(),
                events: Vec::new(),
                progress: Vec::new(),
                start_error: None,
                lifecycle_observer: None,
            }));
            let mode = InteractiveMode::new(
                built.runtime.clone(),
                InteractiveModeOptions {
                    control_db_path: Some(control_db),
                    ..Default::default()
                },
                Some(terminal),
            )
            .unwrap();
            let active = mode.session().session_manager().get_session_file().cloned().unwrap();
            mode.rename_session_from_selector(&active, Some(&JsString::from("after")))
                .unwrap();
            assert_eq!(
                mode.session().session_manager().get_session_name(),
                Some(JsString::from("after"))
            );
            mode.rename_session_from_selector(&active, Some(&JsString::from("")))
                .unwrap();
            assert_eq!(mode.session().session_manager().get_session_name(), None);
        })
        .await;
}

include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_transfer_commands.rs"
));
include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_display_commands.rs"
));
include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_help_notices.rs"
));
include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_event_display.rs"
));
include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_audit_native.rs"
));
include!(concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"),
    "/tests/support/interactive_startup.rs"
));

#[tokio::test]
async fn worker_relocation_rebinds_interactive_session_on_ui_owner() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, temp) = build_mode().await;
            let target = temp.path().join("relocated");
            std::fs::create_dir(&target).unwrap();
            let target = js_path(&target);
            let outgoing = mode.session();
            let runner = outgoing.extension_runner();
            runner
                .create_context()
                .relocate_after_tool_result("worker-call", &target)
                .unwrap()
                .unwrap();
            let worker = std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(async move {
                        runner.deliver_tool_result_relocation("worker-call").await.unwrap();
                        runner.activate_tool_result_relocation().await.unwrap();
                    });
            });
            tokio::time::timeout(Duration::from_secs(5), async {
                while !worker.is_finished() {
                    mode.handle_ui_requests().await;
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("UI drain keeps worker lifecycle moving");
            worker.join().unwrap();
            assert_eq!(
                mode.session().cwd(),
                &target,
                "runtime hook must replace the UI session"
            );
            assert!(
                mode.session().extension_runner().has_ui(),
                "replacement must bind UI extensions before activation resolves"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn agent_log_preview_replaces_invalid_utf8() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (_mode, _terminal, _faux, temp) = build_mode().await;
            let path = temp.path().join("agent.log");
            std::fs::write(&path, b"before\xe2\x82after\xff end").unwrap();
            assert_eq!(
                InteractiveMode::read_agent_log_preview(&path.to_str().unwrap().into()),
                JsString::from("before\u{fffd}after\u{fffd} end")
            );
        })
        .await;
}

pub(super) async fn build_mode() -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    build_mode_with_loader(
        StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
        None,
    )
    .await
}

async fn build_mode_with_loader(
    loader: Arc<dyn crate::core::resource_loader::ResourceLoader>,
    initial_active_tool_names: Option<Vec<String>>,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    build_mode_with_settings(
        loader,
        initial_active_tool_names,
        SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
    )
    .await
}

async fn build_mode_with_settings(
    loader: Arc<dyn crate::core::resource_loader::ResourceLoader>,
    initial_active_tool_names: Option<Vec<String>>,
    settings: SettingsManager,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    build_mode_with_extra_providers(
        loader,
        initial_active_tool_names,
        settings,
        Vec::new(),
        serde_json::Map::new(),
        false,
        TestModeSetup::default(),
    )
    .await
}

pub(super) async fn build_mode_with_persisted_session() -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    build_mode_with_extra_providers(
        StaticResourceLoader::new(),
        None,
        SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
        Vec::new(),
        serde_json::Map::new(),
        true,
        TestModeSetup::default(),
    )
    .await
}

type RuntimeRequestObserver = Arc<dyn Fn(&CreateAgentSessionRuntimeOptions) + Send + Sync>;

#[derive(Default)]
struct TestModeSetup {
    interactive_options: InteractiveModeOptions,
    runtime_request_observer: Option<RuntimeRequestObserver>,
    multi_agent_store: Option<Arc<MultiAgentStore>>,
    multi_agent_runtime_handles: Option<crate::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles>,
    steer_multi_agent: Option<SteerMultiAgent>,
    cancel_multi_agent: Option<CancelMultiAgent>,
    model_registry: Option<ModelRegistry>,
    cwd: Option<String>,
    runtime_factory_failure: Option<Arc<Mutex<Option<CallbackError>>>>,
    runtime_diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
}

fn fixture_faux_provider() -> Arc<pi_ai::providers::faux::FauxProviderHandle> {
    let faux = Arc::new(faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        api: Some("faux".to_owned()),
        models: Some(vec![
            FauxModelDefinition {
                id: "faux-1".to_owned(),
                name: Some("Faux Model".into()),
                reasoning: Some(true),
                input: None,
                cost: None,
                context_window: Some(100_000.0),
                max_tokens: Some(4096.0),
            },
            FauxModelDefinition {
                id: "faux-2".to_owned(),
                name: Some("Faux Second Model".into()),
                reasoning: Some(false),
                input: None,
                cost: None,
                context_window: Some(100_000.0),
                max_tokens: Some(4096.0),
            },
        ]),
        ..Default::default()
    }));
    faux.set_responses(vec![
        faux_assistant_message(
            faux_text("hello from faux"),
            pi_ai::providers::faux::FauxAssistantMessageOptions::default(),
        )
        .into(),
    ]);
    faux
}

fn fixture_agent(faux: &pi_ai::providers::faux::FauxProviderHandle, session_manager: &SessionManager) -> Agent {
    let model = faux.get_model(None).expect("faux model");
    let stream_provider = Arc::clone(&faux.provider);
    let messages = session_manager.build_session_context().messages;
    Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            model: Some(model),
            system_prompt: Some(JsString::default()),
            thinking_level: Some(ThinkingLevel::Off),
            tools: Some(Vec::new()),
            messages: Some(messages),
        }),
        stream_fn: Some(Arc::new(
            move |model: Model, context: Context, options: SimpleStreamOptions| {
                let stream = stream_provider.stream_simple(model, context, options);
                Box::pin(async move { stream.map_err(pi_agent_core::AgentError::from) })
            },
        )),
        ..Default::default()
    })
    .expect("agent")
}

fn fixture_runtime_factory(
    loader: &Arc<dyn crate::core::resource_loader::ResourceLoader>,
    initial_active_tool_names: Option<Vec<String>>,
    settings: SettingsManager,
    model_registry: &ModelRegistry,
    faux: &Arc<pi_ai::providers::faux::FauxProviderHandle>,
    setup: &TestModeSetup,
) -> crate::core::agent_session_runtime::CreateAgentSessionRuntimeFactory {
    let model_registry = model_registry.clone();
    let faux = faux.clone();
    let loader = Arc::clone(loader);
    let settings = Arc::new(Mutex::new(settings));
    let observer = setup.runtime_request_observer.clone();
    let failure = setup.runtime_factory_failure.clone();
    let runtime_diagnostics = setup.runtime_diagnostics.clone();
    Arc::new(move |request: CreateAgentSessionRuntimeOptions| {
        if let Some(observer) = &observer {
            observer(&request);
        }
        let model_registry = model_registry.clone();
        let faux = faux.clone();
        let loader = Arc::clone(&loader);
        let settings = Arc::clone(&settings);
        let initial_active_tool_names = initial_active_tool_names.clone();
        let failure = failure.clone();
        let runtime_diagnostics = runtime_diagnostics.clone();
        Box::pin(async move {
            if let Some(failure) = failure.as_ref().and_then(|failure| failure.lock().unwrap().clone()) {
                return Err(failure);
            }
            let agent = fixture_agent(&faux, &request.session_manager);
            let settings_manager = Arc::clone(&settings);
            let session = AgentSession::new(AgentSessionConfig {
                agent,
                session_manager: Arc::new(Mutex::new(request.session_manager)),
                settings_manager: Arc::clone(&settings_manager),
                cwd: request.cwd.clone(),
                scoped_models: Vec::new(),
                resource_loader: Arc::clone(&loader),
                model_registry: model_registry.clone(),
                initial_active_tool_names,
                allowed_tool_names: None,
                excluded_tool_names: None,
                permission_prompt_tool: None,
                agent_dir: Some(request.agent_dir.clone()),
                control_db_path: Some(js_format!("{}/control.sqlite", request.agent_dir)),
                base_tools: Vec::new(),
                custom_tools: Vec::new(),
                custom_tool_definitions: Vec::new(),
                multi_agent_runtime_role: None,
                multi_agent_execution_capability: None,
                thinking_phase_timeout_ms: None,
                no_supervisor: None,
                supervisor_decision_requester: None,
                multi_agent_store: None,
                multi_agent_agent_id: None,
                multi_agent_parent_session_id: None,
                multi_agent_requires_agent_id: false,
                disable_runtime_coordination_inbound: false,
                on_shared_channel_message_delivered: None,
                extension_runner_ref: None,
                session_start_event: request.session_start_event,
            })
            .map_err(|error| error.to_string())?;
            Ok(CreateAgentSessionRuntimeResult {
                session,
                services: AgentSessionServices {
                    cwd: request.cwd,
                    agent_dir: request.agent_dir,
                    auth_storage: model_registry.auth_storage().clone(),
                    model_registry,
                    settings_manager,
                    resource_loader: loader,
                    diagnostics: runtime_diagnostics.clone(),
                },
                diagnostics: runtime_diagnostics,
                model_fallback_message: None,
            })
        }) as pi_ai::request::BoxFuture<'static, Result<CreateAgentSessionRuntimeResult, CallbackError>>
    }) as crate::core::agent_session_runtime::CreateAgentSessionRuntimeFactory
}

async fn build_mode_with_extra_providers(
    loader: Arc<dyn crate::core::resource_loader::ResourceLoader>,
    initial_active_tool_names: Option<Vec<String>>,
    settings: SettingsManager,
    extra_providers: Vec<Arc<dyn pi_ai::models::Provider>>,
    extra_credentials: serde_json::Map<String, Value>,
    persist_session: bool,
    setup: TestModeSetup,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    init_dark_theme();
    let temp = tempfile::tempdir().expect("temp dir");
    let cwd = setup.cwd.clone().unwrap_or_else(|| temp.path().display().to_string());
    let faux = fixture_faux_provider();
    let mut credentials = extra_credentials;
    credentials.insert(
        "faux".to_owned(),
        serde_json::json!({"type": "api_key", "key": "faux-key"}),
    );
    let model_registry = setup
        .model_registry
        .clone()
        .unwrap_or_else(|| ModelRegistry::in_memory(AuthStorage::in_memory(credentials)).unwrap());
    scripted_registry::register_scripted_provider(&model_registry, Arc::clone(&faux.provider));
    for provider in extra_providers {
        scripted_registry::register_scripted_provider(&model_registry, provider);
    }

    let factory = fixture_runtime_factory(
        &loader,
        initial_active_tool_names,
        settings,
        &model_registry,
        &faux,
        &setup,
    );
    let session_manager = if persist_session {
        let session_dir = Path::new(&cwd).join("sessions").display().to_string();
        SessionManager::create(&JsString::from(&cwd), Some(&JsString::from(&session_dir)), None)
            .expect("persisted session manager")
    } else {
        SessionManager::in_memory(Some(&JsString::from(&cwd)), None).expect("session manager")
    };
    let runtime = create_agent_session_runtime(
        factory,
        &JsString::from(&cwd),
        &JsString::from(&cwd),
        session_manager,
        None,
        None,
    )
    .await
    .expect("runtime");
    let terminal = Rc::new(RefCell::new(CaptureTerminal {
        rows: 24,
        columns: 80,
        writes: Vec::new(),
        titles: Vec::new(),
        events: Vec::new(),
        progress: Vec::new(),
        start_error: None,
        lifecycle_observer: None,
    }));
    let terminal_trait: Rc<RefCell<dyn Terminal>> = terminal.clone();
    let mode = InteractiveMode::new(
        runtime,
        InteractiveModeOptions {
            multi_agent_store: setup.multi_agent_store,
            multi_agent_runtime_handles: setup.multi_agent_runtime_handles,
            steer_multi_agent: setup.steer_multi_agent,
            cancel_multi_agent: setup.cancel_multi_agent,
            ..setup.interactive_options
        },
        Some(terminal_trait),
    )
    .expect("interactive mode");
    (mode, terminal, faux, temp)
}

fn js_path(path: &Path) -> JsString {
    JsString::from(path.to_str().expect("utf-8 test path"))
}

fn init_dark_theme() {
    let theme_dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent")).join("theme");
    let dark = crate::modes::interactive::theme::load_theme_from_path(&js_path(&theme_dir.join("dark.json")), None)
        .expect("dark theme");
    let light = crate::modes::interactive::theme::load_theme_from_path(&js_path(&theme_dir.join("light.json")), None)
        .expect("light theme");
    crate::modes::interactive::theme::set_registered_themes(vec![
        std::sync::Arc::new(dark),
        std::sync::Arc::new(light),
    ])
    .expect("register fixture themes");
    crate::modes::interactive::theme::init_theme(Some(&JsString::from("dark")), false).expect("dark theme");
}

async fn pump(
    mode: &Rc<InteractiveMode>,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent>,
    terminal: &Rc<RefCell<CaptureTerminal>>,
    predicate: impl Fn(&JsString) -> bool,
) -> JsString {
    let mut handled = 0usize;
    for _ in 0..200 {
        mode.ui.process_events();
        mode.ui.flush_pending().unwrap();
        mode.poll_timers();
        mode.poll_child_view_events();
        mode.poll_multi_agent_updates();
        while let Ok(event) = events.try_recv() {
            handled += 1;
            mode.handle_session_event(event);
        }
        mode.handle_ui_requests().await;
        mode.drain_actions().await;
        let _ = poll_fn(|cx| Poll::Ready(mode.poll_editor_submit_callbacks(cx))).await;
        tokio::time::sleep(Duration::from_millis(5)).await;
        let output = terminal.borrow().output();
        if predicate(&output) {
            return output;
        }
    }
    let chat_render = mode
        .chat_container
        .try_borrow_mut()
        .map(|mut chat| JsString::join(chat.render(80), "\n"))
        .unwrap_or_default();
    panic!(
        "timed out; messages={}; streaming={}; actions={}; events={handled:?}; chat={}; assistant={:?}; chat_render={chat_render:?}; output: {:?}",
        mode.session().messages().len(),
        mode.session().is_streaming(),
        mode.actions.borrow().len(),
        mode.chat_container.borrow().children().len(),
        mode.session().get_last_assistant_text(),
        terminal.borrow().output()
    );
}

pub(super) async fn start(mode: &Rc<InteractiveMode>) -> tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent> {
    let events = start_ui(mode).await;
    let consumer = Rc::clone(mode);
    tokio::task::spawn_local(async move { consumer.consume_user_inputs().await });
    events
}

async fn take_test_user_input(mode: &InteractiveMode) -> JsString {
    tokio::time::timeout(Duration::from_secs(5), mode.get_user_input())
        .await
        .expect("editor input is ready for the consumer")
}

fn take_test_user_inputs(mode: &InteractiveMode) -> Vec<JsString> {
    mode.pending_user_inputs.borrow_mut().drain(..).collect()
}

async fn start_ui(mode: &Rc<InteractiveMode>) -> tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent> {
    mode.bind_callbacks();
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    *mode.events.borrow_mut() = Some(sender);
    mode.init().await.expect("init");
    mode.subscribe_to_agent();
    receiver
}

mod reload_fixture {
    use crate::core::extensions::types::LoadExtensionsResult;
    use crate::core::resource_loader::*;
    use pi_ai::request::BoxFuture;
    use pi_js_compat::js_json::JsString;
    use std::sync::Arc;
    use tokio::sync::Notify;

    pub(super) struct HeldReloadLoader {
        pub entered: Notify,
        pub release: Notify,
        error: Option<JsString>,
        inner: StaticResourceLoader,
    }

    impl HeldReloadLoader {
        pub(super) fn new(error: Option<JsString>) -> Arc<Self> {
            Arc::new(Self {
                entered: Notify::new(),
                release: Notify::new(),
                error,
                inner: StaticResourceLoader::default(),
            })
        }
    }

    impl ResourceLoader for HeldReloadLoader {
        fn get_extensions(&self) -> LoadExtensionsResult {
            self.inner.get_extensions()
        }
        fn get_skills(&self) -> LoadedSkills {
            self.inner.get_skills()
        }
        fn get_prompts(&self) -> LoadedPrompts {
            self.inner.get_prompts()
        }
        fn get_themes(&self) -> LoadedThemes {
            self.inner.get_themes()
        }
        fn get_agents_files(&self) -> LoadedAgentsFiles {
            self.inner.get_agents_files()
        }
        fn get_rules_files(&self) -> LoadedRulesFiles {
            self.inner.get_rules_files()
        }
        fn get_rules_content(&self) -> Option<JsString> {
            self.inner.get_rules_content()
        }
        fn get_system_prompt(&self) -> Option<JsString> {
            self.inner.get_system_prompt()
        }
        fn get_append_system_prompt(&self) -> Vec<JsString> {
            self.inner.get_append_system_prompt()
        }
        fn extend_resources(&self, paths: ResourceExtensionPaths) -> Result<(), JsString> {
            self.inner.extend_resources(paths)
        }
        fn reload(&self) -> BoxFuture<'_, Result<(), JsString>> {
            Box::pin(async {
                self.entered.notify_one();
                self.release.notified().await;
                self.error.clone().map_or(Ok(()), Err)
            })
        }
        fn reload_with_options(&self, _: Option<ResolveProjectTrust>) -> BoxFuture<'_, Result<(), JsString>> {
            self.reload()
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn gap_interactive_reload_body_renders_success_and_preserves_raw_failure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let raw_failure = JsString::from_utf16(vec![102, 97, 105, 108, 32, 0xd800]);
            for error in [None, Some(raw_failure)] {
                let loader = reload_fixture::HeldReloadLoader::new(error.clone());
                let (mode, _terminal, _faux, _temp) = build_mode_with_loader(loader.clone(), None).await;
                mode.bind_extensions().await.unwrap();
                mode.default_editor.borrow_mut().set_padding_x(1);
                mode.default_editor.borrow_mut().set_autocomplete_max_visible(5);
                mode.ui.set_show_hardware_cursor(false);
                mode.ui.set_clear_on_shrink(false);
                mode.editor().borrow_mut().set_text(&"unfinished draft".into()).unwrap();
                mode.settings_mut(|settings| {
                    settings.set_editor_padding_x(7.0);
                    settings.set_autocomplete_max_visible(9.0);
                    settings.set_show_hardware_cursor(true);
                    settings.set_clear_on_shrink(true);
                });
                let reload = tokio::task::spawn_local({
                    let mode = mode.clone();
                    async move { mode.handle_reload_command().await }
                });
                tokio::time::timeout(Duration::from_secs(5), loader.entered.notified())
                    .await
                    .unwrap();
                let loading = JsString::join(mode.editor_container.borrow_mut().render(80), "\n");
                let loading = pi_tui::utils::strip_terminal_sequences(&loading);
                assert!(loading.contains("Reloading keybindings, extensions, skills, prompts, themes..."));
                assert!(!loading.contains("unfinished draft"));
                loader.release.notify_one();
                tokio::time::timeout(Duration::from_secs(5), reload)
                    .await
                    .unwrap()
                    .unwrap();

                let chat = chat_text(&mode);
                let success = "Reloaded keybindings, extensions, skills, prompts, themes";
                let (padding, visible, enabled) = if let Some(error) = error {
                    let expected = JsString::from("Error: Reload failed: ") + &error;
                    assert!(chat.split('\n').any(|line| line.trim() == expected), "{chat:?}");
                    assert!(!chat.contains(success), "{chat:?}");
                    (1, 5, false)
                } else {
                    assert!(chat.split('\n').any(|line| line.trim() == success), "{chat:?}");
                    assert!(!chat.contains("Reload failed:"), "{chat:?}");
                    (3, 9, true)
                };
                assert_eq!(mode.default_editor.borrow().get_padding_x(), padding);
                assert_eq!(mode.default_editor.borrow().get_autocomplete_max_visible(), visible);
                assert_eq!(mode.ui.get_show_hardware_cursor(), enabled);
                assert_eq!(mode.ui.get_clear_on_shrink(), enabled);
                let editor = JsString::join(mode.editor_container.borrow_mut().render(80), "\n");
                let editor = pi_tui::utils::strip_terminal_sequences(&editor);
                assert!(editor.contains("unfinished draft"), "{editor:?}");
                assert!(!editor.contains("Reloading keybindings"), "{editor:?}");
                mode.stop().unwrap();
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn reload_restores_output_padding_from_settings() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_output_pad(0));
            assert_eq!(mode.output_pad(), 1);

            let restored = AtomicBool::new(false);
            mode.restore_chat_before_reload_start(&restored);

            assert_eq!(mode.output_pad(), 0);
            assert!(restored.load(Ordering::SeqCst));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn runtime_diagnostics_are_reported_once_after_session_rebind() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let diagnostics = vec![
                AgentSessionRuntimeDiagnostic {
                    diagnostic_type: "error".to_owned(),
                    message: "runtime error".into(),
                },
                AgentSessionRuntimeDiagnostic {
                    diagnostic_type: "warning".to_owned(),
                    message: "runtime warning".into(),
                },
                AgentSessionRuntimeDiagnostic {
                    diagnostic_type: "warning".to_owned(),
                    message: "runtime warning".into(),
                },
                AgentSessionRuntimeDiagnostic {
                    diagnostic_type: "info".to_owned(),
                    message: "runtime info".into(),
                },
            ];
            let expected_diagnostics = diagnostics.clone();
            let setup = TestModeSetup {
                runtime_diagnostics: diagnostics,
                ..Default::default()
            };
            let (mode, _terminal, _faux, _temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                setup,
            )
            .await;

            mode.runtime.new_session(Default::default()).await.unwrap();
            assert_eq!(mode.runtime.diagnostics(), expected_diagnostics);
            assert!(
                mode.runtime.take_unreported_diagnostics().is_empty(),
                "the successful rebind should consume runtime diagnostics"
            );
            let first_output = JsString::join(mode.chat_container.borrow_mut().render(80), "\n")
                .to_utf8()
                .expect("fixture output is UTF-8");
            assert!(first_output.contains("Error: runtime error"), "{first_output}");
            assert_eq!(
                first_output.matches("Warning: runtime warning").count(),
                1,
                "{first_output}"
            );
            assert!(first_output.contains("runtime info"), "{first_output}");

            mode.runtime.new_session(Default::default()).await.unwrap();
            let second_output = JsString::join(mode.chat_container.borrow_mut().render(80), "\n")
                .to_utf8()
                .expect("fixture output is UTF-8");
            assert!(!second_output.contains("runtime error"), "{second_output}");
            assert!(!second_output.contains("runtime warning"), "{second_output}");
            assert!(!second_output.contains("runtime info"), "{second_output}");
            mode.ui.stop().unwrap();
        })
        .await;
}

pub(super) async fn bind_test_extension_context() -> (
    Rc<InteractiveMode>,
    crate::core::extensions::ExtensionContext,
    tempfile::TempDir,
) {
    let (mode, _terminal, _faux, temp) = build_mode().await;
    mode.bind_extensions().await.unwrap();
    let context = mode.session().extension_runner().create_context();
    (mode, context, temp)
}

#[tokio::test]
async fn extension_status_is_visible_to_the_footer_before_draining_ui_requests() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, ctx, _temp) = bind_test_extension_context().await;
            let footer_data = ctx.footer_data().unwrap().unwrap();
            let ui = ctx.ui().unwrap();
            let key = JsString::from("build");
            let status = || footer_data.get_extension_statuses().unwrap().get(&key).cloned();

            assert_eq!(status(), None);
            ui.set_status(&key, Some(ExtensionStatus::Text("Ready".into())))
                .unwrap();
            assert_eq!(status(), Some("Ready".into()));
            ui.set_status(&key, None).unwrap();
            assert_eq!(status(), None);

            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test]
async fn extension_editor_text_reads_set_and_paste_before_draining_ui_requests() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, ctx, _temp) = bind_test_extension_context().await;
            let ui = ctx.ui().unwrap();
            mode.editor().borrow_mut().set_text(&"draft".into()).unwrap();
            ui.set_editor_text(&"Review current changes".into()).unwrap();
            let replaced = ui.get_editor_text().unwrap();

            mode.editor().borrow_mut().set_text(&"draft: ".into()).unwrap();
            ui.paste_to_editor(&"pasted text".into()).unwrap();
            let pasted = ui.get_editor_text().unwrap();

            assert_eq!([replaced, pasted], ["Review current changes", "draft: pasted text"]);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test]
async fn extension_editor_factory_can_be_wrapped_before_draining_ui_requests() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, ctx, _temp) = bind_test_extension_context().await;
            let ui = ctx.ui().unwrap();
            assert!(ui.get_editor_component().is_none());
            ui.set_editor_component(Some(Arc::new(|_, _, _| Rc::new(RefCell::new(TestEditorComponent)))));

            let base = ui.get_editor_component().expect("installed editor factory");
            ui.set_editor_component(Some(Arc::new(move |tui, theme, keys| base(tui, theme, keys))));
            assert_eq!(mode.editor().borrow_mut().render(60), ["custom-editor"]);

            ui.set_editor_component(None);
            assert!(ui.get_editor_component().is_none());
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test]
async fn extension_tools_expansion_is_visible_before_draining_ui_requests() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, ctx, _temp) = bind_test_extension_context().await;
            let ui = ctx.ui().unwrap();
            assert!(!ui.get_tools_expanded());
            ui.set_tools_expanded(true);
            assert!(ui.get_tools_expanded());
            ui.set_tools_expanded(false);
            assert!(!ui.get_tools_expanded());
            mode.stop().unwrap();
        })
        .await;
}

/// Turning auto-compaction on in /settings writes the global value; when a trusted project keeps
/// it off, the footer shows the effective value, without "(auto)" (QA round 23).
#[tokio::test]
async fn auto_compact_toggle_footer_shows_the_effective_project_value() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            std::fs::write(
                agent_dir.path().join("settings.json"),
                r#"{"compaction":{"enabled":true}}"#,
            )
            .unwrap();
            std::fs::create_dir_all(cwd.path().join(".pi")).unwrap();
            std::fs::write(
                cwd.path().join(".pi/settings.json"),
                r#"{"compaction":{"enabled":false}}"#,
            )
            .unwrap();
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, _terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            assert!(!mode.session().auto_compaction_enabled());

            mode.apply_auto_compact_setting(true);

            assert!(!mode.session().auto_compaction_enabled());
            let footer =
                pi_tui::utils::strip_terminal_sequences(JsString::join(mode.footer.borrow_mut().render(200), "\n"));
            assert!(!footer.to_utf8_lossy().contains("(auto)"), "{}", footer.to_utf8_lossy());
            mode.stop().unwrap();
        })
        .await;
}

/// A /settings change that a trusted project value overrides is saved globally, but the row, the
/// side effect and a notice follow the project value (QA round 100; Supervisor-approved 2026-12-09).
#[tokio::test]
async fn settings_row_overridden_by_the_project_keeps_the_effective_value() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let both = r#"{"terminal":{"showTerminalProgress":true}}"#;
            std::fs::write(agent_dir.path().join("settings.json"), both).unwrap();
            std::fs::create_dir_all(cwd.path().join(".pi")).unwrap();
            std::fs::write(cwd.path().join(".pi/settings.json"), both).unwrap();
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

            mode.show_settings_selector();
            let selector = mode.editor_container.borrow().children()[0].clone();
            selector.borrow_mut().handle_input(&JsString::from("Terminal progress"));
            selector.borrow_mut().handle_input(&JsString::from("\r"));

            let row = selector
                .borrow_mut()
                .render(120)
                .iter()
                .map(pi_tui::utils::strip_terminal_sequences)
                .find(|line| line.starts_with("→"))
                .expect("selected row");
            assert!(row.contains("true"), "{row:?}");
            let global = settings_file(&mode, agent_dir.path());
            assert_eq!(global["terminal"]["showTerminalProgress"], serde_json::json!(false));
            assert!(mode.settings(SettingsManager::get_show_terminal_progress));
            assert!(!terminal.borrow().progress.contains(&false), "progress was not cleared");
            let chat = chat_text(&mode).to_utf8_lossy();
            assert!(
                chat.contains(
                    "Saved globally, but terminal.showTerminalProgress in the project's .pi/settings.json still applies"
                ),
                "{chat}"
            );
            mode.stop().unwrap();
        })
        .await;
}

/// A /settings row change whose save fails warns at once instead of looking saved until
/// the next /reload (QA round 125).
#[tokio::test]
async fn settings_row_change_warns_when_the_save_fails() {
    use std::os::unix::fs::PermissionsExt;
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let original = r#"{"quietStartup":false}"#;
            std::fs::write(agent_dir.path().join("settings.json"), original).unwrap();
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, _terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            let read_only = std::fs::Permissions::from_mode(0o500);
            std::fs::set_permissions(agent_dir.path(), read_only).unwrap();

            mode.show_settings_selector();
            let selector = mode.editor_container.borrow().children()[0].clone();
            selector.borrow_mut().handle_input(&JsString::from("Quiet startup"));
            selector.borrow_mut().handle_input(&JsString::from("\r"));

            std::fs::set_permissions(agent_dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            let on_disk = std::fs::read_to_string(agent_dir.path().join("settings.json")).unwrap();
            assert_eq!(on_disk, original);
            let chat = chat_text(&mode).to_utf8_lossy();
            assert!(chat.contains("(save, global settings)"), "{chat}");
            assert!(chat.contains("EACCES"), "{chat}");
            mode.stop().unwrap();
        })
        .await;
}

/// Hide thinking follows the same rule: a project `hideThinkingBlock` keeps applying after a
/// /settings change, which is still saved globally (verifier follow-up to QA round 100).
#[tokio::test]
async fn hide_thinking_row_overridden_by_the_project_keeps_the_effective_value() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let both = r#"{"hideThinkingBlock":true}"#;
            std::fs::write(agent_dir.path().join("settings.json"), both).unwrap();
            std::fs::create_dir_all(cwd.path().join(".pi")).unwrap();
            std::fs::write(cwd.path().join(".pi/settings.json"), both).unwrap();
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, _terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;

            mode.show_settings_selector();
            let selector = mode.editor_container.borrow().children()[0].clone();
            selector.borrow_mut().handle_input(&JsString::from("Hide thinking"));
            selector.borrow_mut().handle_input(&JsString::from("\r"));

            let row = selector
                .borrow_mut()
                .render(120)
                .iter()
                .map(pi_tui::utils::strip_terminal_sequences)
                .find(|line| line.starts_with("→"))
                .expect("selected row");
            assert!(row.contains("Hide thinking") && row.contains("true"), "{row:?}");
            assert_eq!(
                settings_file(&mode, agent_dir.path())["hideThinkingBlock"],
                serde_json::json!(false)
            );
            assert!(mode.interaction.hide_thinking_block.get(), "thinking stays hidden");
            assert!(
                chat_text(&mode)
                    .to_utf8_lossy()
                    .contains("hideThinkingBlock in the project's .pi/settings.json still applies")
            );
            mode.stop().unwrap();
        })
        .await;
}

/// /reload shows settings file errors, like startup (settings-manager.md: the removed
/// `thresholdPercent` names `thresholdTokens` on reload; QA round 23).
#[tokio::test]
async fn reload_shows_settings_file_errors() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, _terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            mode.bind_extensions().await.unwrap();
            std::fs::write(
                agent_dir.path().join("settings.json"),
                r#"{"compaction":{"thresholdPercent":64}}"#,
            )
            .unwrap();
            mode.handle_reload_command().await;

            let lines = mode.chat_container.borrow_mut().render(512);
            let visible: Vec<_> = lines
                .iter()
                .map(|line| pi_tui::utils::strip_terminal_sequences(line).trim())
                .collect();
            let expected = JsString::from(
                "Warning: (reload, global settings) compaction.thresholdPercent was removed and is ignored; set compaction.thresholdTokens",
            );
            assert!(visible.contains(&expected), "{visible:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn reload_warns_with_node_fs_error_for_readonly_trust_store() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        return;
    }
    tokio::task::LocalSet::new()
        .run_until(async {
            let (initial, terminal, _faux, temp) = build_mode().await;
            let mode = InteractiveMode::new(
                initial.runtime.clone(),
                InteractiveModeOptions {
                    auto_trust_on_reload_cwd: Some(initial.cwd()),
                    ..Default::default()
                },
                Some(terminal),
            )
            .unwrap();
            mode.settings_mut(|settings| settings.set_project_trusted(true));
            mode.bind_extensions().await.unwrap();

            fs::create_dir_all(temp.path().join(".pi/skills")).unwrap();
            let trust_path = temp.path().join("trust.json");
            fs::write(&trust_path, "{}\n").unwrap();
            fs::set_permissions(&trust_path, fs::Permissions::from_mode(0o444)).unwrap();
            mode.handle_reload_command().await;

            let expected = JsString::from(format!(
                "Warning: Could not save project trust after reload: EACCES: permission denied, open '{}'",
                trust_path.display()
            ));
            let lines = mode.chat_container.borrow_mut().render(512);
            let visible: Vec<_> = lines
                .iter()
                .map(|line| pi_tui::utils::strip_terminal_sequences(line).trim())
                .collect();
            assert!(visible.contains(&expected), "{visible:?}");
            assert_eq!(fs::read_to_string(&trust_path).unwrap(), "{}\n");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cycle_model_with_no_alternative_reports_scoped_model_guidance() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let only_model = mode
                .session()
                .model_registry()
                .find("faux", "faux-1")
                .expect("fixture model");
            mode.session()
                .set_scoped_models(vec![crate::core::model_resolver::ScopedModel {
                    model: only_model,
                    thinking_level: None,
                }]);

            mode.cycle_model(CycleDirection::Forward).await;

            let chat = chat_text(&mode);
            assert!(
                chat.contains("No other model in scope; use /scoped-models to choose models to cycle"),
                "{chat:?}"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn selected_live_child_view_replays_and_streams_finished_tool_results() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = Arc::new(MultiAgentStore::new(Default::default()));
            let child_files = tempfile::tempdir().expect("child files");
            let child_cwd = js_path(child_files.path());
            let child_sessions = js_path(&child_files.path().join("sessions"));
            std::fs::create_dir_all(encode_node_utf8(&child_sessions)).expect("child session dir");
            let mut child_manager = SessionManager::create(&child_cwd, Some(&child_sessions), None).unwrap();
            let mut assistant = AssistantMessage::empty("faux", "faux", "faux-1", 1.0);
            assistant.content = vec![
                pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                    "call-1",
                    "read",
                    JsObject::default(),
                )),
                pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                    "call-2",
                    "read",
                    JsObject::default(),
                )),
            ];
            child_manager
                .append_message(AgentMessage::Assistant(Box::new(assistant)))
                .unwrap();
            child_manager.persist_for_recovery().unwrap();
            let transcript_path = child_manager.get_session_file().cloned().expect("child transcript");
            let child_id = spawn_agent(&store, "live child", None, Some(&transcript_path), None);

            let live_session = Arc::new(FakeLiveChildAgentSession::default());
            live_session
                .finished
                .lock()
                .unwrap()
                .push(completed_child_tool_event("call-1", "first live result"));
            let runtime_handles = crate::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles::default();
            runtime_handles
                .sessions
                .lock()
                .unwrap()
                .insert(child_id.clone(), live_session.clone());
            let setup = TestModeSetup {
                multi_agent_store: Some(store),
                multi_agent_runtime_handles: Some(runtime_handles),
                ..Default::default()
            };
            let (mode, _terminal, _faux, _parent_files) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                setup,
            )
            .await;

            mode.tool_output_expanded.set(true);
            assert!(mode.select_agent_view(&child_id).unwrap());
            assert_eq!(mode.pending_tools.borrow().len(), 1);
            assert!(mode.pending_tools.borrow().contains_key(&JsString::from("call-2")));
            assert_eq!(live_session.listener_count(), 1);
            assert!(chat_text(&mode).contains("first live result"));

            live_session.emit(completed_child_tool_event("call-2", "second live result"));
            mode.poll_child_view_events();
            assert!(mode.pending_tools.borrow().is_empty());
            let rendered = chat_text(&mode);
            assert!(rendered.contains("first live result"));
            assert!(rendered.contains("second live result"));

            assert!(mode.select_agent_view(&"main".into()).unwrap());
            assert_eq!(live_session.listener_count(), 0);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn viewed_child_footer_refreshes_after_store_model_update() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = Arc::new(MultiAgentStore::new(Default::default()));
            let child_id = spawn_agent(
                &store,
                "child",
                None,
                None,
                Some(crate::core::multi_agent_store::AgentModel {
                    provider_id: "faux".into(),
                    model_id: "faux-1".into(),
                    thinking_level: Some("off".into()),
                }),
            );
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let manager = SessionManager::in_memory(Some(mode.session().cwd()), None).unwrap();
            *mode.child_view.borrow_mut() = Some(ChildAgentView {
                transcript_path: None,
                agent_id: child_id.clone(),
                live_session: None,
                live_event_subscription: None,
                session_manager: Some(Arc::new(Mutex::new(manager))),
                watcher: None,
                watch_path: None,
                reload_deadline: None,
                watch_retry_deadline: None,
                reload_retries: 0,
            });
            store.select_agent_view(&child_id).unwrap();
            mode.subscribe_to_multi_agent_store();
            mode.refresh_selected_agent_footer_override().unwrap();
            let render =
                || pi_tui::utils::strip_terminal_sequences(JsString::join(mode.footer.borrow_mut().render(200), "\n"));
            assert!(render().contains("effort off"));
            let mut changed = store.get_agent(&child_id).unwrap();
            changed.model.as_mut().unwrap().thinking_level = Some("high".into());
            changed.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&changed).unwrap();
            mode.poll_multi_agent_updates();
            assert!(render().contains("effort high"));
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn viewed_child_footer_ignores_pre_compaction_usage_until_a_new_reply() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = Arc::new(MultiAgentStore::new(Default::default()));
            let temp = tempfile::tempdir().expect("child files");
            let cwd = js_path(temp.path());
            let session_dir = js_path(&temp.path().join("sessions"));
            std::fs::create_dir_all(encode_node_utf8(&session_dir)).expect("child session dir");
            let mut manager = SessionManager::create(&cwd, Some(&session_dir), None).unwrap();
            let mut retained_assistant = AssistantMessage::empty("faux", "faux", "faux-1", 1.0);
            retained_assistant.content = vec![pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
                "retained before compaction",
            ))];
            retained_assistant.usage.input = 1_000.0;
            let retained_id = manager
                .append_message(AgentMessage::Assistant(Box::new(retained_assistant)))
                .unwrap();
            manager
                .append_compaction(&"summary".into(), &retained_id, 1_000.0, Default::default())
                .unwrap();
            manager
                .append_message(AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text("after compaction".into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: 2.0,
                }))
                .unwrap();
            let manager = Arc::new(std::sync::Mutex::new(manager));
            let child_id = spawn_agent(
                &store,
                "compacted child",
                None,
                None,
                Some(crate::core::multi_agent_store::AgentModel {
                    provider_id: "faux".into(),
                    model_id: "faux-1".into(),
                    thinking_level: None,
                }),
            );
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(store).await;
            *mode.child_view.borrow_mut() = Some(ChildAgentView {
                transcript_path: None,
                agent_id: child_id,
                live_session: None,
                live_event_subscription: None,
                session_manager: Some(Arc::clone(&manager)),
                watcher: None,
                watch_path: None,
                reload_deadline: None,
                watch_retry_deadline: None,
                reload_retries: 0,
            });

            let (branch, messages) = {
                let manager = manager.lock().unwrap();
                (manager.get_branch(None), manager.build_session_context().messages)
            };
            let estimated_tokens: f64 = messages.iter().map(crate::core::compaction::estimate_tokens).sum();
            let stale_usage_tokens = crate::core::compaction::estimate_context_tokens(&messages).tokens;
            assert_ne!(estimated_tokens, stale_usage_tokens);
            assert_eq!(
                crate::core::agent_session::estimate_branch_context_tokens(&branch, &messages),
                estimated_tokens
            );
            let footer = mode.build_selected_agent_footer_override().unwrap().unwrap();
            assert_eq!(footer.context_usage.unwrap().tokens, Some(estimated_tokens));

            let mut fresh_assistant = AssistantMessage::empty("faux", "faux", "faux-1", 3.0);
            fresh_assistant.content = vec![pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
                "reply after compaction",
            ))];
            fresh_assistant.usage.input = 250.0;
            manager
                .lock()
                .unwrap()
                .append_message(AgentMessage::Assistant(Box::new(fresh_assistant)))
                .unwrap();
            let (branch, messages) = {
                let manager = manager.lock().unwrap();
                (manager.get_branch(None), manager.build_session_context().messages)
            };
            let fresh_usage_tokens = crate::core::compaction::estimate_context_tokens(&messages).tokens;
            assert_eq!(
                crate::core::agent_session::estimate_branch_context_tokens(&branch, &messages),
                fresh_usage_tokens
            );
            let footer = mode.build_selected_agent_footer_override().unwrap().unwrap();
            assert_eq!(footer.context_usage.unwrap().tokens, Some(fresh_usage_tokens));

            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn thinking_cycle_mutates_the_viewed_child_not_main() {
    use crate::bundled_extensions::agents_core::session_factories::AgentSessionMutationTarget;
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let (child_mode, _child_terminal, _child_faux, _child_temp) = build_mode_with_persisted_session().await;
            let child_session = child_mode.session();
            child_session
                .set_thinking_level(pi_agent_core::harness::types::ThinkingLevel::Off)
                .unwrap();
            let main_level = mode.session().thinking_level();
            let child_target = Arc::new(AgentSessionMutationTarget::new(child_session.clone()));
            bind_interactive_mode_session_mutation_target_resolver(
                &mode,
                Arc::new(move || Ok(Some(ResolvedMutationTarget::Interactive(child_target.clone())))),
            );
            *mode.child_view.borrow_mut() = Some(ChildAgentView {
                transcript_path: None,
                agent_id: "child".into(),
                live_session: None,
                live_event_subscription: None,
                session_manager: Some(child_session.session_manager_handle()),
                watcher: None,
                watch_path: None,
                reload_deadline: None,
                watch_retry_deadline: None,
                reload_retries: 0,
            });

            mode.cycle_thinking_level();

            assert_eq!(mode.session().thinking_level(), main_level);
            assert_eq!(
                child_session.thinking_level(),
                pi_agent_core::harness::types::ThinkingLevel::Minimal
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn gap_interactive_model_candidate_target_errors_preserve_identity() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            *mode.child_view.borrow_mut() = Some(ChildAgentView {
                transcript_path: None,
                agent_id: "child".into(),
                live_session: None,
                live_event_subscription: None,
                session_manager: None,
                watcher: None,
                watch_path: None,
                reload_deadline: None,
                watch_retry_deadline: None,
                reload_retries: 0,
            });
            let mut failure = CallbackError::new("candidate target unavailable");
            failure.name = "TypeError".into();
            failure.code = Some("ETARGET".to_owned());
            let source = failure.clone();
            bind_interactive_mode_session_mutation_target_resolver(&mode, Arc::new(move || Err(source.clone().into())));
            let error = mode.get_model_candidates().unwrap_err();
            assert_eq!(error.message, "candidate target unavailable");
            assert_eq!(error.name, "TypeError");
            assert_eq!(error.code.as_deref(), Some("ETARGET"));
            assert!(error.original.is_some());
            let command_error = mode.handle_model_command(Some("faux-2".into())).await.unwrap_err();
            assert_eq!(command_error.message, failure.message);
            assert_eq!(command_error.code, failure.code);
            mode.child_view.borrow_mut().take();
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn gap_interactive_model_selector_resolves_current_target_on_enter() {
    use crate::bundled_extensions::agents_core::session_factories::AgentSessionMutationTarget;
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let (child_mode, _child_terminal, _child_faux, _child_temp) = build_mode_with_persisted_session().await;
            let child_session = child_mode.session();
            let original_child_model = child_session.model().id;
            let child_target = Arc::new(AgentSessionMutationTarget::new(child_session.clone()));
            bind_interactive_mode_session_mutation_target_resolver(
                &mode,
                Arc::new(move || Ok(Some(ResolvedMutationTarget::Interactive(child_target.clone())))),
            );
            *mode.child_view.borrow_mut() = Some(ChildAgentView {
                transcript_path: None,
                agent_id: "child".into(),
                live_session: None,
                live_event_subscription: None,
                session_manager: Some(child_session.session_manager_handle()),
                watcher: None,
                watch_path: None,
                reload_deadline: None,
                watch_retry_deadline: None,
                reload_retries: 0,
            });
            mode.show_model_selector(Some(&"faux-2".into())).unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let frame = pi_tui::utils::strip_terminal_sequences(JsString::join(
                        mode.editor_container.borrow_mut().render(100),
                        "\n",
                    ));
                    if frame.contains("→ faux-2 [faux]") {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("child selector shows selected model");
            mode.child_view.borrow_mut().take();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            tokio::time::timeout(Duration::from_secs(2), async {
                while mode.session().model().id != "faux-2" {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("selection mutates current main session");
            assert_eq!(child_session.model().id, original_child_model);
            assert_eq!(mode.session().model().id, "faux-2");
            mode.stop().unwrap();
        })
        .await;
}

/// Returns as soon as `text` appears; the limit only bounds a failing wait, and stays generous
/// because `cargo test` runs every UI test of this lib in parallel threads.
async fn wait_for_terminal_text(terminal: &RefCell<CaptureTerminal>, text: &str) -> bool {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !terminal.borrow().output().contains(text) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

#[tokio::test(flavor = "current_thread")]
async fn batched_keys_after_settings_submit_move_the_selector() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_quiet_startup(true));
            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            assert!(wait_for_terminal_text(&terminal, "faux-1").await, "startup");

            terminal.borrow_mut().send_read(b"/settings\r\x1b[B");
            assert!(wait_for_terminal_text(&terminal, "Auto-compact").await, "settings menu");
            let lines = mode.editor_container.borrow_mut().render(80);
            let screen = pi_tui::utils::strip_terminal_sequences(JsString::join(&lines, "\n"));
            let expected_selection = if pi_tui::terminal_image::get_capabilities().images.is_some() {
                "→ Show images"
            } else {
                "→ Auto-resize images"
            };

            mode.shutdown_requested.set(true);
            tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .expect("interactive shutdown")
                .expect("interactive task")
                .expect("interactive result");
            assert!(
                screen.contains(expected_selection),
                "selected settings row: {}",
                screen.to_utf8_lossy()
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn batched_keys_after_provider_selection_reach_the_api_key_prompt() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_quiet_startup(true));
            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            assert!(wait_for_terminal_text(&terminal, "faux-1").await, "startup");

            terminal.borrow_mut().send_read(b"/login\r");
            assert!(wait_for_terminal_text(&terminal, "Select authentication method").await);
            terminal.borrow_mut().send_read(b"\x1b[B\r");
            assert!(wait_for_terminal_text(&terminal, "Select provider to configure").await);
            terminal.borrow_mut().send_read(b"faux");
            assert!(wait_for_terminal_text(&terminal, "→ faux").await);

            terminal.borrow_mut().send_read(b"\ra");
            assert!(wait_for_terminal_text(&terminal, "Enter API key:").await);
            let lines = mode.editor_container.borrow_mut().render(80);
            let screen = pi_tui::utils::strip_terminal_sequences(JsString::join(&lines, "\n"));
            let editor_text = mode.editor().borrow().get_text().unwrap();
            // Never submit the API key prompt; the input below is just a fixture character.
            terminal.borrow_mut().send_input("\x1b");
            mode.shutdown_requested.set(true);
            tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .expect("interactive shutdown")
                .expect("interactive task")
                .expect("interactive result");
            // The API key prompt masks typed text (Supervisor answer, 2026-12-07).
            assert!(
                screen.contains("> •") && !screen.contains("> a"),
                "API key prompt: {}; main editor: {}",
                screen.to_utf8_lossy(),
                editor_text.to_utf8_lossy()
            );
            assert_eq!(editor_text, JsString::default(), "main editor must stay empty");
        })
        .await;
}

/// During a turn, the first Escape closes an open autocomplete menu and keeps the turn running;
/// the next Escape interrupts it (custom-editor.md; QA round 101).
#[tokio::test(flavor = "current_thread")]
async fn escape_closes_autocomplete_before_interrupting_a_streaming_turn() {
    escape_closes_editor_overlay_before_interrupting("/", "/").await;
}

/// The same for reverse history search: the first Escape closes it and restores the empty draft
/// (custom-editor.md; QA round 102).
#[tokio::test(flavor = "current_thread")]
async fn escape_closes_history_search_before_interrupting_a_streaming_turn() {
    escape_closes_editor_overlay_before_interrupting("\x12", "").await;
}

/// Opens an editor overlay with `open_input` during a held turn, then checks that the first
/// Escape closes it (leaving `draft_after_close`) and the second interrupts the turn.
async fn escape_closes_editor_overlay_before_interrupting(open_input: &str, draft_after_close: &str) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_quiet_startup(true));
            let entered = Arc::new(tokio::sync::Notify::new());
            let started = Arc::clone(&entered);
            faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                move |_, options, _, _| {
                    let started = Arc::clone(&started);
                    Box::pin(async move {
                        let signal = options.unwrap().stream.request.signal.unwrap();
                        started.notify_one();
                        signal.wait().await;
                        Ok(faux_assistant_message(
                            "aborted response",
                            pi_ai::providers::faux::FauxAssistantMessageOptions {
                                stop_reason: Some(pi_ai::types::StopReason::Aborted),
                                ..Default::default()
                            },
                        ))
                    })
                },
            ))]);
            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            assert!(wait_for_terminal_text(&terminal, "faux-1").await, "startup");

            terminal.borrow_mut().send_input("hold the turn");
            assert!(wait_for_terminal_text(&terminal, "hold the turn").await, "typed prompt");
            terminal.borrow_mut().send_input("\r");
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("the turn starts");
            terminal.borrow_mut().send_input(open_input);
            for _ in 0..200 {
                if mode.editor().borrow().takes_cancel_key() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(mode.editor().borrow().takes_cancel_key(), "the overlay opens");

            terminal.borrow_mut().send_input("\x1b");
            for _ in 0..20 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(!mode.editor().borrow().takes_cancel_key(), "Escape closes the overlay");
            assert!(mode.session().is_streaming(), "the turn keeps running");
            assert_eq!(mode.editor().borrow().get_text().unwrap(), draft_after_close);

            terminal.borrow_mut().send_input("\x1b");
            for _ in 0..100 {
                if !mode.session().is_streaming() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(!mode.session().is_streaming(), "the next Escape interrupts the turn");

            mode.shutdown_requested.set(true);
            tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .expect("interactive shutdown")
                .unwrap()
                .unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn interactive_loop_renders_slash_suggestions_and_completes_single_file() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_quiet_startup(true));
            let file_name = "autocomplete-only.txt";
            let attachment_name = "attachment-only.txt";
            std::fs::write(temp.path().join(file_name), "fixture").unwrap();
            std::fs::write(temp.path().join(attachment_name), "fixture").unwrap();
            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            assert!(wait_for_terminal_text(&terminal, "faux-1").await, "startup");

            terminal.borrow_mut().send_input("/");
            let slash_menu = wait_for_terminal_text(&terminal, "Open settings menu").await;

            {
                let mut terminal = terminal.borrow_mut();
                terminal.send_input("\x1b");
                terminal.send_input("\x7f");
                terminal.send_input("autocomplete-on");
                terminal.send_input("\t");
            }
            let file_rendered = wait_for_terminal_text(&terminal, file_name).await;
            let text = mode.editor().borrow().get_text().unwrap();

            {
                let mut terminal = terminal.borrow_mut();
                terminal.send_input("\x03");
                terminal.send_input("@");
                terminal.send_input("attachment-on");
            }
            let attachment_menu = wait_for_terminal_text(&terminal, attachment_name).await;

            mode.shutdown_requested.set(true);
            tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .expect("interactive shutdown")
                .expect("interactive task")
                .expect("interactive result");

            assert_eq!(
                (slash_menu, file_rendered, text, attachment_menu),
                (true, true, JsString::from(file_name), true),
                "slash menu rendered, completed file rendered, editor text, attachment menu rendered"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn autocomplete_hides_templates_taken_by_extension_commands_and_keeps_aliases() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let loader = autocomplete_shadow_loader().await;
            let (mode, _terminal, _faux, _temp) = build_mode_with_loader(loader, None).await;
            mode.settings_mut(|settings| settings.set_quiet_startup(true));
            let _events = start(&mode).await;
            let provider = mode.create_base_autocomplete_provider();
            let suggestions = |provider: Rc<dyn AutocompleteProvider>, query: &'static str| async move {
                let line = JsString::from(query);
                provider
                    .get_suggestions(
                        vec![line.clone()],
                        0,
                        line.len(),
                        pi_tui::autocomplete::AutocompleteOptions {
                            signal: Default::default(),
                            force: true,
                        },
                    )
                    .await
                    .unwrap()
                    .items
                    .into_iter()
                    .map(|item| item.value)
                    .collect::<Vec<_>>()
            };

            let model = suggestions(Rc::clone(&provider), "/model").await;
            assert_eq!(model.iter().filter(|name| *name == "model").count(), 1, "{model:?}");
            assert!(model.iter().any(|name| name == "model:1"), "{model:?}");
            assert!(model.iter().any(|name| name == "model:2"), "{model:?}");
            let alpha = suggestions(Rc::clone(&provider), "/alpha").await;
            assert_eq!(alpha.iter().filter(|name| *name == "alpha").count(), 1, "{alpha:?}");
            let reload = Rc::clone(&provider)
                .get_suggestions(
                    vec![JsString::from("/re")],
                    0,
                    3,
                    pi_tui::autocomplete::AutocompleteOptions {
                        signal: Default::default(),
                        force: true,
                    },
                )
                .await
                .unwrap()
                .items;
            let exposes_reload_template =
                reload
                    .iter()
                    .filter_map(|item| item.description.as_ref())
                    .any(|description| {
                        description
                            .to_utf8()
                            .expect("fixture description is ASCII")
                            .contains("reload template")
                    });
            assert!(!exposes_reload_template, "{reload:?}");
            assert_eq!(
                suggestions(Rc::clone(&provider), "/solo").await,
                [JsString::from("solo")]
            );
            mode.stop().unwrap();
        })
        .await;
}

/// A template entered while streaming reaches
/// `session.prompt` with `steer`, which expands and queues it.
#[tokio::test(flavor = "current_thread")]
async fn streaming_template_submission_is_steered() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, _temp) = build_mode_with_loader(autocomplete_shadow_loader().await, None).await;
            let mut events = start(&mode).await;
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let first_entered = Arc::clone(&entered);
            let first_release = Arc::clone(&release);
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let entered = Arc::clone(&first_entered);
                    let release = Arc::clone(&first_release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Working", Default::default()))
                    })
                })),
                faux_assistant_message("Steered", Default::default()).into(),
            ]);
            let session = mode.session();
            let initial =
                tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("initial response should start");

            let submit_mode = Rc::clone(&mode);
            let submission = tokio::task::spawn_local(async move { submit_mode.submit("/solo".into()).await });
            pump(&mode, &mut events, &terminal, |_| submission.is_finished()).await;
            submission.await.expect("submission task").unwrap();
            assert!(!chat_text(&mode).contains("Agent is already processing"));

            release.notify_one();
            tokio::time::timeout(Duration::from_secs(5), initial)
                .await
                .expect("agent run should settle")
                .expect("prompt task")
                .expect("prompt result");
            let user_texts: Vec<JsString> = mode
                .session()
                .messages()
                .into_iter()
                .filter_map(|message| match message {
                    pi_agent_core::agent::AgentMessage::User(user) => match user.content {
                        pi_ai::types::UserContent::Text(text) => Some(text),
                        pi_ai::types::UserContent::Blocks(blocks) => blocks.into_iter().find_map(|block| match block {
                            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text),
                            pi_ai::types::TextOrImageContent::Image(_) => None,
                        }),
                    },
                    _ => None,
                })
                .collect();
            assert_eq!(user_texts, [JsString::from("start"), JsString::from("template")]);
            mode.stop().unwrap();
        })
        .await;
}

async fn autocomplete_shadow_loader() -> Arc<StaticResourceLoader> {
    let extension_runtime = crate::core::extensions::create_extension_runtime();
    let mut extensions = Vec::new();
    for (index, name) in ["model", "model", "alpha", "alpha"].into_iter().enumerate() {
        let name = name.to_owned();
        let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
            api.register_command(name.clone(), None, None, Arc::new(|_, _| Box::pin(async { Ok(()) })))
                .unwrap();
            Box::pin(async { Ok(()) })
        });
        extensions.push(
            crate::core::extensions::load_extension_from_factory(
                factory,
                &"/tmp".into(),
                Arc::new(crate::core::event_bus::EventBusController::new()),
                extension_runtime.clone(),
                &JsString::from(format!("/tmp/autocomplete-shadow-{index}")),
            )
            .await
            .unwrap(),
        );
    }
    let prompts = ["model", "alpha", "solo", "reload"]
        .into_iter()
        .map(|name| {
            let file_path = JsString::from(format!("/virtual/prompts/{name}.md"));
            crate::core::prompt_templates::PromptTemplate {
                name: name.into(),
                description: JsString::from(format!("{name} template")),
                argument_hint: None,
                content: "template".into(),
                source_info: crate::core::source_info::create_synthetic_source_info(
                    &file_path,
                    &crate::core::source_info::SyntheticSourceInfoOptions {
                        source: "test".into(),
                        scope: None,
                        origin: None,
                        base_dir: None,
                    },
                ),
                file_path,
            }
        })
        .collect();
    Arc::new(StaticResourceLoader {
        prompts: crate::core::resource_loader::LoadedPrompts {
            prompts,
            diagnostics: Vec::new(),
        },
        extensions: Some(crate::core::extensions::LoadExtensionsResult {
            extensions,
            errors: Vec::new(),
            runtime: extension_runtime,
        }),
        ..Default::default()
    })
}

#[tokio::test(flavor = "current_thread")]
async fn model_argument_completions_promote_the_exact_provider_reference() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let base = mode
                .session()
                .model_registry()
                .find("faux", "faux-1")
                .expect("fixture model");
            let mut codex = base;
            codex.provider = "openai-codex".into();
            codex.id = "gpt-5.4".into();
            let mut openai = codex.clone();
            openai.provider = "openai".into();
            let mut proxy = codex.clone();
            proxy.provider = "openrouter".into();
            proxy.id = "openai/gpt-5.4".into();

            let completions = model_argument_completions(&[codex, openai, proxy], &JsString::from("openai/gpt-5.4"))
                .expect("model matches");

            assert_eq!(completions[0].value, "openai/gpt-5.4");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn model_completions_and_exact_lookup_share_selectable_models() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let models_path = temp.path().join("models.json");
            std::fs::write(&models_path, model_completion_fixture_config(&[]).to_string()).unwrap();
            let registry = ModelRegistry::create(
                AuthStorage::in_memory([] as [(&str, Value); 0]),
                Some(models_path.display().to_string().into()),
            )
            .unwrap();
            let blocked_model = registry.find("faux", "faux-2").unwrap();
            let enabled_model = registry.find("faux", "faux-1").unwrap();
            std::fs::write(&models_path, model_completion_fixture_config(&["faux-2"]).to_string()).unwrap();
            registry.refresh().unwrap();

            let setup = TestModeSetup {
                model_registry: Some(registry),
                ..Default::default()
            };
            let (mode, _terminal, _faux, _mode_temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                setup,
            )
            .await;
            let provider = mode.create_base_autocomplete_provider();

            let available_candidates = mode.get_model_candidates().unwrap();
            assert_eq!(
                available_candidates
                    .iter()
                    .map(|model| model.id.as_str())
                    .collect::<Vec<_>>(),
                ["faux-1"]
            );
            assert_eq!(read_model_fixture_completions(provider.clone()).await, ["faux-1"]);

            let mut stale_name_model = enabled_model.clone();
            stale_name_model.name = "Stale scoped value".into();
            let mut missing_model = enabled_model.clone();
            missing_model.id = "stale-model".into();
            missing_model.name = "Stale scoped value".into();
            mode.session().set_scoped_models(vec![
                crate::core::model_resolver::ScopedModel {
                    model: blocked_model,
                    thinking_level: None,
                },
                crate::core::model_resolver::ScopedModel {
                    model: stale_name_model,
                    thinking_level: None,
                },
                crate::core::model_resolver::ScopedModel {
                    model: missing_model,
                    thinking_level: None,
                },
            ]);
            let scoped_candidates = mode.get_model_candidates().unwrap();
            let scoped_ids = scoped_candidates
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>();
            assert_eq!(scoped_ids, ["faux-1"]);
            assert_eq!(scoped_candidates[0].name, "Faux Model");
            assert_eq!(read_model_fixture_completions(provider).await, ["faux-1"]);
            assert!(
                crate::core::model_resolver::find_exact_model_reference_match(
                    &JsString::from("faux/faux-2"),
                    &scoped_candidates
                )
                .is_none()
            );
            assert!(
                crate::core::model_resolver::find_exact_model_reference_match(
                    &JsString::from("faux/stale-model"),
                    &scoped_candidates
                )
                .is_none()
            );
            mode.stop().unwrap();
        })
        .await;
}

fn model_completion_fixture_config(disabled: &[&str]) -> Value {
    serde_json::json!({
        "providers": {
            "faux": {
                "api": "openai-completions",
                "baseUrl": "https://fixture.invalid/v1",
                "apiKey": "fixture-key",
                "disabledModels": disabled,
                "models": [
                    {
                        "id": "faux-1",
                        "name": "Faux Model",
                        "reasoning": true,
                        "input": ["text"],
                        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
                        "contextWindow": 4096,
                        "maxTokens": 1024
                    },
                    {
                        "id": "faux-2",
                        "name": "Blocked Model",
                        "reasoning": false,
                        "input": ["text"],
                        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
                        "contextWindow": 4096,
                        "maxTokens": 1024
                    }
                ]
            }
        }
    })
}

async fn read_model_fixture_completions(provider: Rc<dyn AutocompleteProvider>) -> Vec<String> {
    let line = JsString::from("/model faux/");
    provider
        .get_suggestions(
            vec![line.clone()],
            0,
            line.len(),
            pi_tui::autocomplete::AutocompleteOptions {
                signal: Default::default(),
                force: true,
            },
        )
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|item| item.label.to_utf8().unwrap())
        .collect::<Vec<_>>()
}

#[tokio::test(flavor = "current_thread")]
async fn external_editor_spawn_failure_is_reported_in_chat() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let editor_root = tempfile::tempdir().expect("editor root");
            let command = editor_root.path().join("missing-editor").display().to_string();
            let settings = SettingsManager::in_memory(
                serde_json::from_value(serde_json::json!({"externalEditor": command})).unwrap(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, _, _, _temp) = build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            let _events = start(&mode).await;
            mode.actions.borrow_mut().push_back(ModeAction::ExternalEditor);
            mode.drain_actions().await;

            let chat = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let chat = chat_text(&mode);
                    if chat.contains("External editor failed: could not start") {
                        return chat;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("editor launch error must be reported");
            assert!(chat.contains("External editor failed: could not start"), "{chat:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn repeated_external_editor_requests_run_one_after_another() {
    use std::os::unix::fs::PermissionsExt as _;
    tokio::task::LocalSet::new()
        .run_until(async {
            let editor_root = tempfile::tempdir().expect("editor root");
            let log = editor_root.path().join("editor.log");
            let script = editor_root.path().join("editor");
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\nf=\"$1\"\nprintf 'start %s\\n' \"$(cat \"$f\")\" >> '{log}'\nsleep 0.3\nprintf '%s!' \"$(cat \"$f\")\" > \"$f\"\necho end >> '{log}'\n",
                    log = log.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let settings = SettingsManager::in_memory(
                serde_json::from_value(serde_json::json!({"externalEditor": script.display().to_string()})).unwrap(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, _, _, _temp) = build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            let _events = start(&mode).await;
            mode.editor().borrow_mut().set_text(&"draft".into()).unwrap();
            mode.actions.borrow_mut().push_back(ModeAction::ExternalEditor);
            mode.actions.borrow_mut().push_back(ModeAction::ExternalEditor);
            mode.drain_actions().await;

            let lines = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let lines = std::fs::read_to_string(&log).unwrap_or_default();
                    if lines.matches("end").count() == 2 {
                        return lines;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("both editors finish");
            // The second editor starts after the first exits and edits its result.
            assert_eq!(lines, "start draft\nend\nstart draft!\nend\n");
            tokio::time::timeout(Duration::from_secs(5), async {
                while mode.editor().borrow().get_text().unwrap() != "draft!!" {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the draft holds both edits");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn loaded_section_toggle_uses_current_heading_color_and_original_bodies() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            init_dark_theme();
            let heading = || with_theme(|theme| theme.fg(ThemeColor::MdHeading, "[Skills]"));
            let original_heading = heading();
            mode.add_loaded_section("Skills", "compact body".into(), "expanded body".into(), false);
            let rows = || mode.loaded_resources_container.borrow_mut().render(80);
            let initial = rows();
            assert!(initial[0].contains(&original_heading));
            assert!(initial[1].contains("compact body"));

            init_zero_index_theme();
            let current_heading = heading();
            assert_ne!(original_heading, current_heading);
            mode.set_tools_expanded(true).unwrap();
            let expanded = rows();
            assert!(expanded[0].contains(&current_heading));
            assert!(expanded[1].contains("expanded body"));
            mode.set_tools_expanded(false).unwrap();
            let collapsed = rows();
            assert!(collapsed[0].contains(&current_heading));
            assert!(collapsed[1].contains("compact body"));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn loaded_theme_labels_distinguish_missing_names_from_empty_names_and_paths() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode_with_loader(StaticResourceLoader::new(), None).await;
            init_zero_index_theme();
            let themes = [
                ("", Some("hidden")),
                ("/tmp/empty-name.json", Some("")),
                ("/tmp/inferred.json", None),
                ("/tmp/explicit.json", Some("custom")),
            ]
            .map(|(path, name)| {
                with_theme(|current| {
                    let mut theme = current.clone();
                    theme.source_path = Some(path.into());
                    theme.name = name.map(JsString::from);
                    theme
                })
            });
            let loaded = crate::core::resource_loader::LoadedThemes {
                themes: Vec::from(themes),
                diagnostics: vec![],
            };
            mode.show_theme_section(&loaded, false).unwrap();
            let rows = mode.loaded_resources_container.borrow_mut().render(120);
            let plain = pi_tui::utils::strip_terminal_sequences(JsString::join(rows, "\n"));
            assert!(plain.contains("custom, inferred.json"), "{plain:?}");
            assert!(!plain.contains("hidden"));
            assert!(!plain.contains("empty-name.json"));
        })
        .await;
}

fn init_zero_index_theme() {
    let colors: Vec<_> = crate::modes::interactive::theme::REQUIRED_COLORS
        .iter()
        .map(|name| ((*name).into(), crate::modes::interactive::theme::ColorValue::Index(0.0)))
        .collect();
    crate::modes::interactive::theme::set_theme_instance(Arc::new(
        Theme::new(
            &colors,
            &[],
            crate::modes::interactive::theme::ColorMode::Color256,
            None,
            None,
        )
        .unwrap(),
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn archived_resume_list_keeps_recent_order_without_promoting_names_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, temp) = build_mode().await;
            let control_db = js_path(&temp.path().join("archived-control.sqlite"));
            let dir_path = temp.path().join("archived-sessions");
            let dir = js_path(&dir_path);
            for (id, name, modified) in [
                ("older-named", Some("Old project"), "2026-01-01T00:00:00.000Z"),
                ("newer-unnamed", None, "2026-02-01T00:00:00.000Z"),
            ] {
                let metadata =
                    pi_js_compat::js_json::from_value(&pi_js_compat::js_json::JsValue::from(serde_json::json!({
                        "sessionPath": dir_path.join(format!("{id}.jsonl")).to_str().unwrap(),
                        "id": id,
                        "cwd": "/work",
                        "name": name,
                        "archivedAt": "2026-03-01T00:00:00.000Z",
                        "createdAt": modified,
                        "modifiedAt": modified,
                        "messageCount": 1,
                        "firstMessage": id,
                    })))
                    .unwrap();
                crate::core::session_control_db::write_session_metadata(&control_db, &metadata).unwrap();
            }
            let (_current, _all, archived) =
                InteractiveMode::session_list_loaders(&mode.session(), &"/work".into(), &dir, Some(&control_db));
            let ids: Vec<_> = archived(None).await.unwrap().into_iter().map(|info| info.id).collect();
            assert_eq!(ids, [JsString::from("newer-unnamed"), JsString::from("older-named")]);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn new_command_confirms_the_new_session_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.submit(JsString::from("/new")).await.unwrap();
            let chat =
                crate::utils::ansi::strip_ansi(&JsString::join(mode.chat_container.borrow_mut().render(80), "\n"));
            assert!(chat.contains("\u{2713} New session started"), "{chat:?}");
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn new_command_keeps_output_rendered_by_the_session_rebind() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mode_id = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let extension_runtime = crate::core::extensions::create_extension_runtime();
            let factory: crate::core::extensions::ExtensionFactory = Arc::new({
                let mode_id = mode_id.clone();
                move |api| {
                    let mode_id = mode_id.clone();
                    api
                            .on_session_start(
                                move |event: crate::core::extensions::SessionStartEvent,
                                      _: crate::core::extensions::ExtensionContext|
                                      -> crate::core::extensions::BoxFuture<
                                    'static,
                                    Result<Option<()>, HandlerError>,
                                > {
                                    if event.reason == crate::core::extensions::SessionStartReason::New {
                                        with_mode(mode_id.load(Ordering::SeqCst), |mode| {
                                            mode.chat_container.borrow_mut().add_child(component(Text::new(
                                                "extension new-session message",
                                                0,
                                                0,
                                            )));
                                        })
                                        .expect("session_start runs on live UI owner");
                                    }
                                    Box::pin(async { Ok(None) })
                                },
                            )
                            .unwrap();
                    Box::pin(async { Ok(()) })
                }
            });
            let extension = crate::core::extensions::load_extension_from_factory(
                factory,
                &"/tmp".into(),
                Arc::new(crate::core::event_bus::EventBusController::new()),
                extension_runtime.clone(),
                &"/tmp/new-session-output".into(),
            )
            .await
            .unwrap();
            let loader = Arc::new(StaticResourceLoader {
                extensions: Some(crate::core::extensions::LoadExtensionsResult {
                    extensions: vec![extension],
                    errors: Vec::new(),
                    runtime: extension_runtime,
                }),
                ..Default::default()
            });
            let (mode, _terminal, _faux, _temp) = build_mode_with_loader(loader, None).await;
            mode_id.store(mode.ui_id.get(), Ordering::SeqCst);
            let _events = start(&mode).await;
            mode.submit(JsString::from("/new")).await.unwrap();
            let chat =
                crate::utils::ansi::strip_ansi(&JsString::join(mode.chat_container.borrow_mut().render(80), "\n"));
            // Append the clear notice only after the rebind renders the new session.
            assert!(chat.contains("extension new-session message"), "{chat:?}");
            assert!(chat.contains("\u{2713} New session started"), "{chat:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn compact_keeps_a_draft_typed_while_compaction_runs_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let extension_runtime = crate::core::extensions::create_extension_runtime();
            let factory: crate::core::extensions::ExtensionFactory = Arc::new({
                let entered = entered.clone();
                let release = release.clone();
                move |api| {
                    let entered = entered.clone();
                    let release = release.clone();
                    api.on_session_compaction_source(
                        move |_: crate::core::extensions::SessionCompactionSourceEvent,
                              _: crate::core::extensions::ExtensionContext|
                              -> crate::core::extensions::BoxFuture<
                            'static,
                            Result<Option<crate::core::extensions::SessionCompactionSourceResult>, HandlerError>,
                        > {
                            let entered = entered.clone();
                            let release = release.clone();
                            Box::pin(async move {
                                entered.notify_one();
                                release.notified().await;
                                Ok(None)
                            })
                        },
                    )
                    .unwrap();
                    Box::pin(async { Ok(()) })
                }
            });
            let extension = crate::core::extensions::load_extension_from_factory(
                factory,
                &"/tmp".into(),
                Arc::new(crate::core::event_bus::EventBusController::new()),
                extension_runtime.clone(),
                &"/tmp/held-compaction".into(),
            )
            .await
            .unwrap();
            let loader = Arc::new(StaticResourceLoader {
                extensions: Some(crate::core::extensions::LoadExtensionsResult {
                    extensions: vec![extension],
                    errors: Vec::new(),
                    runtime: extension_runtime,
                }),
                ..Default::default()
            });
            let (mode, _terminal, _faux, _temp) = build_mode_with_loader(loader, None).await;

            mode.editor()
                .borrow_mut()
                .set_text(&JsString::from("/compact"))
                .unwrap();
            let submit_mode = Rc::clone(&mode);
            let submission =
                tokio::task::spawn_local(async move { submit_mode.submit(JsString::from("/compact")).await });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("compaction should start");
            mode.editor()
                .borrow_mut()
                .set_text(&JsString::from("investigate the next step"))
                .unwrap();
            release.notify_one();
            tokio::time::timeout(Duration::from_secs(10), submission)
                .await
                .expect("compaction submit should finish")
                .expect("submit task")
                .unwrap();

            assert_eq!(mode.editor().borrow().get_text().unwrap(), "investigate the next step");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn builtin_command_separators_normalize_before_dispatch_and_keep_history_raw() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start_ui(&mode).await;

            mode.submit(JsString::from("/name\nRelease notes")).await.unwrap();
            assert_eq!(
                mode.session().session_manager().get_session_name(),
                Some(JsString::from("Release notes"))
            );
            assert_eq!(
                mode.default_editor.borrow().get_history(),
                vec![JsString::from("/name\nRelease notes")]
            );

            mode.submit(JsString::from("/name\tPatch notes")).await.unwrap();
            assert_eq!(
                mode.session().session_manager().get_session_name(),
                Some(JsString::from("Patch notes"))
            );
            assert_eq!(
                mode.default_editor.borrow().get_history(),
                vec![
                    JsString::from("/name\tPatch notes"),
                    JsString::from("/name\nRelease notes"),
                ]
            );

            mode.submit(JsString::from("/example\targs")).await.unwrap();
            assert_eq!(take_test_user_inputs(&mode), vec![JsString::from("/example\targs")]);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn renders_startup_screen_and_prompt_submission() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            let output = pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            assert!(output.contains("faux-1"));

            terminal.borrow_mut().send_input("hi");
            mode.ui.process_events();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "hi");
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            assert!(
                !mode.actions.borrow().is_empty(),
                "submit action must be queued after Enter"
            );
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("hello from faux")
            })
            .await;
            assert!(
                !mode.session().messages().is_empty(),
                "session must contain the prompt and response"
            );
            assert!(output.contains("hello from faux"));
            assert!(output.contains("hi"));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn loaded_resources_show_context_rules_and_skills() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let loader = Arc::new(StaticResourceLoader {
                skills: crate::core::resource_loader::LoadedSkills {
                    skills: vec![crate::core::skills::Skill {
                        name: JsString::from("commit"),
                        description: JsString::from("commit work"),
                        file_path: JsString::from("/tmp/skill/SKILL.md"),
                        base_dir: JsString::from("/tmp/skill"),
                        source_info: crate::core::source_info::SourceInfo {
                            path: JsString::from("/tmp/skill/SKILL.md"),
                            source: JsString::from("local"),
                            scope: crate::core::source_info::SourceScope::Project,
                            origin: crate::core::source_info::SourceOrigin::TopLevel,
                            base_dir: Some(JsString::from("/tmp/skill")),
                        },
                        disable_model_invocation: false,
                    }],
                    diagnostics: Vec::new(),
                },
                agents_files: crate::core::resource_loader::LoadedAgentsFiles {
                    agents_files: vec![crate::core::system_prompt::ContextFile {
                        path: JsString::from("/tmp/project/AGENTS.md"),
                        content: JsString::default(),
                    }],
                },
                rules_files: crate::core::resource_loader::LoadedRulesFiles {
                    rules_files: vec![crate::core::resource_loader::RuleFile {
                        path: JsString::from("/tmp/rules/01-identity.md"),
                        content: JsString::default(),
                    }],
                },
                ..StaticResourceLoader::default()
            }) as Arc<dyn crate::core::resource_loader::ResourceLoader>;
            let (mode, _terminal, _faux, _temp) = build_mode_with_loader(loader, None).await;
            let _events = start(&mode).await;
            mode.show_loaded_resources(false, false).unwrap();
            let rendered = pi_tui::utils::strip_terminal_sequences(JsString::join(
                mode.loaded_resources_container.borrow_mut().render(220),
                "\n",
            ));
            assert!(rendered.contains("[Context]"), "{rendered:?}");
            assert!(rendered.contains("AGENTS.md"), "{rendered:?}");
            assert!(rendered.contains("[User Rules]"), "{rendered:?}");
            assert!(rendered.contains("01-identity.md"), "{rendered:?}");
            assert!(rendered.contains("[Skills]"), "{rendered:?}");
            assert!(rendered.contains("commit"), "{rendered:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn bash_mode_executes_and_renders_command_output() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            terminal.borrow_mut().send_input("!printf bash-ok");
            terminal.borrow_mut().send_input("\r");
            let output = pump(&mode, &mut events, &terminal, |output| output.contains("bash-ok")).await;
            assert!(output.contains("printf bash-ok"));
            assert!(output.contains("bash-ok"));
        })
        .await;
}

#[test]
fn streaming_escape_aborts_compaction_before_turn_cancellation() {
    let compaction_aborted = Cell::new(false);
    let turn_cancelled = Cell::new(false);
    let consumed = InteractiveMode::dispatch_streaming_interrupt(
        true,
        true,
        || compaction_aborted.set(true),
        || turn_cancelled.set(true),
    );

    assert!(consumed);
    assert!(compaction_aborted.get());
    assert!(!turn_cancelled.get());

    let turn_cancelled = Cell::new(false);
    let consumed = InteractiveMode::dispatch_streaming_interrupt(true, false, || {}, || turn_cancelled.set(true));
    assert!(consumed);
    assert!(turn_cancelled.get());
}

#[tokio::test(flavor = "current_thread")]
async fn running_bash_warning_uses_the_interrupt_key_text() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let bash_mode = Rc::clone(&mode);
            let bash_task = tokio::task::spawn_local(async move {
                bash_mode.handle_bash_command("sleep 60".into(), false).await;
            });
            let started = tokio::time::timeout(Duration::from_secs(5), async {
                while !mode.session().is_bash_running() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .is_ok();
            if !started {
                mode.session().abort_bash();
                bash_task.abort();
                let _ = bash_task.await;
                panic!("bash command did not start");
            }

            mode.submit("!printf ignored".into()).await.unwrap();
            let rendered = chat_text(&mode);
            let expected_warning = js_format!(
                "A bash command is running. Press {} to cancel it first.",
                key_text("app.interrupt")
            );
            mode.session().abort_bash();
            bash_task.await.expect("bash command task");

            assert!(rendered.contains(&expected_warning), "{rendered:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_select_dialog_resolves_and_restores_editor() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            let ui = mode.ui_context();
            let selection = Rc::new(RefCell::new(None));
            let result = Rc::clone(&selection);
            let handle = tokio::task::spawn_local(async move {
                let value = ui
                    .select(
                        &JsString::from("Pick"),
                        &[JsString::from("one"), JsString::from("two")],
                        None,
                    )
                    .await
                    .expect("select result");
                *result.borrow_mut() = value;
            });
            for _ in 0..50 {
                mode.handle_ui_requests().await;
                let mounted = mode
                    .editor_container
                    .borrow()
                    .children()
                    .first()
                    .is_some_and(|child| !Rc::ptr_eq(child, &mode.editor_handle.borrow()));
                if mounted {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let selector = mode
                .editor_container
                .borrow()
                .children()
                .first()
                .cloned()
                .expect("selector mounted");
            selector.borrow_mut().handle_input(&JsString::from("\r"));
            for _ in 0..50 {
                mode.handle_ui_requests().await;
                if selection.borrow().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let _ = handle.await;
            assert_eq!(selection.borrow().as_ref(), Some(&JsString::from("one")));
            assert_eq!(mode.editor_container.borrow().children().len(), 1);
            let _ = pump(&mode, &mut events, &terminal, |_| true).await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_confirm_toggles_tool_output_without_closing() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.chat_container
                .borrow_mut()
                .add_child(component(ExpandableText::new(
                    || "collapsed tool output".into(),
                    || "expanded tool output".into(),
                    false,
                    0,
                    0,
                )));
            assert!(chat_text(&mode).contains("collapsed tool output"));

            let ui = mode.ui_context();
            let result = ui.confirm(&"Confirm".into(), &"Continue?".into(), None);
            mode.handle_ui_requests().await;
            let dialog = mode.ui.get_focused_component().unwrap();

            dialog.borrow_mut().handle_input(&"\x0f".into()); // Ctrl+O
            assert!(chat_text(&mode).contains("expanded tool output"));
            assert!(Rc::ptr_eq(&dialog, &mode.ui.get_focused_component().unwrap()));

            dialog.borrow_mut().handle_input(&"\x0f".into());
            assert!(chat_text(&mode).contains("collapsed tool output"));
            dialog.borrow_mut().handle_input(&"\r".into());
            assert!(result.await.unwrap());
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn timed_extension_dialogs_count_down_and_expire_without_input() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let editor = mode.ui.get_focused_component().unwrap();
            mode.editor().borrow_mut().set_text(&"original draft".into()).unwrap();
            let ui = mode.ui_context();
            let timeout = |millis| ExtensionUiDialogOptions {
                timeout: Some(millis),
                ..Default::default()
            };

            let input = ui.input(&"Timed input".into(), None, Some(&timeout(1_000.0)));
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            assert!(terminal.borrow().output().contains("Timed input (1s)"));

            let confirm = ui.confirm(&"Timed confirm".into(), &"Continue?".into(), Some(&timeout(3_000.0)));
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            assert!(terminal.borrow().output().contains("Continue? (3s)"));

            let select = ui.select(&"Timed select".into(), &["one".into()], Some(&timeout(2_000.0)));
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            assert!(terminal.borrow().output().contains("Timed select (2s)"));
            let select_dialog = mode.ui.get_focused_component().unwrap();
            terminal.borrow_mut().writes.clear();

            tokio::time::sleep(Duration::from_millis(1_050)).await;
            mode.poll_timers();
            mode.ui.flush_pending().unwrap();
            assert!(terminal.borrow().output().contains("Timed select (1s)"));
            assert!(Rc::ptr_eq(&select_dialog, &mode.ui.get_focused_component().unwrap()));
            assert_eq!(
                tokio::time::timeout(Duration::ZERO, input)
                    .await
                    .expect("covered input must expire")
                    .unwrap(),
                None
            );
            terminal.borrow_mut().writes.clear();

            tokio::time::sleep(Duration::from_millis(1_050)).await;
            mode.poll_timers();
            mode.ui.flush_pending().unwrap();
            assert!(terminal.borrow().output().contains("Continue? (1s)"));
            assert_eq!(
                tokio::time::timeout(Duration::ZERO, select)
                    .await
                    .expect("selector must expire")
                    .unwrap(),
                None
            );

            tokio::time::sleep(Duration::from_millis(1_050)).await;
            mode.poll_timers();
            mode.ui.flush_pending().unwrap();
            assert!(
                !tokio::time::timeout(Duration::ZERO, confirm)
                    .await
                    .expect("confirmation must expire")
                    .unwrap()
            );
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "original draft");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn question_other_pastes_screenshot_into_tool_content() {
    use pi_ai::providers::faux::{FauxContent, FauxResponseStep, faux_tool_call};
    use pi_ai::types::{ImageContent, Message, TextOrImageContent};
    use pi_js_compat::js_json as json;

    tokio::task::LocalSet::new().run_until(async {
        let (mode, terminal, faux, _temp) = build_mode_with_loader(StaticResourceLoader::new(), Some(vec!["ask_questions".into()])).await;
        let mut events = start(&mode).await;
        let image = ImageContent::new("aW1hZ2U=", "image/png");
        *mode.ui_shared.question_clipboard_image.lock().unwrap() = Some(image.clone());
        let call = faux_tool_call("ask_questions", json!({"blocking":true,"questions":[{"question":"What do you see?","options":[{"label":"Blue"},{"label":"Red"}]}]}).into_object().unwrap(), Some("screenshot".into()));
        let mut assistant = faux_assistant_message(FauxContent::Blocks(vec![call]), Default::default());
        assistant.stop_reason = pi_ai::types::StopReason::ToolUse;
        let captured = Arc::new(Mutex::new(None));
        let output = captured.clone();
        faux.set_responses(vec![assistant.into(), FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            let output = output.clone();
            Box::pin(async move {
                *output.lock().unwrap() = context.messages.iter().find_map(|message| match message {
                    Message::ToolResult(result) if result.tool_call_id == "screenshot" => Some(result.content.clone()),
                    _ => None,
                });
                Ok(faux_assistant_message("Received screenshot", Default::default()))
            })
        }))]);
        let session = mode.session();
        let running = tokio::task::spawn_local(async move { session.prompt("Ask for a screenshot", PromptOptions::default()).await });
        pump(&mode, &mut events, &terminal, |output| output.contains("What do you see?")).await;
        for key in ["\x1b[B", "\x1b[B", "\r", "\x16"] {
            terminal.borrow_mut().send_input(key);
            mode.ui.process_events();
        }
        mode.ui.render_now().unwrap();
        assert!(terminal.borrow().output().contains("[image 1]"));
        terminal.borrow_mut().send_input("\r");
        mode.ui.process_events();
        pump(&mode, &mut events, &terminal, |output| output.contains("Received screenshot")).await;
        running.await.unwrap().unwrap();
        let content = captured.lock().unwrap().take().expect("tool result sent to model");
        assert!(content.contains(&TextOrImageContent::Image(image)));
        assert!(content.iter().any(|block| matches!(block, TextOrImageContent::Text(text) if text.text.contains("What do you see? → [image 1]"))));
        mode.stop().unwrap();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn supervisor_answer_closes_visible_and_covered_questions_before_render() {
    use crate::core::extensions::types::ContextTool;
    use crate::core::session_control_db::{
        SupervisorReplyRoute, claim_next_supervisor_request, complete_supervisor_request,
    };
    use crate::core::tools::ask_questions::AskQuestionsTool;
    use pi_coding_agent_core::supervisor::mail::send_supervisor_reply;
    use pi_js_compat::js_json as json;

    tokio::task::LocalSet::new()
            .run_until(async {
                let settings = SettingsManager::in_memory(
                    json!({"supervisor":{"sessionId":"test-supervisor"}}).into_object().unwrap(),
                    SettingsManagerCreateOptions::default(),
                );
                let (mode, terminal, _faux, _temp) =
                    build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
                let mut events = start(&mode).await;
                let editor = mode.ui.get_focused_component().unwrap();
                mode.editor().borrow_mut().set_text(&"original draft".into()).unwrap();
                let context = mode.session().extension_runner().create_context();
                let db = context.control_db_path().unwrap().unwrap();
                let ui = context.ui().unwrap();
                let claim = JsString::from("test-supervisor-worker");

                for (request_id, prompt, covered) in [
                    ("visible", "Which color?", false),
                    ("covered", "Which shade?", true),
                ] {
                    terminal.borrow_mut().writes.clear();
                    let running = tokio::spawn(AskQuestionsTool::new().execute(
                        request_id.into(),
                        json!({"blocking":true,"questions":[{"question":prompt,"options":[{"label":"Blue"},{"label":"Red"}]}]}),
                        None,
                        None,
                        Some(context.clone()),
                        None,
                    ));
                    pump(&mode, &mut events, &terminal, |output| output.contains(prompt)).await;
                    let request = claim_next_supervisor_request(&db, &claim).unwrap().unwrap();
                    let route: SupervisorReplyRoute = json::from_value(request.reply_to.as_ref().unwrap()).unwrap();
                    assert_eq!(route.request_id, request_id);

                    let cover = covered.then(|| ui.input(&"Unrelated input".into(), None, None));
                    mode.handle_ui_requests().await;
                    let top = mode.ui.get_focused_component().unwrap();
                    mode.ui.render_now().unwrap();
                    if covered {
                        assert!(terminal.borrow().output().contains("Unrelated input"));
                    }

                    let response = json!({"kind":"answer","answers":{(prompt):{"answer":"Blue","reason":"evidence"}}});
                    complete_supervisor_request(&db, request.id, &claim, &response).unwrap();
                    let reply = json!({"requestKind":"question","response":response}).into_object().unwrap();
                    send_supervisor_reply(&db, &"test-supervisor".into(), &route, &reply).unwrap();
                    let result = tokio::time::timeout(Duration::from_secs(5), running)
                        .await
                        .expect("Supervisor answer settled")
                        .unwrap()
                        .unwrap();
                    assert_eq!(
                        result.details.unwrap()["answers"],
                        json!({(prompt):"Blue (Supervisor: evidence)"})
                    );

                    mode.handle_ui_requests().await;
                    mode.ui.render_now().unwrap();
                    if let Some(cover) = cover {
                        assert!(Rc::ptr_eq(&top, &mode.ui.get_focused_component().unwrap()));
                        terminal.borrow_mut().send_input("unrelated answer");
                        terminal.borrow_mut().send_input("\r");
                        mode.ui.process_events();
                        assert_eq!(cover.await.unwrap(), Some("unrelated answer".into()));
                        mode.ui.render_now().unwrap();
                    }
                    assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
                    assert_eq!(mode.editor().borrow().get_text().unwrap(), "original draft");
                }
                mode.stop().unwrap();
            })
            .await;
}

fn signal_dialog_options(controller: &pi_js_compat::abort::AbortController) -> ExtensionUiDialogOptions {
    ExtensionUiDialogOptions {
        signal: Some(controller.signal()),
        ..Default::default()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn extension_dialog_signal_already_aborted_resolves_without_showing() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let editor = mode.ui.get_focused_component().unwrap();
            let ui = mode.ui_context();
            let controller = pi_js_compat::abort::AbortController::new();
            controller.abort(None);
            let options = signal_dialog_options(&controller);

            let select = ui.select(&"Pick".into(), &["one".into()], Some(&options));
            let confirm = ui.confirm(&"Confirm".into(), &"Continue?".into(), Some(&options));
            let input = ui.input(&"Input".into(), None, Some(&options));
            let (select, confirm, input) = tokio::join!(
                tokio::time::timeout(Duration::ZERO, select),
                tokio::time::timeout(Duration::ZERO, confirm),
                tokio::time::timeout(Duration::ZERO, input),
            );
            assert_eq!(
                select
                    .expect("already-aborted select must resolve immediately")
                    .unwrap(),
                None
            );
            assert!(
                !confirm
                    .expect("already-aborted confirm must resolve immediately")
                    .unwrap()
            );
            assert_eq!(
                input.expect("already-aborted input must resolve immediately").unwrap(),
                None
            );
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            assert!(Rc::ptr_eq(&editor, &mode.editor_container.borrow().children()[0]));
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_dialog_signal_cancels_open_and_covered_dialogs() {
    use pi_js_compat::abort::AbortController;

    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let editor = mode.ui.get_focused_component().unwrap();
            mode.editor().borrow_mut().set_text(&"original draft".into()).unwrap();
            let ui = mode.ui_context();

            let select_abort = AbortController::new();
            let select = ui.select(
                &"Pick".into(),
                &["one".into()],
                Some(&signal_dialog_options(&select_abort)),
            );
            mode.handle_ui_requests().await;
            let select_dialog = mode.ui.get_focused_component().unwrap();
            assert!(!Rc::ptr_eq(&editor, &select_dialog));

            let input_abort = AbortController::new();
            let input = ui.input(&"Input".into(), None, Some(&signal_dialog_options(&input_abort)));
            mode.handle_ui_requests().await;
            let input_dialog = mode.ui.get_focused_component().unwrap();
            assert!(!Rc::ptr_eq(&select_dialog, &input_dialog));
            input_dialog.borrow_mut().handle_input(&"partial answer".into());

            let confirm_abort = AbortController::new();
            let confirm = ui.confirm(
                &"Confirm".into(),
                &"Continue?".into(),
                Some(&signal_dialog_options(&confirm_abort)),
            );
            mode.handle_ui_requests().await;
            let confirm_dialog = mode.ui.get_focused_component().unwrap();
            assert!(!Rc::ptr_eq(&input_dialog, &confirm_dialog));

            input_abort.abort(None);
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&confirm_dialog, &mode.ui.get_focused_component().unwrap()));
            assert_eq!(
                tokio::time::timeout(Duration::ZERO, input)
                    .await
                    .expect("covered input must cancel")
                    .unwrap(),
                None
            );

            tokio::task::spawn_blocking(move || confirm_abort.abort(None))
                .await
                .unwrap();
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&select_dialog, &mode.ui.get_focused_component().unwrap()));
            assert!(
                !tokio::time::timeout(Duration::ZERO, confirm)
                    .await
                    .expect("open confirm must cancel")
                    .unwrap()
            );

            select_abort.abort(None);
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            assert!(Rc::ptr_eq(&editor, &mode.editor_container.borrow().children()[0]));
            assert_eq!(
                tokio::time::timeout(Duration::ZERO, select)
                    .await
                    .expect("open selector must cancel")
                    .unwrap(),
                None
            );
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "original draft");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_dialog_signal_respects_queue_and_settlement_order() {
    use pi_js_compat::abort::AbortController;

    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let ui = mode.ui_context();
            let editor = mode.ui.get_focused_component().unwrap();

            let queued_abort = AbortController::new();
            let queued = ui.confirm(
                &"Queued".into(),
                &"Continue?".into(),
                Some(&signal_dialog_options(&queued_abort)),
            );
            queued_abort.abort(None);
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            assert!(
                !tokio::time::timeout(Duration::ZERO, queued)
                    .await
                    .expect("queued confirmation must cancel")
                    .unwrap()
            );

            let previous_abort = AbortController::new();
            let selected = ui.confirm(
                &"First".into(),
                &"Continue?".into(),
                Some(&signal_dialog_options(&previous_abort)),
            );
            mode.handle_ui_requests().await;
            mode.ui
                .get_focused_component()
                .unwrap()
                .borrow_mut()
                .handle_input(&"\r".into());
            assert!(selected.await.unwrap());

            let active_abort = AbortController::new();
            let active = ui.confirm(
                &"Second".into(),
                &"Continue?".into(),
                Some(&signal_dialog_options(&active_abort)),
            );
            mode.handle_ui_requests().await;
            let active_dialog = mode.ui.get_focused_component().unwrap();
            previous_abort.abort(None);
            mode.handle_ui_requests().await;
            assert!(Rc::ptr_eq(&active_dialog, &mode.ui.get_focused_component().unwrap()));

            // A signal can fire before the TUI drains its request queue. A later Enter must not confirm.
            active_abort.abort(None);
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            mode.handle_ui_requests().await;
            assert!(
                !tokio::time::timeout(Duration::ZERO, active)
                    .await
                    .expect("aborted confirmation must cancel")
                    .unwrap()
            );
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            mode.stop().unwrap();
        })
        .await;
}

struct StaticWidget;

struct DisposableWidget(Arc<std::sync::atomic::AtomicUsize>);

impl ExtensionUiComponent for DisposableWidget {
    fn render(&self, _width: usize) -> Vec<JsString> {
        vec![JsString::from("disposable widget")]
    }

    fn dispose(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl ExtensionUiComponent for StaticWidget {
    fn render(&self, _width: usize) -> Vec<JsString> {
        vec![JsString::from("custom widget")]
    }

    fn wants_input(&self) -> bool {
        false
    }
}

#[tokio::test(flavor = "current_thread")]
async fn extension_string_widgets_truncate_at_ten_lines() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let lines: Vec<String> = (0..12).map(|index| format!("line-{index}")).collect();
            mode.ui_sender
                .send(UiRequest::SetWidget {
                    key: JsString::from("status"),
                    content: Some(lines.into_iter().map(JsString::from).collect::<Vec<_>>()),
                    placement: WidgetPlacement::AboveEditor,
                })
                .expect("widget request");
            mode.handle_ui_requests().await;
            let rendered = JsString::join(mode.widget_container_above.borrow_mut().render(80), "\n");
            assert!(rendered.contains("line-0"), "{rendered:?}");
            assert!(rendered.contains("line-9"), "{rendered:?}");
            assert!(!rendered.contains("line-10"), "{rendered:?}");
            assert!(rendered.contains("... (widget truncated)"), "{rendered:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_string_widgets_omit_blank_entries() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let lines = ["First", "", " \t", "Second\n\nThird", ""].map(JsString::from);
            mode.ui_context()
                .set_widget(
                    &"summary".into(),
                    Some(&lines),
                    Some(&ExtensionWidgetOptions {
                        placement: Some(WidgetPlacement::BelowEditor),
                    }),
                )
                .unwrap();
            mode.handle_ui_requests().await;
            assert_eq!(
                mode.widget_container_below.borrow_mut().render(10),
                [" First    ", " Second   ", "          ", " Third    "].map(JsString::from),
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_component_widgets_render_factory_components() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let factory: ExtensionUiComponentFactory = Arc::new(|_context| Box::new(StaticWidget));
            mode.ui_sender
                .send(UiRequest::SetWidgetComponent {
                    key: JsString::from("custom"),
                    content: Some(factory),
                    placement: WidgetPlacement::AboveEditor,
                })
                .expect("widget request");
            mode.handle_ui_requests().await;
            let rendered = JsString::join(mode.widget_container_above.borrow_mut().render(80), "\n");
            assert!(rendered.contains("custom widget"), "{rendered:?}");

            mode.ui_sender
                .send(UiRequest::SetWidgetComponent {
                    key: JsString::from("custom"),
                    content: None,
                    placement: WidgetPlacement::BelowEditor,
                })
                .expect("widget removal");
            mode.handle_ui_requests().await;
            let rendered = JsString::join(mode.widget_container_above.borrow_mut().render(80), "\n");
            assert!(!rendered.contains("custom widget"), "{rendered:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn replayed_question_replies_enter_history_as_displayed() {
    tokio::task::LocalSet::new()
            .run_until(async {
                let (mode, _terminal, _faux, _temp) = build_mode().await;
                let text = JsString::from(
                    "From:\n- agent: main\n\nMessage:\nUser answered questions (request request-123):\n- Preferred model? \u{2192} Kimi",
                );
                let message = AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text(text),
                    input_source: None,
                    provider_native: None,
                    timestamp: 1000.0,
                });
                mode.add_message_to_chat(&message, true);
                // Add the compacted text to editor history.
                let history: Vec<_> = mode.default_editor.borrow().get_history().to_vec();
                assert_eq!(
                    history,
                    [JsString::from("User answered questions:\n- Preferred model? \u{2192} Kimi")]
                );
            })
            .await;
}

#[tokio::test(flavor = "current_thread")]
async fn widgets_above_the_editor_render_through_their_own_region() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            let factory: ExtensionUiComponentFactory = Arc::new(|_context| Box::new(StaticWidget));
            mode.ui_sender
                .send(UiRequest::SetWidgetComponent {
                    key: JsString::from("custom"),
                    content: Some(factory),
                    placement: WidgetPlacement::AboveEditor,
                })
                .expect("widget request");
            pump(&mode, &mut events, &terminal, |output| output.contains("custom widget")).await;
            let widget = match mode.interaction.extension_widgets_above.borrow().values().next() {
                Some(ExtensionWidget::Component(component)) => Rc::clone(component),
                _ => panic!("component widget is mounted"),
            };
            // The root layout places the above-editor widget region, so the request stays region-local.
            assert!(mode.ui.request_component_render(&widget).unwrap());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_widget_replacement_disposes_before_constructing_new_widget() {
    struct Widget(Arc<Mutex<Vec<&'static str>>>);
    impl ExtensionUiComponent for Widget {
        fn render(&self, _width: usize) -> Vec<JsString> {
            vec!["widget".into()]
        }
        fn dispose(&self) {
            self.0.lock().unwrap().push("disposed");
        }
    }
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let log = Arc::new(Mutex::new(Vec::new()));
            for _ in 0..2 {
                let events = Arc::clone(&log);
                mode.ui_sender
                    .send(UiRequest::SetWidgetComponent {
                        key: "lifetime".into(),
                        placement: WidgetPlacement::AboveEditor,
                        content: Some(Arc::new(move |_| {
                            events.lock().unwrap().push("constructed");
                            Box::new(Widget(Arc::clone(&events)))
                        })),
                    })
                    .unwrap();
                mode.handle_ui_requests().await;
            }
            assert_eq!(*log.lock().unwrap(), vec!["constructed", "disposed", "constructed"]);
            mode.clear_extension_widgets();
            assert_eq!(
                *log.lock().unwrap(),
                vec!["constructed", "disposed", "constructed", "disposed"]
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_component_targeted_refresh_preserves_unrelated_render_state() {
    struct Widget(Arc<Mutex<(JsString, usize)>>);
    impl ExtensionUiComponent for Widget {
        fn render(&self, _width: usize) -> Vec<JsString> {
            let mut state = self.0.lock().unwrap();
            state.1 += 1;
            vec![state.0.clone()]
        }
        fn render_identity(&self) -> usize {
            Arc::as_ptr(&self.0) as usize
        }
    }
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let changed = Arc::new(Mutex::new((JsString::from("widget before"), 0)));
            let unrelated = Arc::new(Mutex::new((JsString::from("unrelated row"), 0)));
            for (key, state) in [("target", Arc::clone(&changed)), ("other", Arc::clone(&unrelated))] {
                mode.ui_sender
                    .send(UiRequest::SetWidgetComponent {
                        key: key.into(),
                        content: Some(Arc::new(move |_| Box::new(Widget(Arc::clone(&state))))),
                        placement: WidgetPlacement::AboveEditor,
                    })
                    .unwrap();
            }
            mode.handle_ui_requests().await;
            let widgets: Vec<_> = mode
                .interaction
                .extension_widgets_above
                .borrow()
                .values()
                .filter_map(|widget| match widget {
                    ExtensionWidget::Component(component) => Some(Rc::clone(component)),
                    _ => None,
                })
                .collect();
            mode.ui.clear();
            for widget in &widgets {
                mode.ui.add_child(Rc::clone(widget));
            }
            mode.ui.start().unwrap();
            mode.ui.flush_pending().unwrap();
            let region = mode.ui.create_render_region(Rc::clone(&widgets[0])).unwrap();
            region.place(pi_tui::tui::RenderRegionRect {
                row: 0,
                col: 0,
                width: 80,
                height: 1,
            });
            let before = unrelated.lock().unwrap().1;
            changed.lock().unwrap().0 = "widget changed".into();
            terminal.borrow_mut().writes.clear();
            mode.extension_factory_context()
                .tui
                .request_component_render(Arc::as_ptr(&changed) as usize);
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            assert_eq!(
                unrelated.lock().unwrap().1,
                before,
                "target refresh must not render another component"
            );
            assert!(JsString::join(terminal.borrow().writes.clone(), "\n").contains("widget changed"));
            mode.ui.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn set_theme_object_installs_the_instance() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let theme = std::sync::Arc::new(
                crate::modes::interactive::theme::load_theme_from_path(
                    &js_path(
                        &Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"))
                            .join("theme")
                            .join("light.json"),
                    ),
                    None,
                )
                .expect("light theme"),
            );
            let result = mode.set_theme_instance(std::sync::Arc::clone(&theme));
            assert!(result.success, "{result:?}");
            assert!(std::sync::Arc::ptr_eq(
                &crate::modes::interactive::theme::current_theme(),
                &theme
            ));
        })
        .await;
}

async fn open_settings(
    mode: &Rc<InteractiveMode>,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent>,
    terminal: &Rc<RefCell<CaptureTerminal>>,
) {
    terminal.borrow_mut().send_input("/settings");
    mode.ui.process_events();
    terminal.borrow_mut().send_input("\r");
    mode.ui.process_events();
    for _ in 0..100 {
        mode.drain_actions().await;
        mode.handle_ui_requests().await;
        mode.ui.flush_pending().unwrap();
        let mounted = mode
            .editor_container
            .borrow()
            .children()
            .first()
            .is_some_and(|child| !Rc::ptr_eq(child, &mode.editor_handle.borrow()));
        if mounted {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let _ = pump(mode, events, terminal, |_| true).await;
    assert!(
        mode.editor_container
            .borrow()
            .children()
            .first()
            .is_some_and(|child| !Rc::ptr_eq(child, &mode.editor_handle.borrow())),
        "settings selector must be mounted"
    );
}

fn activate_setting(mode: &Rc<InteractiveMode>, terminal: &Rc<RefCell<CaptureTerminal>>, label: &str) {
    for _ in 0..64 {
        terminal.borrow_mut().send_input("\u{7f}");
    }
    mode.ui.process_events();
    terminal.borrow_mut().send_input(label);
    mode.ui.process_events();
    terminal.borrow_mut().send_input("\r");
    mode.ui.process_events();
}

/// Reads `settings.json` after persisting queued writes. Releasing the settings guard drains
/// writes on a background thread, so a plain read races that thread.
fn settings_file(mode: &InteractiveMode, agent_dir: &Path) -> serde_json::Value {
    mode.session().settings_manager().flush();
    let path = agent_dir.join("settings.json");
    let content = std::fs::read_to_string(&path).expect("settings.json must be written");
    serde_json::from_str(&content).expect("settings.json must be valid JSON")
}

#[tokio::test(flavor = "current_thread")]
async fn settings_selector_updates_http_timeout_and_writes_settings_file() {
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
            open_settings(&mode, &mut events, &terminal).await;

            activate_setting(&mode, &terminal, "HTTP idle timeout");
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("HTTP idle timeout: disabled")
            })
            .await;
            assert!(output.contains("HTTP idle timeout: disabled"));

            let value = settings_file(&mode, agent_dir.path());
            assert_eq!(value.get("httpIdleTimeoutMs"), Some(&serde_json::json!(0)));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn settings_theme_preview_renders_and_confirm_persists() {
    tokio::task::LocalSet::new()
        .run_until(async {
            init_dark_theme();
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            std::fs::write(agent_dir.path().join("settings.json"), r#"{"quietStartup":true}"#).unwrap();
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, terminal, _faux, _temp) =
                build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            assert!(wait_for_terminal_text(&terminal, "faux-1").await, "startup");

            terminal.borrow_mut().send_read(b"/settings\r");
            assert!(wait_for_terminal_text(&terminal, "Auto-compact").await, "settings list");
            terminal.borrow_mut().send_read(b"Theme\r");
            assert!(wait_for_terminal_text(&terminal, "→ dark").await, "theme submenu");

            terminal.borrow_mut().writes.clear();
            terminal.borrow_mut().send_read(b"\x1b[B");
            assert!(wait_for_terminal_text(&terminal, "→ light").await, "light highlighted");
            let previewed_light = terminal
                .borrow()
                .writes
                .iter()
                .any(|write| write.contains("\x1b[38;2;90;128;128m→ light"));
            assert!(
                settings_file(&mode, agent_dir.path()).get("theme").is_none(),
                "preview must not save"
            );

            terminal.borrow_mut().writes.clear();
            terminal.borrow_mut().send_read(b"\x1b[A\r");
            let returned_to_list =
                wait_for_terminal_text(&terminal, "Type to search · Enter/Space to change · Esc to cancel").await;
            let applied_dark = terminal
                .borrow()
                .writes
                .iter()
                .any(|write| write.contains("\x1b[38;2;138;190;183mTheme "));
            mode.shutdown_requested.set(true);
            let confirmation = tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .expect("interactive shutdown");

            assert!(
                previewed_light,
                "highlight must render the light accent; after confirmation: {confirmation:?}"
            );
            confirmation
                .expect("confirmation must not panic")
                .expect("interactive result");
            assert!(returned_to_list, "confirmation must return to the settings list");
            assert!(applied_dark, "settings list must render the dark accent");
            assert_eq!(settings_file(&mode, agent_dir.path())["theme"], "dark");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn trust_selector_saves_decision_and_reports_status() {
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

            terminal.borrow_mut().send_input("/trust");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| output.contains("Project trust")).await;
            assert!(output.contains("Project trust"));

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Saved trust decision: trusted.")
            })
            .await;
            assert!(output.contains("Saved trust decision: trusted. Restart pi for this to take effect."));

            let session_cwd = mode.session().cwd().to_owned();
            let session_agent_dir = mode.session().agent_dir().to_owned();
            let store = crate::core::trust_manager::ProjectTrustStore::new(&session_agent_dir).expect("trust store");
            let entry = store
                .get_entry(&session_cwd)
                .expect("trust entry read")
                .expect("saved trust entry");
            assert_eq!(
                entry.decision,
                crate::core::trust_manager::ProjectTrustDecision::Trusted
            );
        })
        .await;
}

type GrantCalls = Arc<Mutex<Vec<(JsString, Value)>>>;

async fn build_grants_mode(
    network_available: bool,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    tempfile::TempDir,
    GrantCalls,
) {
    use serde_json::json;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&calls);
    let provider: crate::bundled_extensions::session_grants::GrantProvider = Arc::new(move |session, fields| {
        observed.lock().unwrap().push((session, fields.clone()));
        Box::pin(async move {
            Ok(match (fields["source"].as_str(), fields["action"].as_str()) {
                (Some("broker"), Some("list")) => {
                    json!({"status":"ok","grants":[{"scope":"mysql:prod","label":"Production","grantedAt":22}]})
                }
                (Some("network"), Some("list")) if network_available => {
                    json!({"status":"ok","rules":[{"id":3,"destination":{"kind":"host","host":"example.org"},"port":443,"protocol":"tcp"}]})
                }
                (Some("network"), Some("list")) => json!({"status":"unavailable"}),
                (Some("broker"), Some("revoke")) => json!({"status":"ok","scopes":["mysql:prod"]}),
                (Some("network"), Some("revoke")) => json!({"status":"ok","removed":1}),
                _ => panic!("unexpected grant request {fields}"),
            })
        })
    });
    let runtime = crate::core::extensions::create_extension_runtime();
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let result = crate::bundled_extensions::session_grants::register_with_provider(api, Arc::clone(&provider));
        Box::pin(async move { result })
    });
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"/tmp/grants-extension".into(),
    )
    .await
    .unwrap();
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(crate::core::extensions::LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    });
    let (mode, terminal, _faux, temp) = build_mode_with_loader(loader, None).await;
    (mode, terminal, temp, calls)
}

async fn exercise_grants_command(network_available: bool, navigation: &[&str], expected: Vec<Value>) {
    let (mode, terminal, _temp, calls) = build_grants_mode(network_available).await;
    let mut events = start(&mode).await;
    terminal.borrow_mut().send_input("/grants");
    mode.ui.process_events();
    terminal.borrow_mut().send_input("\r");
    mode.ui.process_events();
    let network_text = if network_available {
        "Revoke all grants"
    } else {
        "Network: not available"
    };
    let output = pump(&mode, &mut events, &terminal, |output| output.contains(network_text)).await;
    assert!(output.contains("Broker: mysql:prod (Production)"), "{output:?}");
    assert!(output.contains(network_text), "{output:?}");
    if network_available {
        assert!(output.contains("Network #3:"), "{output:?}");
    }
    for key in navigation {
        terminal.borrow_mut().send_input(key);
        mode.ui.process_events();
    }
    terminal.borrow_mut().send_input("\r");
    mode.ui.process_events();
    let output = pump(&mode, &mut events, &terminal, |output| {
        output.contains("Session grants revoked") && calls.lock().unwrap().len() == expected.len()
    })
    .await;
    assert!(output.contains("Session grants revoked"), "{output:?}");
    let calls = calls.lock().unwrap();
    assert_eq!(
        calls.iter().map(|(_, fields)| fields.clone()).collect::<Vec<_>>(),
        expected
    );
    assert!(
        calls
            .iter()
            .all(|(session, _)| session == mode.session().session_manager().get_session_id())
    );
}

#[tokio::test(flavor = "current_thread")]
async fn grants_command_lists_sources_and_revokes_selected_scope() {
    use serde_json::json;
    tokio::task::LocalSet::new()
        .run_until(exercise_grants_command(
            false,
            &[],
            vec![
                json!({"action":"list","source":"broker"}),
                json!({"action":"list","source":"network"}),
                json!({"action":"revoke","source":"broker","scope":"mysql:prod"}),
            ],
        ))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn grants_command_revokes_all_sources() {
    use serde_json::json;
    let down = "\u{1b}[B";
    tokio::task::LocalSet::new()
        .run_until(exercise_grants_command(
            true,
            &[down, down, down, down],
            vec![
                json!({"action":"list","source":"broker"}),
                json!({"action":"list","source":"network"}),
                json!({"action":"revoke","source":"broker"}),
                json!({"action":"revoke","source":"network"}),
            ],
        ))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn sandbox_selector_closes_when_project_save_is_rejected() {
    tokio::task::LocalSet::new()
        .run_until(async {
            init_dark_theme();
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions {
                    project_trusted: Some(false),
                },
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

            mode.show_sandbox_selector();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Sandbox profiles")
            })
            .await;
            terminal.borrow_mut().send_input("\t");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Project is not trusted; refusing to write project settings")
            })
            .await;

            assert!(output.contains("Project is not trusted; refusing to write project settings"));
            let editor = JsString::join(mode.editor_container.borrow_mut().render(100), "\n");
            assert!(!editor.contains("Sandbox profiles"), "{editor:?}");
            assert!(!chat_text(&mode).contains("Saved sandbox profile"));
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn sandbox_selector_saves_profile_and_updates_bwrap_status() {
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

            mode.show_sandbox_selector();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Sandbox profiles")
            })
            .await;
            terminal.borrow_mut().send_input("\u{1b}[B");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Saved sandbox profile full-access to global scope.")
            })
            .await;
            assert!(output.contains("Saved sandbox profile full-access to global scope."));

            let value = settings_file(&mode, agent_dir.path());
            assert_eq!(value.get("sandboxProfile"), Some(&serde_json::json!("full-access")));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn approval_selector_closes_when_project_save_is_rejected() {
    tokio::task::LocalSet::new()
        .run_until(async {
            init_dark_theme();
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions {
                    project_trusted: Some(false),
                },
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

            mode.show_approval_selector();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Approval presets")
            })
            .await;
            terminal.borrow_mut().send_input("\t");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Project is not trusted; refusing to write project settings")
            })
            .await;

            assert!(output.contains("Project is not trusted; refusing to write project settings"));
            let editor = JsString::join(mode.editor_container.borrow_mut().render(100), "\n");
            assert!(!editor.contains("Approval presets"), "{editor:?}");
            assert!(!chat_text(&mode).contains("Saved approval preset"));
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn approval_selector_saves_preset_and_reports_status() {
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

            mode.show_approval_selector();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Approval presets")
            })
            .await;
            terminal.borrow_mut().send_input("\u{1b}[A");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Saved approval preset to global settings.")
            })
            .await;
            assert!(output.contains("Saved approval preset to global settings."));
            assert!(!output.contains("Restart pi"), "{output:?}");
            // The running session applies the saved preset at once.
            assert_eq!(
                mode.settings(SettingsManager::get_approval_policy),
                crate::core::permissions::policy::ApprovalPolicy::Never
            );

            let value = settings_file(&mode, agent_dir.path());
            assert_eq!(value.get("approvalPreset"), Some(&serde_json::json!("never-ask-deny")));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn gap_interactive_resume_uses_caught_cwd_issue_after_transcript_changes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, temp) = build_mode().await;
            let file = temp.path().join("resume.jsonl");
            let original_cwd = temp.path().join("original-missing");
            let changed_cwd = temp.path().join("changed-missing");
            let header = |cwd: &Path| {
                format!(
                    "{}\n",
                    serde_json::json!({
                        "type": "session", "version": 3, "id": "resume-id",
                        "timestamp": "2025-01-01T00:00:00.000Z", "cwd": cwd
                    })
                )
            };
            std::fs::write(&file, header(&original_cwd)).unwrap();
            let changed_header = header(&changed_cwd);
            mode.runtime.set_host_transition_executor(Some(Arc::new({
                let file = file.clone();
                move |transition| {
                    let file = file.clone();
                    let changed_header = changed_header.clone();
                    tokio::task::spawn_local(async move {
                        // Publish the real switch error, then rewrite before its awaiting UI task can run.
                        transition.await;
                        std::fs::write(file, changed_header).unwrap();
                    });
                    Ok(())
                }
            })));
            let prior_session = mode.session().session_id();
            let prior_cwd = mode.cwd();
            let resume = tokio::task::spawn_local({
                let mode = mode.clone();
                let path = js_path(&file);
                async move { mode.handle_resume_session(&path, None).await.unwrap() }
            });
            let (title, message, respond) = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let request = mode.ui_requests.borrow_mut().as_mut().unwrap().try_recv();
                    match request {
                        Ok(UiRequest::Confirm {
                            title,
                            message,
                            respond,
                            ..
                        }) => break (title, message, respond),
                        Ok(_) => panic!("unexpected resume UI request"),
                        Err(std::sync::mpsc::TryRecvError::Empty) => tokio::task::yield_now().await,
                        Err(error) => panic!("resume UI closed: {error}"),
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), header(&changed_cwd));
            assert_eq!(title, "Session cwd not found");
            let expected = js_format!(
                "cwd from session file does not exist\n{}\n\ncontinue in current cwd\n{}",
                js_path(&original_cwd),
                prior_cwd
            );
            assert_eq!(message, expected);
            respond.send(false).unwrap();
            let result = tokio::time::timeout(Duration::from_secs(5), resume)
                .await
                .unwrap()
                .unwrap();
            assert!(result.cancelled);
            assert_eq!(mode.session().session_id(), prior_session);
            assert_eq!(mode.cwd(), prior_cwd);
            let chat = chat_text(&mode);
            assert!(chat.contains("Resume cancelled"), "{chat:?}");
            assert!(!chat.contains("Resumed session"), "{chat:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn resume_open_elsewhere_error_is_returned_before_current_session_teardown() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, temp) = build_mode().await;
            let cwd = mode.session().cwd().to_owned();
            let control_db_path = mode
                .session()
                .session_manager()
                .get_metadata_control_db_path()
                .cloned()
                .expect("session control database path");
            let target_dir = temp.path().join("open-elsewhere");
            std::fs::create_dir(&target_dir).unwrap();
            let target_dir = js_path(&target_dir);
            let mut target = SessionManager::create(&cwd, Some(&target_dir), None).unwrap();
            target
                .set_metadata_control_db_path(Some(&control_db_path), Default::default())
                .unwrap();
            target.persist_for_recovery().unwrap();
            let target_id = target.get_session_id().clone();
            let target_file = target.get_session_file().unwrap().clone();

            let mut other_runtime = crate::core::runtime_process::read_process_identity(std::process::id()).unwrap();
            other_runtime.incarnation = Some("other-runtime".into());
            let recipient = crate::core::session_control_db::RuntimeMailboxAddress {
                session_id: target_id,
                agent_id: None,
            };
            crate::core::session_control_db::register_runtime_mailbox_listener(
                &control_db_path,
                &recipient,
                std::process::id(),
                None,
                crate::core::session_control_db::RuntimeMailboxRegistrationOptions {
                    runtime_instance_id: Some(serde_json::to_string(&other_runtime).unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();

            let prior_session_id = mode.session().session_id();
            let error = match mode.handle_resume_session(&target_file, None).await {
                Ok(_) => panic!("resume should reject a session open in another runtime"),
                Err(error) => error,
            };
            assert!(
                error
                    .original
                    .as_ref()
                    .and_then(|source| source.downcast_ref::<ControlDbError>())
                    .is_some_and(|source| source.kind() == ControlDbErrorKind::SessionOpenElsewhere)
            );
            assert_eq!(mode.session().session_id(), prior_session_id);
            mode.stop().unwrap();
        })
        .await;
}

fn write_resume_test_session(cwd: &JsString, session_dir: &JsString, interrupted: bool) -> JsString {
    let mut target = SessionManager::create(cwd, Some(session_dir), None).unwrap();
    target
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text("resume target request".into()),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }))
        .unwrap();
    if !interrupted {
        target
            .append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
                "finished response",
                Default::default(),
            ))))
            .unwrap();
    }
    target.persist_for_recovery().unwrap();
    target.get_session_file().unwrap().clone()
}

#[tokio::test(flavor = "current_thread")]
async fn session_transition_resume_failure_uses_frozen_catch_boundaries() {
    const CHILD: &str = "PI_TEST_RESUME_FAILURE_CASE";
    if let Ok(case) = std::env::var(CHILD) {
        tokio::task::LocalSet::new().run_until(resume_failure_case(&case)).await;
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    for (case, exit_code) in [
        ("selector", 1),
        ("extension", 1),
        ("tool", 1),
        ("retry-selector", 0),
        ("retry-extension", 0),
        ("retry-tool", 0),
        ("retry-switch-error", 0),
        ("startup", 0),
    ] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "modes::interactive::interactive_mode::ui_tests::session_transition_resume_failure_uses_frozen_catch_boundaries",
                    "--nocapture",
                ])
                .env(CHILD, case)
                .env("TMPDIR", temp.path())
                .output()
                .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let fatal_message = "Error: Failed to resume session: No API key found for faux.";
        let correct_fatal_chat =
            stdout.contains("STOP_CHAT:") && stdout.contains(fatal_message) && !stdout.contains("Resumed session");
        if output.status.code() != Some(exit_code) || (exit_code == 1 && !correct_fatal_chat) {
            failures.push(format!(
                "{case}: expected exit {exit_code}, got {}\n{stdout}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

async fn resume_failure_case(case: &str) {
    let (mode, terminal, _faux, temp) = build_mode_with_persisted_session().await;
    let mut events = start(&mode).await;
    let initial_cwd = mode.cwd();
    let initial_id = mode.session().session_id();
    let retry = case.starts_with("retry-");
    let switch_error = case == "retry-switch-error";
    let entry = case.strip_prefix("retry-").unwrap_or(case);
    let target_cwd = if retry {
        js_path(&temp.path().join("missing"))
    } else {
        initial_cwd.clone()
    };
    let session_dir = mode.session().session_manager().get_session_dir().clone();
    let target = write_resume_test_session(&target_cwd, &session_dir, true);

    // The fixture registers both credentials and a provider-level key. Remove both before resuming.
    let registry = mode.session().model_registry().clone();
    registry.auth_storage().logout("faux").unwrap();
    registry.unregister_provider("faux").unwrap();
    let expected_error = crate::core::auth_guidance::format_no_api_key_found_message("faux").unwrap();
    assert_eq!(
        mode.session().validate_model_authentication().unwrap_err().message(),
        &expected_error
    );

    // A fatal path exits the process; record the outgoing chat when the real TUI stops.
    let weak_mode = Rc::downgrade(&mode);
    terminal.borrow_mut().lifecycle_observer = Some(Rc::new(move |event| {
        if event == "stop" {
            println!(
                "STOP_CHAT:\n{}",
                encode_node_utf8(&chat_text(&weak_mode.upgrade().unwrap()))
            );
        }
        Ok(())
    }));

    match entry {
        "startup" => {
            let result = mode.runtime.switch_session(&target, Default::default()).await.unwrap();
            assert!(!result.cancelled);
            mode.start_resumed_run_at_startup().await;
            assert!(chat_text(&mode).contains("Error: No API key found for faux."));
        }
        "selector" => {
            select_resume_test_session(&mode, &mut events, &terminal, &target, retry).await;
            if retry {
                wait_for_resume_test_cwd_prompt(&mode, &mut events, &terminal).await;
                terminal.borrow_mut().send_input("\r");
            }
            pump(&mode, &mut events, &terminal, |_| {
                chat_text(&mode).contains("Error: No API key found for faux.")
            })
            .await;
        }
        "switch-error" => {
            let initial_file = mode.session().session_file();
            let transition = invoke_resume_test_context(&mode, &target, "extension");
            wait_for_resume_test_cwd_prompt(&mode, &mut events, &terminal).await;
            // A missing file opens as a new session; non-session JSONL rejects the retry.
            std::fs::write(
                encode_node_utf8(&target),
                "{\"type\":\"event\",\"data\":\"not a session\"}\n",
            )
            .unwrap();
            terminal.borrow_mut().send_input("\r");
            pump(&mode, &mut events, &terminal, |_| transition.is_finished()).await;
            let expected = js_format!("Session file is not a valid pi session: {}", target);
            assert_eq!(transition.await.unwrap(), Err(expected));
            assert_eq!(mode.session().session_id(), initial_id);
            assert_eq!(mode.session().session_file(), initial_file);
            assert_eq!(mode.cwd(), initial_cwd);
        }
        _ => {
            let transition = invoke_resume_test_context(&mode, &target, entry);
            if retry {
                wait_for_resume_test_cwd_prompt(&mode, &mut events, &terminal).await;
                terminal.borrow_mut().send_input("\r");
            }
            pump(&mode, &mut events, &terminal, |_| transition.is_finished()).await;
            let result = transition.await.unwrap();
            if retry {
                assert_eq!(result, Err(expected_error));
                assert_eq!(mode.cwd(), initial_cwd);
            } else {
                println!("Resume returned instead of exiting: {result:?}");
            }
        }
    }
    if !switch_error {
        assert_eq!(mode.session().session_file().as_ref(), Some(&target));
    }
    let chat = chat_text(&mode);
    if retry || entry == "startup" {
        assert!(!chat.contains("Resumed session"), "{chat:?}");
        assert!(!chat.contains("Failed to resume session"), "{chat:?}");
    }
    mode.stop().unwrap();
}

async fn select_resume_test_session(
    mode: &Rc<InteractiveMode>,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent>,
    terminal: &Rc<RefCell<CaptureTerminal>>,
    target: &JsString,
    all_sessions: bool,
) {
    mode.show_session_selector();
    pump(mode, events, terminal, |output| output.contains("Resume Session")).await;
    if all_sessions {
        terminal.borrow_mut().send_input("\t");
    }
    terminal.borrow_mut().send_input("resume target request");
    pump(mode, events, terminal, |_| {
        mode.active_session_selector.borrow().as_ref().is_some_and(|selector| {
            selector
                .try_lock()
                .is_ok_and(|selector| selector.session_list().borrow().get_selected_session_path() == Some(target))
        })
    })
    .await;
    terminal.borrow_mut().send_input("\r");
}

async fn wait_for_resume_test_cwd_prompt(
    mode: &Rc<InteractiveMode>,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent>,
    terminal: &Rc<RefCell<CaptureTerminal>>,
) {
    pump(mode, events, terminal, |output| {
        output.contains("Session cwd not found")
    })
    .await;
}

fn invoke_resume_test_context(
    mode: &Rc<InteractiveMode>,
    target: &JsString,
    entry: &str,
) -> tokio::task::JoinHandle<Result<(), JsString>> {
    use crate::core::extensions::types::ContextTool;
    use crate::core::tools::resume_session::ResumeSessionTool;
    let runner = mode.session().extension_runner();
    match entry {
        "extension" => {
            let transition = runner.create_command_context().switch_session(target.clone(), None);
            tokio::task::spawn_local(async move { transition.await.map(|_| ()).map_err(|error| error.message) })
        }
        "tool" => {
            let transition = ResumeSessionTool::new().execute(
                "resume-test".to_owned(),
                pi_js_compat::js_json!({"path":target}),
                None,
                None,
                Some(runner.create_context()),
                None,
            );
            tokio::task::spawn_local(async move { transition.await.map(|_| ()).map_err(|error| error.message) })
        }
        _ => panic!("invalid test entry: {entry}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn session_transition_stops_outgoing_working_loader() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut observations = Vec::new();
            for resume in [false, true] {
                let switch_entered = Arc::new(tokio::sync::Notify::new());
                let switch_release = Arc::new(tokio::sync::Notify::new());
                let loader = held_session_switch_loader(switch_entered.clone(), switch_release.clone()).await;
                let (mode, terminal, faux, temp) = build_mode_with_loader(loader, None).await;
                let mut events = start(&mode).await;
                let model_entered = Arc::new(tokio::sync::Notify::new());
                let model_release = Arc::new(tokio::sync::Notify::new());
                faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new({
                    let entered = model_entered.clone();
                    let release = model_release.clone();
                    move |_, _, _, _| {
                        let entered = entered.clone();
                        let release = release.clone();
                        Box::pin(async move {
                            entered.notify_one();
                            release.notified().await;
                            Ok(faux_assistant_message("outgoing response", Default::default()))
                        })
                    }
                }))]);
                let outgoing = mode.session();
                let outgoing_id = outgoing.session_id();
                let ctx = outgoing.extension_runner().create_command_context();
                let prompt = tokio::task::spawn_local(async move {
                    outgoing.prompt("start working", PromptOptions::default()).await
                });
                tokio::time::timeout(Duration::from_secs(5), model_entered.notified())
                    .await
                    .unwrap();
                pump(&mode, &mut events, &terminal, |_| {
                    status_text(&mode).contains("Thinking...")
                })
                .await;
                assert!(mode.session().is_streaming());
                let working_loader = mode.loading_animation.borrow().as_ref().unwrap().clone();
                assert_eq!(working_loader_state(&mode, &working_loader), (false, false, false));

                let transition = if resume {
                    let target = write_resume_test_session(&mode.cwd(), &js_path(&temp.path().join("targets")), false);
                    ctx.switch_session(target, None)
                } else {
                    ctx.new_session(None)
                };
                let transition = tokio::task::spawn_local(transition);
                mode.handle_ui_requests().await;
                tokio::time::timeout(Duration::from_secs(5), switch_entered.notified())
                    .await
                    .unwrap();
                assert_eq!(mode.session().session_id(), outgoing_id);
                let before = working_loader_state(&mode, &working_loader);
                switch_release.notify_one();
                pump(&mode, &mut events, &terminal, |_| transition.is_finished()).await;
                assert!(!transition.await.unwrap().unwrap().cancelled);
                assert_ne!(mode.session().session_id(), outgoing_id);
                assert!(!mode.session().is_streaming());
                let after = working_loader_state(&mode, &working_loader);
                observations.push((if resume { "resume" } else { "new" }, before, after));

                model_release.notify_one();
                let _outgoing_result = tokio::time::timeout(Duration::from_secs(5), prompt)
                    .await
                    .unwrap()
                    .unwrap();
                mode.stop().unwrap();
            }
            let cleared = (true, true, true);
            assert_eq!(
                observations,
                [("new", cleared, cleared), ("resume", cleared, cleared)],
                "status empty, loader stopped, reference cleared, before and after transition"
            );
        })
        .await;
}

fn working_loader_state(mode: &Rc<InteractiveMode>, loader: &ComponentRef) -> (bool, bool, bool) {
    let running = loader
        .borrow_mut()
        .as_any_mut()
        .unwrap()
        .downcast_ref::<Loader>()
        .unwrap()
        .is_running();
    (
        status_text(mode).trim().is_empty(),
        !running,
        mode.loading_animation.borrow().is_none(),
    )
}

async fn held_session_switch_loader(
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
) -> Arc<StaticResourceLoader> {
    use crate::core::extensions::{ExtensionContext, SessionBeforeSwitchEvent, SessionBeforeSwitchResult};
    let runtime = crate::core::extensions::create_extension_runtime();
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let entered = entered.clone();
        let release = release.clone();
        api.on_session_before_switch(
            move |_: SessionBeforeSwitchEvent,
                  _: ExtensionContext|
                  -> BoxFuture<'static, Result<Option<SessionBeforeSwitchResult>, HandlerError>> {
                let entered = entered.clone();
                let release = release.clone();
                Box::pin(async move {
                    entered.notify_one();
                    release.notified().await;
                    Ok(None)
                })
            },
        )
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"/tmp/held-session-switch".into(),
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
async fn resume_selector_switches_to_the_selected_session() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            let session = mode.session();
            let cwd = session.cwd().to_owned();
            let session_dir = tempfile::tempdir().expect("session dir").keep();
            let session_dir = session_dir.display().to_string();
            {
                let mut manager = session.session_manager();
                let control_db = manager.get_metadata_control_db_path().cloned();
                let mut replacement =
                    SessionManager::create(&cwd, Some(&JsString::from(&session_dir)), None).expect("persisted manager");
                replacement
                    .set_metadata_control_db_path(control_db.as_ref(), Default::default())
                    .expect("metadata binding");
                *manager = replacement;
            }
            let mut target =
                SessionManager::create(&cwd, Some(&JsString::from(&session_dir)), None).expect("target session");
            target
                .append_message(pi_agent_core::agent::types::AgentMessage::User(
                    pi_ai::types::UserMessage {
                        role: pi_ai::types::UserRole::Tag,
                        content: pi_ai::types::UserContent::Text("resume target prompt".into()),
                        input_source: None,
                        provider_native: None,
                        timestamp: 1.0,
                    },
                ))
                .expect("append message");
            target.persist_for_recovery().expect("persist target session");
            let target_id = target.get_session_id().to_owned();
            let target_file = target.get_session_file().expect("target file");
            assert!(exists_sync(target_file));

            terminal.borrow_mut().send_input("/resume");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Resume Session")
            })
            .await;
            let mut ready = false;
            for _ in 0..200 {
                mode.ui.process_events();
                mode.ui.flush_pending().unwrap();
                mode.handle_ui_requests().await;
                ready = mode.active_session_selector.borrow().as_ref().is_some_and(|selector| {
                    selector
                        .try_lock()
                        .is_ok_and(|selector| selector.session_list().borrow().get_selected_session_path().is_some())
                });
                if ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(ready, "session selector must list the target session");

            let selector = mode.active_session_selector.borrow().clone();
            if let Some(selector) = selector {
                selector.lock().await.handle_input(&JsString::from("\r"));
            }
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Resumed session")
            })
            .await;
            assert!(output.contains("Resumed session"));
            assert_eq!(mode.session().session_id(), target_id);
        })
        .await;
}

async fn default_footer_loader_with_held_resume_start(
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
) -> Arc<StaticResourceLoader> {
    use crate::core::extensions::{
        ExtensionContext, ExtensionFactory, LoadExtensionsResult, SessionStartEvent, SessionStartReason,
        create_extension_runtime, load_extension_from_factory,
    };
    use pi_coding_agent_extensions::bundled_extensions::default_footer::default_footer_extension;

    let factory: ExtensionFactory = Arc::new(move |api| {
        let entered = entered.clone();
        let release = release.clone();
        let result = api.on_session_start(move |event: SessionStartEvent, _ctx: ExtensionContext| {
            let entered = entered.clone();
            let release = release.clone();
            Box::pin(async move {
                if event.reason == SessionStartReason::Resume {
                    entered.notify_one();
                    release.notified().await;
                }
                Ok(None)
            }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
        });
        Box::pin(std::future::ready(
            result
                .map_err(HandlerError::new)
                .and_then(|()| default_footer_extension(api, &Default::default())),
        ))
    });
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"<first-party:default-footer>".into(),
    )
    .await
    .unwrap();
    Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    })
}

fn write_resume_footer_target(cwd: &JsString, session_dir: &JsString) -> JsString {
    let mut target = SessionManager::create(cwd, Some(session_dir), None).unwrap();
    target
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text("footer target request".into()),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }))
        .unwrap();
    let mut reply = faux_assistant_message("footer target reply", Default::default());
    reply.usage.input = 700.0;
    reply.usage.output = 100.0;
    reply.usage.total_tokens = 800.0;
    reply.usage.cost.total = 0.012;
    target.append_message(AgentMessage::Assistant(Box::new(reply))).unwrap();
    target.persist_for_recovery().unwrap();
    target.get_session_file().unwrap().clone()
}

#[tokio::test(flavor = "current_thread")]
async fn resume_never_renders_core_stats_between_default_footers() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let loader = default_footer_loader_with_held_resume_start(entered.clone(), release.clone()).await;
            let (mode, terminal, _faux, temp) = build_mode_with_loader(loader, None).await;
            let _events = start_ui(&mode).await;
            mode.handle_ui_requests().await;
            mode.ui.flush_pending_renders().unwrap();
            let before_resume = terminal.borrow().output().to_utf8_lossy();
            assert!(
                before_resume.contains("ctx "),
                "initial default footer missing: {before_resume:?}"
            );

            let target = write_resume_footer_target(&mode.cwd(), &js_path(&temp.path().join("targets")));
            terminal.borrow_mut().writes.clear();
            let resume = tokio::task::spawn_local({
                let mode = mode.clone();
                async move { mode.handle_resume_session(&target, None).await.unwrap() }
            });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("resumed session started binding extensions");
            mode.ui.flush_pending_renders().unwrap();
            assert!(terminal.borrow().output().contains("footer target reply"));

            release.notify_one();
            let result = tokio::time::timeout(Duration::from_secs(5), resume)
                .await
                .unwrap()
                .unwrap();
            assert!(!result.cancelled);
            mode.handle_ui_requests().await;
            mode.ui.flush_pending_renders().unwrap();
            let frames = terminal.borrow().output().to_utf8_lossy();
            assert!(
                frames.contains("cost $0.01 ctx"),
                "destination footer missing: {frames:?}"
            );
            assert!(
                !frames.contains("(auto)") && !frames.contains("↑700") && !frames.contains("↓100"),
                "terminal drew core footer stats during resume: {frames:?}"
            );

            terminal.borrow_mut().writes.clear();
            mode.ui_context().set_default_footer(None);
            mode.handle_ui_requests().await;
            mode.ui.flush_pending_renders().unwrap();
            let after_removal = terminal.borrow().output().to_utf8_lossy();
            assert!(
                after_removal.contains("↑700 ↓100") && after_removal.contains("(auto)"),
                "{after_removal:?}"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn login_options_exclude_removed_providers_without_removing_saved_credentials() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let session = mode.session();
            let registry = session.model_registry();
            let saved_key = pi_js_compat::js_json!({"type": "api_key", "key": "saved-fixture"});
            let saved_oauth = pi_js_compat::js_json!({
                "type": "oauth", "access": "saved-access", "refresh": "saved-refresh", "expires": 9999999999999_f64
            });
            let credentials = [
                ("amazon-bedrock", &saved_key, LoginAuthType::ApiKey),
                ("azure-openai-responses", &saved_key, LoginAuthType::ApiKey),
                ("github-copilot", &saved_oauth, LoginAuthType::Oauth),
                ("mistral", &saved_key, LoginAuthType::ApiKey),
            ];
            for (provider, credential, _) in credentials {
                registry.auth_storage().set(provider, credential.clone()).unwrap();
            }

            let login = get_login_provider_options(registry, None);
            assert!(login.iter().any(|option| option.id == "openai"));
            let logout = get_logout_provider_options(registry).unwrap();
            for (provider, credential, auth_type) in credentials {
                assert!(!login.iter().any(|option| option.id == provider), "{provider}");
                assert!(
                    logout
                        .iter()
                        .any(|option| option.id == provider && option.auth_type == auth_type),
                    "{provider}"
                );
                assert_eq!(registry.auth_storage().get(provider).as_ref(), Some(credential));
            }
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn logout_selector_removes_the_stored_api_key() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            terminal.borrow_mut().send_input("/logout");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            pump(&mode, &mut events, &terminal, |output| output.contains("faux")).await;

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Removed stored API key for faux.")
            })
            .await;
            assert!(output.contains("Removed stored API key for faux."));
            assert!(!mode.session().auth_storage().has("faux"));
        })
        .await;
}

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

async fn gated_input_loader(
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
            assert!(chat_text(&mode).contains("Navigated to selected point"));
            let status = status_text(&mode);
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

struct EmptyBody;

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
            assistant.content = vec![pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                "call-1",
                "read",
                JsObject::default(),
            ))];
            assistant.stop_reason = pi_ai::types::StopReason::ToolUse;
            let message = AgentMessage::Assistant(Box::new(assistant));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: message.clone(),
            }));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd { message }));

            let chat = chat_text(&mode);
            assert!(chat.contains("Thought for 6s"), "{chat:?}");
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
            assistant.content = vec![pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                "wait-1",
                "wait_agent",
                JsObject::default(),
            ))];
            assistant.stop_reason = pi_ai::types::StopReason::ToolUse;
            let message = AgentMessage::Assistant(Box::new(assistant));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: message.clone(),
            }));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd { message }));

            let chat = chat_text(&mode);
            assert!(!chat.contains("Thought for 6s"), "{chat:?}");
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

#[test]
fn share_export_failure_message_matches_frozen_gist_error_text() {
    assert_eq!(
        InteractiveMode::share_failure_message(&JsString::from("HTML export failed")),
        JsString::from("Failed to create gist: HTML export failed")
    );
}

#[tokio::test(flavor = "current_thread")]
async fn share_command_reports_missing_gist_id_with_failure_prefix() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let gh = temp.path().join("gh");
            write_transfer_program(
                &gh,
                "#!/bin/sh\nif [ \"$1\" = auth ]; then exit 0; fi\nprintf 'https://gist.github.com/alice/\\n'\n",
            );
            let (mode, _, _, _temp) = build_mode_with_persisted_session().await;
            let _events = start(&mode).await;
            mode.session().session_manager().persist_for_recovery().unwrap();
            mode.handle_share_command_with_program(&js_path(&gh)).await;
            assert!(chat_text(&mode).contains("Failed to create gist: Failed to parse gist ID from gh output"));
        })
        .await;
}

async fn share_export_probe_loader(
    mode_id: Arc<std::sync::atomic::AtomicUsize>,
    loader_observations: Arc<Mutex<Vec<bool>>>,
) -> Arc<StaticResourceLoader> {
    use crate::core::extensions::types::ToolDefinition;

    let runtime = crate::core::extensions::create_extension_runtime();
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let mode_id = Arc::clone(&mode_id);
        let loader_observations = Arc::clone(&loader_observations);
        api.register_tool(ToolDefinition {
            name: "share_probe".into(),
            label: "share probe".into(),
            description: "Observe the editor during HTML export".into(),
            parameters: serde_json::json!({"type":"object"}),
            prompt_snippet: None,
            prompt_guidelines: None,
            approval_required: None,
            approval_kind: None,
            render_shell: None,
            prepare_arguments: None,
            prepare_execution: None,
            execution_mode: None,
            execute: Arc::new(|_, _, _, _, _| Box::pin(async { Err(HandlerError::new("render-only fixture")) })),
            render_call: Some(Arc::new(move |_, _, _| {
                with_mode(mode_id.load(Ordering::SeqCst), |mode| {
                    let frame = pi_tui::utils::strip_terminal_sequences(JsString::join(
                        mode.editor_container.borrow_mut().render(80),
                        "\n",
                    ));
                    let focus = mode.ui.get_focused_component().unwrap();
                    let loader_focused = !Rc::ptr_eq(&focus, &mode.editor_handle.borrow());
                    let visible = frame.contains("Creating gist...") && loader_focused;
                    loader_observations.lock().unwrap().push(visible);
                    if visible {
                        focus.borrow_mut().handle_input(&"\x1b".into());
                    }
                })
                .unwrap();
                Ok(component(Text::new("export probe", 0, 0)))
            })),
            render_result: None,
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"/tmp/share-probe".into(),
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
async fn share_command_displays_and_cancels_loader_during_export() {
    tokio::task::LocalSet::new()
            .run_until(async {
                let temp = tempfile::tempdir().unwrap();
                let gh = temp.path().join("gh");
                let uploaded = temp.path().join("uploaded");
                write_transfer_program(&gh, &format!("#!/bin/sh\nif [ \"$1\" = auth ]; then exit 0; fi\nprintf uploaded > {:?}\nprintf 'https://gist.github.com/alice/abc123\\n'\n", uploaded));
                let mode_id = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let loader_observations = Arc::new(Mutex::new(Vec::new()));
                let loader = share_export_probe_loader(mode_id.clone(), loader_observations.clone()).await;
                let (mode, _, _, _temp) = build_mode_with_extra_providers(
                    loader, None, SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                    Vec::new(), serde_json::Map::new(), true, TestModeSetup::default(),
                ).await;
                mode_id.store(mode.ui_id.get(), Ordering::SeqCst);
                let _events = start(&mode).await;
                let session = mode.session();
                let call = pi_ai::providers::faux::faux_tool_call("share_probe", JsObject::new(), Some("call".into()));
                let assistant = faux_assistant_message(vec![call], Default::default());
                session.session_manager().append_message(AgentMessage::Assistant(Box::new(assistant))).unwrap();
                session.session_manager().persist_for_recovery().unwrap();
                let program = js_path(&gh);
                let signal = pi_js_compat::abort::AbortSignal::abort(None);
                let error = crate::core::share_gist::upload_session_gist(&session, &program, Some(&signal)).await.unwrap_err();
                assert_eq!(error.message, "Share cancelled");
                assert!(loader_observations.lock().unwrap().is_empty(), "pre-aborted shares must not start HTML export");

                mode.handle_share_command_with_program(&program).await;
                assert_eq!(*loader_observations.lock().unwrap(), [true], "HTML export must see the focused Creating gist loader");
                assert!(!uploaded.exists(), "cancelling during export must skip gh gist create");
                assert!(chat_text(&mode).contains("Share cancelled"));
                assert!(Rc::ptr_eq(&mode.ui.get_focused_component().unwrap(), &mode.editor_handle.borrow()));
            })
            .await;
}

/// Runs in a child with a private TMPDIR, so share tests in other processes cannot
/// make the leaked-directory check race.
#[cfg(unix)]
#[test]
fn share_command_creates_a_gist_and_reports_the_viewer_url() {
    let sandbox = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "modes::interactive::interactive_mode::ui_tests::share_command_viewer_url_child",
            "--ignored",
            "--nocapture",
        ])
        .env("PI_SHARE_URL_CHILD", "1")
        .env("TMPDIR", sandbox.path())
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "stdout {}\nstderr {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let leaked: Vec<_> = std::fs::read_dir(sandbox.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("pi-share-"))
        .collect();
    assert!(leaked.is_empty(), "share temp directories remain: {leaked:?}");
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "child process probe"]
async fn share_command_viewer_url_child() {
    if std::env::var_os("PI_SHARE_URL_CHILD").is_none() {
        return;
    }
    let local = tokio::task::LocalSet::new();
    local
            .run_until(async {
                let temp = tempfile::tempdir().expect("temp dir");
                let gh = temp.path().join("gh");
                std::fs::write(
                    &gh,
                    "#!/bin/sh\nif [ \"$1\" = \"auth\" ]; then exit 0; fi\nif [ \"$1\" = \"gist\" ]; then printf 'https://gist.github.com/alice/abc123\\n'; exit 0; fi\nexit 1\n",
                )
                .expect("gh script");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755))
                        .expect("gh executable");
                }

                let (mode, terminal, _faux, _temp) = build_mode_with_persisted_session().await;
                let mut events = start(&mode).await;
                pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
                mode.session()
                    .prompt("share-me", PromptOptions::default())
                    .await
                    .expect("session message");

                mode.handle_share_command_with_program(&JsString::from(&gh.display().to_string()))
                    .await;

                let rendered = pi_tui::utils::strip_terminal_sequences(
                    JsString::join(mode.chat_container.borrow_mut().render(200), "\n"),
                );
                assert!(
                    rendered.contains("Share URL: https://pi.dev/session/#abc123"),
                    "{rendered:?}"
                );
                assert!(
                    rendered.contains("Gist: https://gist.github.com/alice/abc123"),
                    "{rendered:?}"
                );
            })
            .await;
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn concurrent_share_commands_keep_exports_separate() {
    const CHILD: &str = "PI_CONCURRENT_SHARE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        assert_concurrent_share_parent(CHILD);
        return;
    }

    tokio::task::LocalSet::new()
        .run_until(async {
            init_dark_theme();
            let gh = JsString::from(std::env::var("PI_SHARE_GH").unwrap());
            let (first, first_terminal, _first_faux, _first_temp) = build_mode_with_persisted_session().await;
            let (second, second_terminal, _second_faux, _second_temp) = build_mode_with_persisted_session().await;
            let mut first_events = start(&first).await;
            let mut second_events = start(&second).await;
            pump(&first, &mut first_events, &first_terminal, |output| {
                output.contains("faux-1")
            })
            .await;
            pump(&second, &mut second_events, &second_terminal, |output| {
                output.contains("faux-1")
            })
            .await;
            for (mode, message) in [(&first, "share-session-a"), (&second, "share-session-b")] {
                let session = mode.session();
                let mut manager = session.session_manager();
                manager
                    .append_message(pi_agent_core::agent::types::AgentMessage::User(
                        pi_ai::types::UserMessage {
                            role: pi_ai::types::UserRole::default(),
                            content: pi_ai::types::UserContent::Text(message.into()),
                            timestamp: 0.0,
                            input_source: None,
                            provider_native: None,
                        },
                    ))
                    .unwrap();
                manager.persist_for_recovery().unwrap();
                let (context, identities) = manager.build_session_context_with_identities();
                session
                    .agent()
                    .set_messages_with_identities(context.messages, identities)
                    .unwrap();
            }

            tokio::join!(
                first.handle_share_command_with_program(&gh),
                second.handle_share_command_with_program(&gh),
            );
            first.stop().unwrap();
            second.stop().unwrap();
        })
        .await;
}

#[cfg(unix)]
fn assert_concurrent_share_parent(child_env: &str) {
    let sandbox = tempfile::tempdir().unwrap();
    let gh = sandbox.path().join("gh");
    let uploads = sandbox.path().join("uploads.jsonl");
    std::fs::write(
            &gh,
            "#!/usr/bin/env python3\nimport base64, json, os, sys, time\nif sys.argv[1:3] == ['auth', 'status']:\n    raise SystemExit(0)\ntime.sleep(0.3)\npath = sys.argv[4]\ntry:\n    with open(path, encoding='utf-8') as source:\n        html = source.read()\n    encoded = html.split('<script id=\\\"session-data\\\" type=\\\"application/json\\\">', 1)[1].split('</script>', 1)[0]\n    data = base64.b64decode(encoded).decode('utf-8')\n    record = {'path': path, 'length': len(html), 'markers': [marker for marker in ('share-session-a', 'share-session-b') if marker in data]}\nexcept OSError as error:\n    record = {'path': path, 'error': str(error)}\nwith open(os.environ['PI_SHARE_UPLOADS'], 'a', encoding='utf-8') as output:\n    output.write(json.dumps(record) + '\\n')\nprint('https://gist.github.com/alice/id')\n",
        )
        .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "modes::interactive::interactive_mode::ui_tests::concurrent_share_commands_keep_exports_separate",
            "--nocapture",
        ])
        .env(child_env, "1")
        .env("TMPDIR", sandbox.path())
        .env("PI_SHARE_GH", &gh)
        .env("PI_SHARE_UPLOADS", &uploads)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "child stdout: {}\\nchild stderr: {}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    let uploaded: Vec<serde_json::Value> = std::fs::read_to_string(&uploads)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut paths: Vec<_> = uploaded
        .iter()
        .map(|record| record["path"].as_str().unwrap().to_owned())
        .collect();
    paths.sort();
    assert_eq!(paths.len(), 2, "{uploaded:?}");
    assert_ne!(paths[0], paths[1], "each share uses its own export path: {uploaded:?}");
    assert!(
        uploaded.iter().all(|record| {
            record["length"].as_u64().is_some_and(|length| length > 0) && record.get("error").is_none()
        }),
        "{uploaded:?}"
    );
    let mut markers: Vec<Vec<String>> = uploaded
        .iter()
        .map(|record| serde_json::from_value(record["markers"].clone()).unwrap())
        .collect();
    markers.sort();
    assert_eq!(
        markers,
        vec![vec!["share-session-a".to_owned()], vec!["share-session-b".to_owned()]],
        "each gist must read its own session export: {uploaded:?}"
    );
    let mut leftovers: Vec<_> = std::fs::read_dir(sandbox.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    leftovers.sort();
    assert_eq!(leftovers, ["gh", "uploads.jsonl"]);
}

#[tokio::test(flavor = "current_thread")]
async fn daxnuts_easter_egg_triggers_for_opencode_kimi_models() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let mut model = mode.session().model();
            model.provider = "opencode".to_owned();
            model.id = "kimi-k2.5-preview".to_owned();
            let before = mode.chat_container.borrow().children().len();
            mode.check_daxnuts_easter_egg(&model);
            let after = mode.chat_container.borrow().children().len();
            assert_eq!(after, before + 2, "spacer plus the daxnuts component");

            let mut other = model;
            other.id = "kimi-k2".to_owned();
            mode.check_daxnuts_easter_egg(&other);
            assert_eq!(mode.chat_container.borrow().children().len(), after);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn daxnuts_animation_reveals_art_and_text_from_mode_timer() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            terminal.borrow_mut().rows = 60;
            let _events = start(&mode).await;
            let mut model = mode.session().model();
            model.provider = "opencode".to_owned();
            model.id = "kimi-k2.5-preview".to_owned();
            mode.check_daxnuts_easter_egg(&model);
            mode.ui.flush_pending().unwrap();
            assert!(!terminal.borrow().output().contains("Free Kimi K2.5 via OpenCode Zen"));
            terminal.borrow_mut().writes.clear();

            for _ in 0..25 {
                tokio::time::sleep(Duration::from_millis(80)).await;
                mode.poll_timers();
                mode.ui.flush_pending().unwrap();
            }

            let output = terminal.borrow().output();
            assert!(output.contains("▄"), "image rows must be revealed: {output:?}");
            assert!(output.contains("Free Kimi K2.5 via OpenCode Zen"), "{output:?}");
            assert!(output.contains("Try OpenCode"), "{output:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[derive(Default)]
struct FakeLiveChildAgentSession {
    finished: std::sync::Mutex<Vec<AgentSessionEvent>>,
    listeners: std::sync::Mutex<std::collections::HashMap<u64, crate::core::agent_session::AgentSessionEventListener>>,
    next_listener_id: std::sync::atomic::AtomicU64,
}

impl FakeLiveChildAgentSession {
    fn emit(&self, event: AgentSessionEvent) {
        let listeners: Vec<_> = self.listeners.lock().unwrap().values().cloned().collect();
        for listener in listeners {
            listener(&event);
        }
    }

    fn listener_count(&self) -> usize {
        self.listeners.lock().unwrap().len()
    }
}

impl ChildAgentSession for FakeLiveChildAgentSession {
    fn messages(&self) -> Vec<Arc<AgentMessage>> {
        Vec::new()
    }

    fn prompt(
        &self,
        _text: JsString,
        _expand_prompt_templates: bool,
    ) -> pi_ai::request::BoxFuture<'static, Result<(), JsString>> {
        Box::pin(async { Ok(()) })
    }

    fn transcript(&self) -> Option<crate::core::multi_agent_store::AgentTranscriptMetadata> {
        None
    }

    fn finished_tool_calls(&self) -> Vec<AgentSessionEvent> {
        self.finished.lock().unwrap().clone()
    }

    fn subscribe_events(&self, listener: crate::core::agent_session::AgentSessionEventListener) -> Option<u64> {
        let subscription_id = self.next_listener_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.listeners.lock().unwrap().insert(subscription_id, listener);
        Some(subscription_id)
    }

    fn unsubscribe_events(&self, subscription_id: u64) {
        self.listeners.lock().unwrap().remove(&subscription_id);
    }
}

fn completed_child_tool_event(tool_call_id: &str, output: &str) -> AgentSessionEvent {
    AgentSessionEvent::Agent(AgentEvent::ToolExecutionEnd {
        tool_call_id: tool_call_id.to_owned(),
        tool_name: "read".to_owned(),
        result: pi_agent_core::agent::types::AgentToolResult::text(output),
        is_error: false,
        started_at: 1.0,
        finished_at: 2.0,
    })
}

#[derive(Clone)]
struct FakeClock(Rc<Cell<f64>>);

impl FakeClock {
    fn new(millis: f64) -> Self {
        Self(Rc::new(Cell::new(millis)))
    }

    fn install(&self, mode: &Rc<InteractiveMode>) {
        let clock = self.clone();
        *mode.now_millis.borrow_mut() = Rc::new(move || clock.0.get());
    }

    fn advance(&self, millis: f64) {
        self.0.set(self.0.get() + millis);
    }
}

fn status_text(mode: &Rc<InteractiveMode>) -> JsString {
    let rendered = JsString::join(mode.status_container.borrow_mut().render(160), "\n");
    pi_tui::utils::strip_terminal_sequences(&rendered)
}

pub(super) fn chat_text(mode: &Rc<InteractiveMode>) -> JsString {
    let rendered = JsString::join(mode.chat_container.borrow_mut().render(160), "\n");
    pi_tui::utils::strip_terminal_sequences(&rendered)
}

fn test_store() -> Arc<MultiAgentStore> {
    Arc::new(MultiAgentStore::new(
        crate::core::multi_agent_store::MultiAgentStoreOptions {
            now: Some(Arc::new(|| Ok("2026-06-27T00:00:00.000Z".into()))),
        },
    ))
}

fn spawn_agent(
    store: &MultiAgentStore,
    name: &str,
    slot: Option<i64>,
    transcript_path: Option<&JsString>,
    model: Option<crate::core::multi_agent_store::AgentModel>,
) -> JsString {
    let agent = AgentSnapshot {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id: store.allocate_agent_id_for_lifecycle_coordinator("agent").unwrap(),
        parent_id: None,
        display_name: JsString::from(name.to_owned()),
        agent_type: JsString::from("worker"),
        origin: None,
        lifecycle: AgentLifecycle::Running,
        revision: 1,
        created_at: JsString::from("2026-06-27T00:00:00.000Z"),
        updated_at: JsString::from("2026-06-27T00:00:00.000Z"),
        cwd: JsString::from("/repo"),
        worktree: None,
        model,
        account: None,
        permission: crate::core::multi_agent_store::AgentPermission {
            policy: JsString::from("on-request"),
            inherited_from: None,
            narrowed: true,
        },
        slot: slot.map(|index| crate::core::multi_agent_store::AgentSlot { index, pinned: true }),
        transcript: transcript_path.map(|path| crate::core::multi_agent_store::AgentTranscriptMetadata {
            session_id: JsString::from("child-session"),
            path: Some(path.to_owned()),
            host: None,
        }),
        event_stream: None,
        worker: None,
        detached: None,
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: serde_json::Map::new()
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>(),
    };
    let id = agent.id.clone();
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    id
}

async fn build_mode_with_store(
    store: Arc<MultiAgentStore>,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    build_mode_with_extra_providers(
        StaticResourceLoader::new(),
        None,
        SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
        Vec::new(),
        serde_json::Map::new(),
        false,
        TestModeSetup {
            multi_agent_store: Some(store),
            ..Default::default()
        },
    )
    .await
}

fn write_child_session(root: &Path, cwd: &JsString, messages: &[&str]) -> (JsString, JsString) {
    let session_dir = js_path(&root.join("child-sessions"));
    let mut manager = SessionManager::create(cwd, Some(&session_dir), None).expect("child session");
    manager
        .append_model_change(&JsString::from("faux"), &JsString::from("faux-2"))
        .expect("model change");
    manager
        .append_thinking_level_change(&JsString::from("high"))
        .expect("thinking change");
    for text in messages {
        manager
            .append_message(AgentMessage::User(pi_ai::types::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text((*text).into()),
                input_source: None,
                provider_native: None,
                timestamp: 0.0,
            }))
            .expect("child message");
    }
    let mut assistant = faux_assistant_message(
        "child answer",
        pi_ai::providers::faux::FauxAssistantMessageOptions::default(),
    );
    assistant.provider = "faux".to_owned();
    assistant.model = "faux-2".to_owned();
    assistant.usage.input = 1_500.0;
    assistant.usage.output = 300.0;
    manager
        .append_message(AgentMessage::Assistant(Box::new(assistant)))
        .expect("child assistant");
    manager.persist_for_recovery().expect("persist child");
    let path = manager.get_session_file().expect("child file").clone();
    (path, session_dir)
}

#[tokio::test(flavor = "current_thread")]
async fn agent_switcher_opens_without_agents_and_reports_the_selection() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let store = test_store();
            let (mode, terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            mode.show_agent_switcher();
            let output = pump(&mode, &mut events, &terminal, |output| output.contains("Main thread")).await;
            assert!(output.contains("Main thread"), "{output:?}");

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let chat = chat_text(&mode);
            assert!(chat.contains("Main thread selected"), "{chat:?}");
        })
        .await;
}

/// QA r87: the open `/agents` switcher follows lifecycle changes, like the status widget,
/// instead of showing the list from when it opened.
#[tokio::test(flavor = "current_thread")]
async fn open_agent_switcher_shows_a_child_finishing() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let store = test_store();
            let child = spawn_agent(&store, "Builder", Some(1), None, None);
            let (mode, terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            mode.show_agent_switcher();
            let switcher = || {
                pi_tui::utils::strip_terminal_sequences(JsString::join(
                    mode.editor_container.borrow_mut().render(160),
                    "\n",
                ))
                .to_utf8_lossy()
            };
            let before = switcher();
            assert!(before.contains("Builder") && before.contains("running"), "{before}");

            let mut snapshot = store.get_agent(&child).expect("agent");
            snapshot.lifecycle = AgentLifecycle::Completed;
            snapshot.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&snapshot).unwrap();
            mode.poll_multi_agent_updates();

            let after = switcher();
            assert!(!after.contains("running"), "{after}");
            assert!(after.contains("1 closed agent hidden"), "{after}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn agent_slot_keybindings_select_active_agents_and_main() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let store = test_store();
            let first = spawn_agent(&store, "First", Some(1), None, None);
            let second = spawn_agent(&store, "Second", Some(2), None, None);
            let (mode, terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            terminal.borrow_mut().send_input("\x1b2");
            mode.ui.process_events();
            assert_eq!(store.get_selected_agent_id().as_ref(), Some(&first));
            let chat = chat_text(&mode);
            assert!(chat.contains("Viewing live agent: First"), "{chat:?}");

            terminal.borrow_mut().send_input("\x1b3");
            mode.ui.process_events();
            assert_eq!(store.get_selected_agent_id().as_ref(), Some(&second));
            let chat = chat_text(&mode);
            assert!(chat.contains("Viewing live agent: Second"), "{chat:?}");

            terminal.borrow_mut().send_input("\x1b1");
            mode.ui.process_events();
            assert_eq!(store.get_selected_agent_id(), None);
            let chat = chat_text(&mode);
            assert!(!chat.contains("Viewing live agent:"), "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn kitty_agent_slot_release_does_not_reselect() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let child = spawn_agent(&store, "Child", Some(1), None, None);
            let (mode, terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let _events = start_ui(&mode).await;

            terminal.borrow_mut().send_read(b"\x1b[50;3:1u");
            mode.ui.process_events();
            assert_eq!(store.get_selected_agent_id(), Some(child));

            terminal.borrow_mut().send_read(b"\x1b[49;3:1u");
            mode.ui.process_events();
            assert_eq!(store.get_selected_agent_id(), None);

            terminal.borrow_mut().send_read(b"\x1b[50;3:3u");
            mode.ui.process_events();
            assert_eq!(
                store.get_selected_agent_id(),
                None,
                "releasing Alt+2 must leave the main transcript selected"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn unassigned_agent_slot_binding_inserts_text() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, temp) = build_mode_with_store(test_store()).await;
            std::fs::write(temp.path().join("keybindings.json"), r#"{"app.agent.slot2":"x"}"#).unwrap();
            mode.keybindings.clone().reload();
            assert!(mode.keybindings.matches("x", "app.agent.slot2"));
            let _events = start_ui(&mode).await;

            terminal.borrow_mut().send_input("x");
            mode.ui.process_events();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "x");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn inactive_agent_slot_reports_status_without_switching() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let store = test_store();
            let done = spawn_agent(&store, "Done", Some(1), None, None);
            let mut snapshot = store.get_agent(&JsString::from(&done)).expect("agent");
            snapshot.lifecycle = AgentLifecycle::Completed;
            snapshot.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&snapshot).unwrap();
            let active = spawn_agent(&store, "Active", Some(2), None, None);
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let _events = start(&mode).await;

            assert!(mode.select_agent_slot(1).unwrap());
            assert_eq!(store.get_selected_agent_id().as_ref(), Some(&active));
            assert!(!status_text(&mode).contains("not active"));

            assert!(mode.select_agent_slot(2).unwrap());
            assert_eq!(store.get_selected_agent_id().as_ref(), Some(&active));
            assert!(!mode.select_agent_slot(5).unwrap());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn silent_user_bash_updates_its_elapsed_time_label() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let bash = component(BashExecutionComponent::new(
                "sleep 10",
                Rc::new(|| {}),
                false,
                BashExecutionOptions { show_elapsed: None },
            ));
            mode.chat_container.borrow_mut().add_child(Rc::clone(&bash));
            mode.active_bash_components.borrow_mut().push(bash);
            assert!(chat_text(&mode).contains("Running..."), "{:?}", chat_text(&mode));

            std::thread::sleep(Duration::from_millis(1_100));
            mode.poll_timers();
            let chat = chat_text(&mode);
            assert!(chat.contains("Running 1s..."), "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn armin_animation_changes_the_rendered_art_from_mode_timer() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            terminal.borrow_mut().rows = 60;
            let _events = start(&mode).await;
            mode.handle_armin_says_hi();
            mode.ui.flush_pending().unwrap();
            let initial = chat_text(&mode);
            assert!(initial.contains("ARMIN SAYS HI"));
            terminal.borrow_mut().writes.clear();

            // Allow even the random rain effect's initially offscreen drops to enter the grid.
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(34)).await;
                mode.poll_timers();
                mode.ui.flush_pending().unwrap();
                if chat_text(&mode) != initial {
                    break;
                }
            }
            assert_ne!(chat_text(&mode), initial, "the displayed art must animate");
            assert!(
                !terminal.borrow().output().is_empty(),
                "animation must request a render"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn thinking_and_tool_waiting_timers_update_the_working_loader() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);
            let loader = mode.create_working_loader(mode.get_working_loader_indicator(WorkingLoaderView::Main));
            *mode.loading_animation.borrow_mut() = Some(Rc::clone(&loader));
            *mode.interaction.working_loader_view.borrow_mut() = Some(WorkingLoaderView::Main);
            mode.status_container.borrow_mut().add_child(loader);

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestStart));
            let status = status_text(&mode);
            assert!(status.contains("Thinking... 0s"), "{status:?}");

            clock.advance(2_000.0);
            mode.poll_timers();
            let status = status_text(&mode);
            assert!(status.contains("Thinking... 2s"), "{status:?}");

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestEnd));
            clock.advance(2_000.0);
            mode.poll_timers();
            let status = status_text(&mode);
            assert!(status.contains("Thinking... 2s"), "timer must stop: {status:?}");

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionStart {
                tool_call_id: "bash-1".to_owned(),
                tool_name: "bash".to_owned(),
                args: JsValue::from(serde_json::json!({"command": "sleep 10"})),
                started_at: clock.0.get(),
            }));
            let status = status_text(&mode);
            assert!(status.contains("Waiting for command..."), "{status:?}");
            mode.pending_tools.borrow_mut().clear();
            clock.advance(2_000.0);
            mode.poll_timers();
            let status = status_text(&mode);
            assert!(status.contains("Waiting for command... 2s"), "{status:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn hidden_main_tool_wait_timer_updates_after_returning_from_child_view() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let child_id = spawn_agent(&store, "Child", Some(1), None, None);
            let (mode, terminal, faux, _temp) = build_mode_with_store(store).await;
            let mut events = start(&mode).await;

            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let response_entered = Arc::clone(&entered);
            let response_release = Arc::clone(&release);
            faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                move |_, _, _, _| {
                    let entered = Arc::clone(&response_entered);
                    let release = Arc::clone(&response_release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Finished", Default::default()))
                    })
                },
            ))]);

            let session = mode.session();
            let initial =
                tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("main response should start");
            pump(&mode, &mut events, &terminal, |_| mode.session().is_streaming()).await;

            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);
            assert!(mode.select_agent_view(&child_id).unwrap());
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionStart {
                tool_call_id: "main-tool-1".into(),
                tool_name: "bash".into(),
                args: JsValue::from(serde_json::json!({"command": "sleep 10"})),
                started_at: clock.0.get(),
            }));

            clock.advance(2_000.0);
            mode.poll_timers();
            assert!(mode.select_agent_view(&"main".into()).unwrap());
            let status = status_text(&mode);
            assert!(status.contains("Waiting for command... 2s"), "{status:?}");

            release.notify_one();
            pump(&mode, &mut events, &terminal, |output| output.contains("Finished")).await;
            tokio::time::timeout(Duration::from_secs(5), initial)
                .await
                .expect("main response should settle")
                .expect("prompt task")
                .expect("prompt result");
            mode.stop().unwrap();
        })
        .await;
}

struct RecordingNotificationHandle(Arc<std::sync::atomic::AtomicBool>);

impl crate::core::desktop_notification::DesktopNotificationHandle for RecordingNotificationHandle {
    fn close(&self) -> Result<(), CallbackError> {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn hidden_main_event_prepass_updates_notification_and_streaming_status() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let child_id = spawn_agent(&store, "Child", Some(1), None, None);
            let (mode, terminal, faux, _temp) = build_mode_with_store(store).await;
            let mut events = start(&mode).await;
            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);

            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let response_entered = Arc::clone(&entered);
            let response_release = Arc::clone(&release);
            faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                move |_, _, _, _| {
                    let entered = Arc::clone(&response_entered);
                    let release = Arc::clone(&response_release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Finished", Default::default()))
                    })
                },
            ))]);

            let session = mode.session();
            let initial =
                tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("main response should start");
            pump(&mode, &mut events, &terminal, |_| mode.session().is_streaming()).await;

            assert!(mode.select_agent_view(&child_id).unwrap());
            let notification_closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            *mode.interaction.response_complete_notification.borrow_mut() =
                Some(Box::new(RecordingNotificationHandle(Arc::clone(&notification_closed))));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::AgentStart));
            assert!(
                notification_closed.load(std::sync::atomic::Ordering::SeqCst),
                "a hidden main-session start must close the completion notification"
            );

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestStart));
            clock.advance(2_000.0);
            let partial = faux_assistant_message(faux_text("visible"), Default::default());
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageUpdate {
                message: AgentMessage::Assistant(Box::new(partial.clone())),
                assistant_message_event: Box::new(pi_ai::types::AssistantMessageEvent::TextDelta {
                    content_index: 0,
                    delta: "visible".into(),
                    partial,
                }),
            }));

            clock.advance(2_000.0);
            mode.poll_timers();
            assert!(mode.select_agent_view(&"main".into()).unwrap());
            let status = status_text(&mode);
            assert!(status.contains("Streaming..."), "{status:?}");
            assert!(!status.contains("Thinking..."), "{status:?}");

            release.notify_one();
            pump(&mode, &mut events, &terminal, |output| output.contains("Finished")).await;
            tokio::time::timeout(Duration::from_secs(5), initial)
                .await
                .expect("main response should settle")
                .expect("prompt task")
                .expect("prompt result");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn persisted_bash_output_uses_the_current_expansion_setting() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.set_tools_expanded(true).unwrap();

            let output = (1..=40)
                .map(|line| format!("line-{line}"))
                .collect::<Vec<_>>()
                .join("\n");
            let entry = pi_js_compat::js_json!({
                "role": "bashExecution",
                "command": "echo saved",
                "output": output,
                "exitCode": 0.0
            });
            mode.add_custom_message_to_chat(entry.as_object().expect("bash execution object"));

            let chat = chat_text(&mode);
            assert!(
                chat.contains("line-1"),
                "expanded output should include its first line: {chat:?}"
            );
            assert!(
                chat.contains("line-40"),
                "expanded output should include its last line: {chat:?}"
            );

            mode.chat_container.borrow_mut().clear();
            mode.set_tools_expanded(false).unwrap();
            mode.add_custom_message_to_chat(entry.as_object().expect("bash execution object"));
            let chat = chat_text(&mode);
            assert!(
                !chat.contains("line-1"),
                "collapsed output hides its first line: {chat:?}"
            );
            assert!(
                chat.contains("line-40"),
                "collapsed output keeps its last line: {chat:?}"
            );
            assert!(
                chat.contains("to expand"),
                "collapsed output shows the expansion hint: {chat:?}"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn tool_output_shortcut_toggles_mounted_skill_and_summary_messages() {
    use crate::core::messages::{create_branch_summary_message, create_compaction_summary_message};

    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let timestamp = "2026-11-30T00:00:00.000Z";
            let messages = [
                AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text(
                        "<skill name=\"demo\" location=\"/skills/demo/SKILL.md\">\nSkill body marker\n</skill>".into(),
                    ),
                    input_source: None,
                    provider_native: None,
                    timestamp: 1.0,
                }),
                create_compaction_summary_message("Compaction body marker", 2000.0, timestamp, &Default::default()),
                create_branch_summary_message("Branch body marker", &"branch-from".into(), timestamp),
            ];
            for message in &messages {
                mode.add_message_to_chat(message, false);
            }

            let bodies = ["Skill body marker", "Compaction body marker", "Branch body marker"];
            let collapsed = encode_node_utf8(&chat_text(&mode));
            for label in ["[skill]", "[compaction]", "[branch]"] {
                assert!(collapsed.contains(label), "{collapsed}");
            }
            assert!(collapsed.contains("to expand"), "{collapsed}");
            assert_eq!(bodies.map(|body| collapsed.contains(body)), [false; 3], "{collapsed}");

            terminal.borrow_mut().send_input("\x0f");
            mode.ui.process_events();
            let expanded = encode_node_utf8(&chat_text(&mode));
            assert_eq!(bodies.map(|body| expanded.contains(body)), [true; 3], "{expanded}");
            assert!(!expanded.contains("to expand"), "{expanded}");

            terminal.borrow_mut().send_input("\x0f");
            mode.ui.process_events();
            assert_eq!(encode_node_utf8(&chat_text(&mode)), collapsed);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn abort_during_auto_retry_shows_retry_count_in_chat() {
    use pi_ai::providers::faux::{FauxAssistantMessageOptions, FauxResponseStep};

    tokio::task::LocalSet::new()
        .run_until(async {
            let settings = SettingsManager::in_memory(
                serde_json::from_value(serde_json::json!({
                    "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 0},
                    "compaction": {"enabled": false}
                }))
                .unwrap(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, terminal, faux, _temp) =
                build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            let mut events = start(&mode).await;
            let retry_started = Arc::new(tokio::sync::Notify::new());
            let started = Arc::clone(&retry_started);
            faux.set_responses(vec![
                faux_assistant_message(
                    "",
                    FauxAssistantMessageOptions {
                        stop_reason: Some(pi_ai::types::StopReason::Error),
                        error_message: Some("overloaded_error: server overloaded".into()),
                        ..Default::default()
                    },
                )
                .into(),
                FauxResponseStep::Factory(Arc::new(move |_, options, _, _| {
                    let started = Arc::clone(&started);
                    Box::pin(async move {
                        let signal = options.unwrap().stream.request.signal.unwrap();
                        started.notify_one();
                        signal.wait().await;
                        Ok(faux_assistant_message(
                            "",
                            FauxAssistantMessageOptions {
                                stop_reason: Some(pi_ai::types::StopReason::Aborted),
                                ..Default::default()
                            },
                        ))
                    })
                })),
            ]);
            let session = mode.session();
            let prompt =
                tokio::task::spawn_local(async move { session.prompt("retry me", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), retry_started.notified())
                .await
                .expect("retry provider request starts");
            while let Ok(event) = events.try_recv() {
                mode.handle_session_event(event);
            }
            assert_eq!(mode.session().retry_attempt(), 1);
            assert!(mode.session().is_streaming());

            terminal.borrow_mut().send_input("\x1b");
            mode.ui.process_events();
            // The session can finish handling the abort before the UI task wakes to consume its events.
            tokio::time::timeout(Duration::from_secs(5), prompt)
                .await
                .expect("aborted retry finishes")
                .unwrap()
                .unwrap();
            assert_eq!(mode.session().retry_attempt(), 0);
            while let Ok(event) = events.try_recv() {
                mode.handle_session_event(event);
            }

            let chat = encode_node_utf8(&chat_text(&mode));
            assert!(
                chat.lines().any(|line| line.trim() == "Aborted after 1 retry attempt"),
                "{chat}"
            );
            assert!(!chat.contains("Operation aborted"), "{chat}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn retry_loader_counts_down_and_reports_final_failure() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.set_working_indicator(Some(WorkingIndicatorOptions {
                frames: Some(vec![JsString::from("CUSTOM")]),
                interval_ms: Some(80.0),
            }));
            mode.handle_event(AgentSessionEvent::AutoRetryStart(
                crate::core::agent_session::AutoRetryStartEvent {
                    event_type: "auto_retry_start",
                    attempt: 1,
                    max_attempts: 3,
                    delay_ms: 3_000.0,
                    error_message: "boom".into(),
                },
            ));
            let status = status_text(&mode);
            assert!(
                status.contains("Retrying (1/3) in 3s... (escape to cancel)"),
                "{status:?}"
            );
            assert!(
                !status.contains("CUSTOM"),
                "retry loader must keep its hidden indicator: {status:?}"
            );

            tokio::time::sleep(Duration::from_millis(1_100)).await;
            mode.poll_timers();
            let status = status_text(&mode);
            assert!(
                status.contains("Retrying (1/3) in 2s... (escape to cancel)"),
                "{status:?}"
            );

            mode.handle_event(AgentSessionEvent::AutoRetryEnd(
                crate::core::agent_session::AutoRetryEndEvent {
                    event_type: "auto_retry_end",
                    success: false,
                    attempt: 3,
                    final_error: None,
                },
            ));
            let status = status_text(&mode);
            assert!(!status.contains("Retrying ("), "{status:?}");
            let chat = chat_text(&mode);
            assert!(
                chat.contains("Retry failed after 3 attempts: Unknown error"),
                "{chat:?}"
            );
        })
        .await;
}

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

#[tokio::test(flavor = "current_thread")]
async fn child_view_returns_to_main_on_terminal_update() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let (mode, terminal, faux, temp) = build_mode_with_store(Arc::clone(&store)).await;
            let mut events = start(&mode).await;
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let response_entered = Arc::clone(&entered);
            let response_release = Arc::clone(&release);
            faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                move |_, _, _, _| {
                    let entered = Arc::clone(&response_entered);
                    let release = Arc::clone(&response_release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Parent finished", Default::default()))
                    })
                },
            ))]);
            let session = mode.session();
            let prompt = tokio::task::spawn_local(async move {
                session.prompt("parent transcript only", PromptOptions::default()).await
            });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("main response should start");
            pump(&mode, &mut events, &terminal, |output| {
                mode.session().is_streaming() && output.contains("parent transcript only")
            })
            .await;
            mode.apply_extension_ui_request(UiRequest::SetWorkingMessage(Some("parent working".into())))
                .unwrap();
            let footer =
                || pi_tui::utils::strip_terminal_sequences(JsString::join(mode.footer.borrow_mut().render(200), "\n"));
            assert!(status_text(&mode).contains("parent working"));

            for lifecycle in [
                AgentLifecycle::Completed,
                AgentLifecycle::Failed,
                AgentLifecycle::Aborted,
            ] {
                let (path, _) = write_child_session(temp.path(), &js_path(temp.path()), &["child transcript only"]);
                let child_id = spawn_agent(&store, "Child", Some(1), Some(&path), None);
                mode.poll_multi_agent_updates();
                assert!(mode.select_agent_view(&child_id).unwrap());
                assert!(chat_text(&mode).contains("child transcript only"));
                assert!(footer().contains("faux-2"));
                assert!(status_text(&mode).contains("Working..."));
                assert!(!status_text(&mode).contains("parent working"));

                let mut child = store.get_agent(&child_id).expect("live child");
                child.lifecycle = lifecycle;
                child.revision += 1;
                store.publish_terminal_outbox_snapshot(&child).unwrap();
                assert_eq!(store.get_selected_agent_id(), None);
                mode.poll_multi_agent_updates();

                let chat = chat_text(&mode);
                assert!(
                    chat.contains("parent transcript only"),
                    "{lifecycle:?}: {:?}",
                    chat.to_utf8()
                );
                assert!(!chat.contains("child transcript only"));
                assert!(footer().contains("faux-1"));
                assert!(!footer().contains("faux-2"));
                assert!(status_text(&mode).contains("parent working"));
                assert!(!status_text(&mode).contains("Working..."));
                assert!(mode.child_view.borrow().is_none());
            }

            release.notify_one();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Parent finished")
            })
            .await;
            tokio::time::timeout(Duration::from_secs(5), prompt)
                .await
                .expect("main response should settle")
                .expect("prompt task")
                .expect("prompt result");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn child_transcript_view_leaves_legacy_jsonl_unchanged() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let (mode, _terminal, _faux, temp) = build_mode_with_store(Arc::clone(&store)).await;
            let path = temp.path().join("legacy-child.jsonl");
            let timestamp = "2026-06-27T00:00:00.000Z";
            let header = serde_json::json!({
                "type": "session", "version": 2, "id": "00000000-0000-7000-8000-000000000001",
                "timestamp": timestamp, "cwd": temp.path(),
            });
            let entry = |id: &str, parent_id: Option<&str>, text: &str| {
                serde_json::json!({
                    "type": "message", "id": id, "parentId": parent_id, "timestamp": timestamp,
                    "message": {"role": "user", "content": text, "timestamp": 0},
                })
            };
            let original = format!("{header}\n{}\n", entry("abcdef12", None, "legacy child prompt"));
            std::fs::write(&path, &original).expect("write legacy child transcript");
            spawn_agent(&store, "Child", Some(1), Some(&js_path(&path)), None);
            let _events = start(&mode).await;

            assert!(mode.select_agent_slot(1).unwrap());
            let chat = chat_text(&mode);
            assert!(chat.contains("legacy child prompt"), "{chat:?}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                original,
                "opening the view rewrote the transcript"
            );

            let updated = format!(
                "{original}{}\n",
                entry("abcdef13", Some("abcdef12"), "updated child prompt")
            );
            std::fs::write(&path, &updated).expect("update legacy child transcript");
            mode.reload_selected_agent_transcript().unwrap();
            let chat = chat_text(&mode);
            assert!(chat.contains("updated child prompt"), "{chat:?}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                updated,
                "reloading the view rewrote the transcript"
            );

            let messages =
                read_child_transcript(&js_path(&path), &js_path(temp.path())).expect("read child transcript");
            assert_eq!(messages.len(), 2);
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                updated,
                "reading child messages rewrote the transcript"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn child_transcript_view_resolves_archived_jsonl() {
    use crate::core::session_archive_storage::{archive_session_file, restore_archived_session_file};

    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().expect("temp dir");
            let (path, session_dir) =
                write_child_session(temp.path(), &js_path(temp.path()), &["archived child prompt"]);
            let archived = archive_session_file(&path).expect("archive child transcript");
            let plain_file = encode_node_utf8(&path);
            let archive_file = encode_node_utf8(&archived);
            let original = std::fs::read(&archive_file).expect("archived bytes");
            let store = test_store();
            spawn_agent(&store, "Child", Some(1), Some(&path), None);
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let _events = start(&mode).await;

            assert!(mode.select_agent_slot(1).unwrap());
            let chat = chat_text(&mode);
            assert!(chat.contains("archived child prompt"), "{chat:?}");
            assert_eq!(
                read_child_transcript(&path, &session_dir)
                    .expect("read archived child")
                    .len(),
                2
            );
            assert!(!Path::new(&plain_file).exists());
            assert_eq!(std::fs::read(&archive_file).unwrap(), original);

            assert!(mode.select_agent_view(&"main".into()).unwrap());
            assert_eq!(
                restore_archived_session_file(&archived).expect("restore child for update"),
                path
            );
            assert!(mode.select_agent_slot(1).unwrap());
            let mut manager = SessionManager::open(&path, Some(&session_dir), None).expect("open child for update");
            manager
                .append_message(AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text("newly archived child prompt".into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: 0.0,
                }))
                .expect("append child message");
            manager.persist_for_recovery().expect("persist child");
            drop(manager);
            assert_eq!(archive_session_file(&path).expect("archive updated child"), archived);
            let updated = std::fs::read(&archive_file).expect("updated archive bytes");

            mode.reload_selected_agent_transcript().unwrap();
            let chat = chat_text(&mode);
            assert!(chat.contains("newly archived child prompt"), "{chat:?}");
            assert!(!Path::new(&plain_file).exists());
            assert_eq!(std::fs::read(&archive_file).unwrap(), updated);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn child_transcript_reloads_after_a_watched_file_change() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let temp = tempfile::tempdir().expect("temp dir");
            let cwd = temp.path().join("repo");
            std::fs::create_dir_all(&cwd).expect("cwd");
            let (path, session_dir) = write_child_session(temp.path(), &js_path(&cwd), &["first child message"]);
            let store = test_store();
            spawn_agent(&store, "Child", Some(1), Some(&path), None);
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let _events = start(&mode).await;
            assert!(mode.select_agent_slot(1).unwrap());
            assert!(chat_text(&mode).contains("first child message"));

            let mut manager = SessionManager::open(&JsString::from(&path), Some(&JsString::from(&session_dir)), None)
                .expect("open child");
            manager
                .append_message(AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text("second child message".into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: 0.0,
                }))
                .expect("append child message");
            manager.persist_for_recovery().expect("persist child");

            let mut rendered = JsString::default();
            for _ in 0..400 {
                mode.poll_child_view_events();
                rendered = chat_text(&mode);
                if rendered.contains("second child message") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(rendered.contains("second child message"), "{rendered:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_context_exposes_autocomplete_and_editor_factories() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let runner = mode.session().extension_runner();
            let context = runner.create_context();
            let ui = context.ui().expect("ui context");

            let wrapped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let wrapped_by_factory = Arc::clone(&wrapped);
            ui.add_autocomplete_provider(Arc::new(move |provider| {
                wrapped_by_factory.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                provider
            }));
            mode.handle_ui_requests().await;
            assert_eq!(wrapped.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert_eq!(mode.autocomplete_provider_wrappers.borrow().len(), 1);
            assert!(mode.autocomplete_provider.borrow().is_some());

            let factory: ExtensionEditorFactory = Arc::new(|_tui, _theme, _keybindings| {
                Rc::new(RefCell::new(TestEditorComponent)) as Rc<RefCell<dyn EditorComponent>>
            });
            ui.set_editor_component(Some(Arc::clone(&factory)));
            mode.handle_ui_requests().await;
            assert!(ui.get_editor_component().is_some());
            assert!(
                !Rc::ptr_eq(
                    &mode.editor(),
                    &(mode.default_editor.clone() as Rc<RefCell<dyn EditorComponent>>)
                ),
                "custom editor must be mounted"
            );

            ui.set_editor_component(None);
            mode.handle_ui_requests().await;
            assert!(ui.get_editor_component().is_none());
            assert!(
                Rc::ptr_eq(
                    &mode.editor(),
                    &(mode.default_editor.clone() as Rc<RefCell<dyn EditorComponent>>)
                ),
                "default editor must be restored"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_factory_builds_real_custom_editor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let ui = mode.session().extension_runner().create_context().ui().unwrap();
            ui.set_editor_component(Some(Arc::new(|tui, theme, keybindings| {
                Rc::new(RefCell::new(
                    CustomEditor::new(Rc::new(tui), theme, keybindings, Default::default()).expect("custom editor"),
                ))
            })));
            mode.handle_ui_requests().await;
            terminal.borrow_mut().send_input("real editor");
            mode.ui.process_events();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "real editor");
            let lines = mode.editor().borrow_mut().render(40);
            assert!(lines.iter().any(|line| line.contains("real editor")));
            assert!(lines.iter().any(|line| line.contains(pi_tui::tui::CURSOR_MARKER)));
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            assert!(
                !mode.actions.borrow().is_empty(),
                "factory editor must inherit submit callback"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn custom_editor_uses_live_default_extension_shortcuts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use crate::core::extensions::{ExtensionApi, ExtensionFactory, LoadExtensionsResult};

            let runtime = crate::core::extensions::create_extension_runtime();
            let api_slot = Arc::new(Mutex::new(None));
            let factory: ExtensionFactory = Arc::new({
                let api_slot = Arc::clone(&api_slot);
                move |api: &ExtensionApi| {
                    *api_slot.lock().unwrap() = Some(api.clone());
                    Box::pin(async { Ok(()) })
                }
            });
            let extension = crate::core::extensions::load_extension_from_factory(
                factory,
                &"/tmp".into(),
                Arc::new(crate::core::event_bus::EventBusController::new()),
                runtime.clone(),
                &"/tmp/live-shortcuts".into(),
            )
            .await
            .unwrap();
            let loader = Arc::new(StaticResourceLoader {
                extensions: Some(LoadExtensionsResult {
                    extensions: vec![extension],
                    errors: Vec::new(),
                    runtime,
                }),
                ..Default::default()
            });
            let (mode, terminal, _faux, _temp) = build_mode_with_loader(loader, None).await;
            let mut events = start(&mode).await;
            let ui = mode.session().extension_runner().create_context().ui().unwrap();
            ui.set_editor_component(Some(Arc::new(|tui, theme, keybindings| {
                Rc::new(RefCell::new(
                    CustomEditor::new(Rc::new(tui), theme, keybindings, Default::default()).unwrap(),
                ))
            })));
            mode.handle_ui_requests().await;
            terminal.borrow_mut().send_input("ordinary input");
            mode.ui.process_events();
            assert_eq!(ui.get_editor_text().unwrap(), "ordinary input");

            let api = api_slot.lock().unwrap().take().unwrap();
            for text in ["first shortcut handler", "replacement shortcut handler"] {
                api.register_shortcut(
                    "alt+q".into(),
                    None,
                    Arc::new(move |ctx| {
                        Box::pin(async move {
                            ctx.ui()?.set_editor_text(&text.into())?;
                            Ok(())
                        })
                    }),
                )
                .unwrap();
                mode.setup_extension_shortcuts();
                terminal.borrow_mut().send_input("\x1bq");
                pump(&mode, &mut events, &terminal, |output| output.contains(text)).await;
                assert_eq!(ui.get_editor_text().unwrap(), text);
            }
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_factory_uses_base_fixed_cells() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode_with_store(test_store()).await;
            let _events = start(&mode).await;
            let ui = mode.session().extension_runner().create_context().ui().unwrap();
            ui.set_editor_component(Some(Arc::new(|tui, theme, kb| {
                let cell = tui.create_fixed_cell();
                cell.place(0, 0);
                assert!(
                    !cell.update(&JsString::from("x")),
                    "TS base cells request a render, not an immediate write"
                );
                cell.clear();
                Rc::new(RefCell::new(
                    CustomEditor::new(Rc::new(tui), theme, kb, Default::default()).unwrap(),
                ))
            })));
            mode.handle_ui_requests().await;
            terminal.borrow_mut().send_input("fixed-cell input");
            mode.ui.process_events();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "fixed-cell input");
            assert!(
                mode.editor()
                    .borrow_mut()
                    .render(30)
                    .iter()
                    .any(|line| line.contains(pi_tui::tui::CURSOR_MARKER))
            );
        })
        .await;
}

struct ReleaseInput {
    opted_in: bool,
    inputs: Arc<std::sync::Mutex<Vec<JsString>>>,
}
impl ExtensionUiComponent for ReleaseInput {
    fn render(&self, _: usize) -> Vec<JsString> {
        vec!["release fixture".into()]
    }
    fn wants_key_release(&self) -> bool {
        self.opted_in
    }
    fn handle_input(&self, data: &JsString) {
        self.inputs.lock().unwrap().push(data.clone());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_release_opt_in_reaches_real_tui() {
    assert!(!StaticWidget.wants_key_release());
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _, _temp) = build_mode().await;
            let _events = start(&mode).await;
            for opted_in in [false, true] {
                let inputs = Arc::new(std::sync::Mutex::new(Vec::new()));
                let captured = inputs.clone();
                let (send, _receive) = tokio::sync::oneshot::channel();
                mode.show_extension_custom(
                    Rc::new(move |_, _| {
                        crate::core::extensions::ready_custom_component(Box::new(ReleaseInput {
                            opted_in,
                            inputs: captured.clone(),
                        }))
                    }),
                    None,
                    send,
                )
                .unwrap();
                tokio::task::yield_now().await;
                terminal.borrow_mut().send_input("a");
                terminal.borrow_mut().send_input("\x1b[97;1:3u");
                mode.ui.process_events();
                assert_eq!(
                    *inputs.lock().unwrap(),
                    if opted_in { vec!["a", "\x1b[97;1:3u"] } else { vec!["a"] }
                );
                mode.restore_editor();
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_tui_lifecycle_is_synchronous_and_force_redraws() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let lifecycle_events = Rc::new(RefCell::new(Vec::new()));
            let observed_events = Rc::clone(&lifecycle_events);
            terminal.borrow_mut().lifecycle_observer = Some(Rc::new(move |event| {
                observed_events.borrow_mut().push(event);
                Ok(())
            }));
            let tui = mode.extension_factory_context().tui;
            mode.set_extension_header(Some(Arc::new(|_| {
                Ok(crate::core::extensions::types::ExtensionUiHeader {
                    component: Box::new(StaticWidget),
                    set_expanded: None,
                })
            })))
            .unwrap();
            mode.ui.render_now().unwrap();
            terminal.borrow_mut().writes.clear();
            tui.request_render_force();
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            assert!(
                terminal.borrow().output().contains("custom widget"),
                "forced redraw must repaint unchanged frame: {:?}",
                terminal.borrow().writes
            );
            terminal.borrow_mut().writes.clear();
            tui.stop().unwrap();
            assert_eq!(
                *lifecycle_events.borrow(),
                vec!["stop"],
                "stop must finish before returning"
            );
            lifecycle_events.borrow_mut().clear();
            terminal.borrow_mut().writes.clear();
            tui.start().unwrap();
            assert_eq!(
                *lifecycle_events.borrow(),
                vec!["start"],
                "start must finish before returning"
            );
            lifecycle_events.borrow_mut().clear();
            terminal.borrow_mut().writes.clear();
            tui.stop().unwrap();
            assert_eq!(*lifecycle_events.borrow(), vec!["stop"]);
            lifecycle_events.borrow_mut().clear();
            let error = TerminalRawModeError::new(true, "fixture raw-mode failure");
            terminal.borrow_mut().start_error = Some(error.clone());
            let actual = tui.start().unwrap_err();
            assert_eq!(
                *lifecycle_events.borrow(),
                vec!["start"],
                "failed start must reach the terminal"
            );
            assert_eq!(actual.thrown_value(), CallbackError::from(error.clone()).thrown_value());
            assert!(
                actual
                    .original
                    .as_ref()
                    .unwrap()
                    .downcast_ref::<TerminalRawModeError>()
                    .is_some_and(|original| original == &error)
            );
            terminal.borrow_mut().start_error = None;
        })
        .await;
}

struct FocusedExtensionInput(Arc<std::sync::atomic::AtomicBool>);

impl ExtensionUiComponent for FocusedExtensionInput {
    fn focused(&self) -> Option<bool> {
        Some(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn set_focused(&self, focused: bool) {
        self.0.store(focused, std::sync::atomic::Ordering::SeqCst);
    }

    fn render(&self, _width: usize) -> Vec<JsString> {
        vec![js_format!(
            "input{}",
            if self.focused() == Some(true) {
                pi_tui::tui::CURSOR_MARKER
            } else {
                ""
            }
        )]
    }
}

struct SizedExtensionInput {
    done: ExtensionUiDone,
    focus: std::sync::atomic::AtomicBool,
    rendered_width: Arc<std::sync::atomic::AtomicUsize>,
    disposed: Arc<std::sync::atomic::AtomicUsize>,
}

impl ExtensionUiComponent for SizedExtensionInput {
    fn handle_input(&self, data: &JsString) {
        if data == "\r" {
            self.done
                .call(Some(pi_js_compat::js_json!({"action":"Search","query":"x"})));
        }
    }
    fn width(&self) -> Option<pi_tui::tui::SizeValue> {
        Some(pi_tui::tui::SizeValue::Absolute(70.0))
    }
    fn focused(&self) -> Option<bool> {
        Some(self.focus.load(std::sync::atomic::Ordering::SeqCst))
    }
    fn set_focused(&self, focused: bool) {
        self.focus.store(focused, std::sync::atomic::Ordering::SeqCst);
    }
    fn render(&self, width: usize) -> Vec<JsString> {
        self.rendered_width.store(width, std::sync::atomic::Ordering::SeqCst);
        vec![js_format!(
            "overlay{}",
            if self.focused() == Some(true) {
                pi_tui::tui::CURSOR_MARKER
            } else {
                ""
            }
        )]
    }
    fn dispose(&self) {
        self.disposed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

struct LocalEditorForm {
    editor: RefCell<pi_tui::components::editor::Editor>,
    done: ExtensionUiDone,
}
impl ExtensionUiComponent for LocalEditorForm {
    fn render(&self, width: usize) -> Vec<JsString> {
        self.editor.borrow_mut().render(width)
    }
    fn handle_input(&self, data: &JsString) {
        if data == "\r" {
            self.done
                .call(Some(pi_js_compat::js_json!(self.editor.borrow().get_text())));
        } else {
            self.editor.borrow_mut().handle_input(&JsString::from(data));
        }
    }
}

struct RetainedOverlay {
    handle: Rc<RefCell<Option<Rc<dyn crate::core::extensions::ExtensionUiOverlayHandle>>>>,
    events: Arc<std::sync::Mutex<Vec<&'static str>>>,
    done: ExtensionUiDone,
}
impl ExtensionUiComponent for RetainedOverlay {
    fn render(&self, _: usize) -> Vec<JsString> {
        vec!["toggle".into()]
    }
    fn on_overlay_handle(&self, handle: Rc<dyn crate::core::extensions::ExtensionUiOverlayHandle>) {
        assert!(handle.is_focused());
        self.events.lock().unwrap().push("hook");
        *self.handle.borrow_mut() = Some(handle);
        let retained = self.handle.clone();
        let events = self.events.clone();
        let done = self.done.clone();
        tokio::task::spawn_local(async move {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            let handle = retained.borrow().clone().unwrap();
            handle.set_hidden(true);
            assert!(handle.is_hidden());
            assert!(!handle.is_focused());
            events.lock().unwrap().push("hidden");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            handle.set_hidden(false);
            assert!(!handle.is_hidden());
            assert!(handle.is_focused());
            events.lock().unwrap().push("shown");
            done.call(None);
        });
    }
    fn dispose(&self) {
        self.events.lock().unwrap().push("disposed");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_local_on_handle_retains_handle_for_later_timer() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let events = Arc::new(std::sync::Mutex::new(Vec::new()));
            let captured = events.clone();
            let option_events = events.clone();
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    crate::core::extensions::ready_custom_component(Box::new(RetainedOverlay {
                        handle: Rc::new(RefCell::new(None)),
                        events: captured.clone(),
                        done,
                    }))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    on_handle: Some(Arc::new(move |_| option_events.lock().unwrap().push("option"))),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            assert_eq!(*events.lock().unwrap(), vec!["hook", "option"]);
            assert_eq!(
                tokio::time::timeout(std::time::Duration::from_secs(2), receive)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap(),
                None
            );
            assert_eq!(
                *events.lock().unwrap(),
                vec!["hook", "option", "hidden", "shown", "disposed"]
            );
            assert!(!mode.ui.has_overlay_entries());
        })
        .await;
}

struct NestedInput {
    width: Arc<std::sync::atomic::AtomicUsize>,
    input: Arc<std::sync::Mutex<Vec<JsString>>>,
}
impl ExtensionUiComponent for NestedInput {
    fn render(&self, width: usize) -> Vec<JsString> {
        self.width.store(width, std::sync::atomic::Ordering::SeqCst);
        vec![JsString::from("nested")]
    }
    fn handle_input(&self, input: &JsString) {
        self.input.lock().unwrap().push(input.clone());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_nested_overlay_options_input_and_passive_focus() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let tui = mode.extension_factory_context().tui;
            let width = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let input = Arc::new(std::sync::Mutex::new(Vec::new()));
            let active = tui.show_overlay(
                Box::new(NestedInput {
                    width: width.clone(),
                    input: input.clone(),
                }),
                Some(crate::core::extensions::ExtensionUiOverlayOptions {
                    width: Some(pi_tui::tui::SizeValue::Absolute(23.0)),
                    ..Default::default()
                }),
            );
            mode.ui.render_now().unwrap();
            assert_eq!(width.load(std::sync::atomic::Ordering::SeqCst), 23);
            let passive = tui.show_overlay(
                Box::new(StaticWidget),
                Some(crate::core::extensions::ExtensionUiOverlayOptions {
                    non_capturing: true,
                    ..Default::default()
                }),
            );
            assert!(active.is_focused());
            assert!(!passive.is_focused());
            terminal.borrow_mut().send_input("nested key");
            mode.ui.process_events();
            assert_eq!(*input.lock().unwrap(), vec!["nested key"]);
            passive.focus();
            assert!(passive.is_focused());
            passive.unfocus();
            assert!(active.is_focused());
            active.set_hidden(true);
            assert!(!active.is_focused());
            active.set_hidden(false);
            assert!(active.is_focused());
            active.hide();
            assert!(mode.ui.has_overlay_entries(), "hide removes only its own entry");
            passive.hide();
            assert!(!mode.ui.has_overlay_entries());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_local_editor_nested_overlay_and_handle_callback() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
            let callback = observed.clone();
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(|context, done| {
                    let nested = context.tui.show_overlay(Box::new(StaticWidget), None);
                    assert!(nested.is_focused());
                    nested.set_hidden(true);
                    assert!(nested.is_hidden());
                    assert!(!nested.is_focused());
                    nested.set_hidden(false);
                    nested.focus();
                    assert!(nested.is_focused());
                    nested.unfocus();
                    assert!(!nested.is_focused());
                    nested.hide();
                    crate::core::extensions::ready_custom_component(Box::new(LocalEditorForm {
                        editor: RefCell::new(pi_tui::components::editor::Editor::new(
                            Rc::new(context.tui),
                            crate::modes::interactive::theme::get_editor_theme(),
                            pi_tui::components::editor::EditorOptions::default(),
                        )),
                        done,
                    }))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    on_handle: Some(Arc::new(move |handle| {
                        callback.lock().unwrap().push(handle.is_focused());
                        handle.set_hidden(true);
                        callback.lock().unwrap().push(handle.is_hidden());
                        handle.set_hidden(false);
                    })),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            assert_eq!(*observed.lock().unwrap(), vec![true, true]);
            terminal.borrow_mut().send_input("typed 🚀");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            assert_eq!(
                receive.await.unwrap().unwrap(),
                Some(pi_js_compat::js_json!("typed 🚀"))
            );
            assert!(!mode.ui.has_overlay_entries());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_custom_restores_text_saved_before_construction_only_without_overlay() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            for overlay in [false, true] {
                mode.editor().borrow_mut().set_text(&JsString::from("before")).unwrap();
                let editor = mode.editor();
                let (send, receive) = tokio::sync::oneshot::channel();
                mode.show_extension_custom(
                    Rc::new(move |context, done| {
                        editor.borrow_mut().set_text(&JsString::from("factory")).unwrap();
                        crate::core::extensions::ready_custom_component(Box::new(LocalEditorForm {
                            editor: RefCell::new(pi_tui::components::editor::Editor::new(
                                Rc::new(context.tui),
                                crate::modes::interactive::theme::get_editor_theme(),
                                pi_tui::components::editor::EditorOptions::default(),
                            )),
                            done,
                        }))
                    }),
                    Some(ExtensionUiCustomOptions {
                        overlay: Some(overlay),
                        ..Default::default()
                    }),
                    send,
                )
                .unwrap();
                tokio::task::yield_now().await;
                let ui = mode.ui_context();
                ui.set_editor_text(&JsString::from("during")).unwrap();
                mode.handle_ui_requests().await;
                assert_eq!(mode.editor().borrow().get_text().unwrap(), "during");
                terminal.borrow_mut().send_input("\r");
                mode.ui.process_events();
                assert_eq!(receive.await.unwrap().unwrap(), Some(pi_js_compat::js_json!("")));
                assert_eq!(
                    mode.editor().borrow().get_text().unwrap(),
                    if overlay { "during" } else { "before" }
                );
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_editor_mutations_render_without_manual_refresh() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let ui = mode.ui_context();

            terminal.borrow_mut().writes.clear();
            ui.set_editor_text(&JsString::from("set by extension")).unwrap();
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            let set_output = terminal.borrow().output();
            assert!(set_output.contains("set by extension"), "{set_output:?}");

            terminal.borrow_mut().writes.clear();
            ui.paste_to_editor(&JsString::from("pasted by extension")).unwrap();
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            let paste_output = terminal.borrow().output();
            assert!(paste_output.contains("pasted by extension"), "{paste_output:?}");
            mode.stop().unwrap();
        })
        .await;
}

struct AsyncEditorForm {
    form: LocalEditorForm,
    disposed: Arc<std::sync::atomic::AtomicUsize>,
}
impl ExtensionUiComponent for AsyncEditorForm {
    fn render(&self, width: usize) -> Vec<JsString> {
        self.form.render(width)
    }
    fn handle_input(&self, data: &JsString) {
        self.form.handle_input(&JsString::from(data));
    }
    fn dispose(&self) {
        self.disposed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_async_factory_settlement_orders_mount_restore_and_early_done() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            for overlay in [false, true] {
                for (early, reject) in [(false, false), (false, true), (true, false), (true, true)] {
                    assert_async_factory_settlement(&mode, &terminal, overlay, early, reject).await;
                }
            }
        })
        .await;
}

async fn assert_async_factory_settlement(
    mode: &InteractiveMode,
    terminal: &RefCell<CaptureTerminal>,
    overlay: bool,
    early: bool,
    reject: bool,
) {
    mode.editor().borrow_mut().set_text(&JsString::from("before")).unwrap();
    let editor = mode.ui.get_focused_component().unwrap();
    let (release, pending) = tokio::sync::oneshot::channel::<Result<(), JsString>>();
    let pending = Arc::new(std::sync::Mutex::new(Some(pending)));
    let handles = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = handles.clone();
    let disposed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted_disposal = disposed.clone();
    let ui = mode.ui_context();
    let mut result = Some(ui.custom(
        Arc::new(move |context, done| {
            let pending = pending.lock().unwrap().take().unwrap();
            let disposed = counted_disposal.clone();
            if early {
                done.call(Some(pi_js_compat::js_json!("early")));
            }
            Ok(Box::pin(async move {
                pending.await.unwrap()?;
                let component: Box<dyn ExtensionUiComponent> = Box::new(AsyncEditorForm {
                    form: LocalEditorForm {
                        editor: RefCell::new(pi_tui::components::editor::Editor::new(
                            Rc::new(context.tui),
                            crate::modes::interactive::theme::get_editor_theme(),
                            pi_tui::components::editor::EditorOptions::default(),
                        )),
                        done,
                    },
                    disposed,
                });
                Ok(component)
            }))
        }),
        Some(ExtensionUiCustomOptions {
            overlay: Some(overlay),
            on_handle: Some(Arc::new(move |_| {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })),
            ..Default::default()
        }),
    ));
    assert_pending_factory_keeps_editor(mode, terminal, &editor, ui.as_ref()).await;
    let early_result = if early {
        Some(result.take().unwrap().await)
    } else {
        None
    };
    release
        .send(if reject {
            Err(JsString::from("async failure"))
        } else {
            Ok(())
        })
        .unwrap();
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    if early {
        assert_eq!(early_result.unwrap().unwrap(), Some(pi_js_compat::js_json!("early")));
        assert!(!mode.ui.has_overlay_entries());
        assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
        assert_eq!(
            mode.editor().borrow().get_text().unwrap(),
            "during",
            "late settlement must not restore twice"
        );
    } else if reject {
        assert_eq!(result.take().unwrap().await, Err(CallbackError::new("async failure")));
        assert!(!mode.ui.has_overlay_entries());
        assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
        assert_eq!(
            mode.editor().borrow().get_text().unwrap(),
            if overlay { "during" } else { "before" }
        );
    } else {
        assert_eq!(mode.ui.has_overlay_entries(), overlay);
        assert!(!Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
        terminal.borrow_mut().writes.clear();
        mode.ui.render_now().unwrap();
        terminal.borrow_mut().send_input("\r");
        mode.ui.process_events();
        assert_eq!(result.take().unwrap().await.unwrap(), Some(pi_js_compat::js_json!("")));
        assert_eq!(
            mode.editor().borrow().get_text().unwrap(),
            if overlay { "during" } else { "before" }
        );
    }
    assert_eq!(
        disposed.load(std::sync::atomic::Ordering::SeqCst),
        usize::from(!early && !reject),
        "unmounted components must not receive dispose"
    );
    assert_eq!(
        handles.load(std::sync::atomic::Ordering::SeqCst),
        usize::from(overlay && !early && !reject)
    );
    assert!(!mode.ui.has_overlay_entries());
}

async fn assert_pending_factory_keeps_editor(
    mode: &InteractiveMode,
    terminal: &RefCell<CaptureTerminal>,
    editor: &ComponentRef,
    ui: &dyn ExtensionUiContext,
) {
    mode.handle_ui_requests().await;
    tokio::task::yield_now().await;
    assert!(!mode.ui.has_overlay_entries(), "pending factory must not mount");
    assert!(Rc::ptr_eq(editor, &mode.ui.get_focused_component().unwrap()));
    ui.set_editor_text(&JsString::from("during")).unwrap();
    mode.handle_ui_requests().await;
    terminal.borrow_mut().writes.clear();
    mode.ui.request_render_force();
    mode.ui.render_now().unwrap();
    assert!(
        JsString::join(&terminal.borrow().writes, "").contains("during"),
        "pending factory leaves editor visible"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_retained_done_after_rejection_preserves_unrelated_overlay() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            for overlay in [false, true] {
                for synchronous in [false, true] {
                    mode.editor().borrow_mut().set_text(&JsString::from("before")).unwrap();
                    let retained = Rc::new(RefCell::new(None::<ExtensionUiDone>));
                    let saved = retained.clone();
                    let (send, receive) = tokio::sync::oneshot::channel();
                    mode.show_extension_custom(
                        Rc::new(move |_, done| {
                            *saved.borrow_mut() = Some(done);
                            if synchronous {
                                Err(JsString::from("rejected"))
                            } else {
                                Ok(Box::pin(async { Err(JsString::from("rejected")) }))
                            }
                        }),
                        Some(ExtensionUiCustomOptions {
                            overlay: Some(overlay),
                            ..Default::default()
                        }),
                        send,
                    )
                    .unwrap();
                    tokio::task::yield_now().await;
                    assert_eq!(receive.await.unwrap(), Err(CallbackError::new("rejected")));
                    mode.editor()
                        .borrow_mut()
                        .set_text(&JsString::from("after rejection"))
                        .unwrap();
                    let unrelated = if overlay {
                        Some(
                            mode.extension_factory_context()
                                .tui
                                .show_overlay(Box::new(StaticWidget), None),
                        )
                    } else {
                        None
                    };
                    let done = retained.borrow().clone().unwrap();
                    done.call(None);
                    assert_eq!(
                        mode.ui.has_overlay_entries(),
                        overlay,
                        "Done after rejection must preserve unrelated overlays"
                    );
                    if let Some(unrelated) = unrelated {
                        assert!(unrelated.is_focused());
                        unrelated.hide();
                    }
                    assert_eq!(
                        mode.editor().borrow().get_text().unwrap(),
                        if overlay { "after rejection" } else { "before" }
                    );
                    mode.editor()
                        .borrow_mut()
                        .set_text(&JsString::from("after close"))
                        .unwrap();
                    done.call(None);
                    assert_eq!(
                        mode.editor().borrow().get_text().unwrap(),
                        "after close",
                        "only the first Done closes"
                    );
                }
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_unfocus_distinguishes_omitted_explicit_target_and_null() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let editor = mode.ui.get_focused_component().unwrap();
            let tui = mode.extension_factory_context().tui;
            let first = tui.show_overlay(Box::new(StaticWidget), None);
            let second = tui.show_overlay(Box::new(StaticWidget), None);
            assert!(second.is_focused());
            second.unfocus();
            assert!(first.is_focused(), "omitted target restores previous focus");
            second.focus();
            second.unfocus_to(Some(editor.clone()));
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            second.focus();
            second.unfocus_to(None);
            assert!(mode.ui.get_focused_component().is_none(), "explicit null clears focus");
            first.focus();
            second.unfocus_to(None);
            assert!(first.is_focused(), "unfocused handle must not change focus");
            first.hide();
            second.hide();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_factory_error_rejects_custom_without_changing_focus_or_overlay() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.editor()
                .borrow_mut()
                .set_text(&JsString::from("draft 🚀"))
                .unwrap();
            let focused = mode.ui.get_focused_component().unwrap();
            for overlay in [false, true] {
                let ui = mode.ui_context();
                let result = ui.custom(
                    Arc::new(|_, _| Err(JsString::from("fixture constructor failed"))),
                    Some(ExtensionUiCustomOptions {
                        overlay: Some(overlay),
                        overlay_options: Some(Arc::new(|| panic!("failed factory must not resolve options"))),
                        on_handle: Some(Arc::new(|_| panic!("failed factory must not mount"))),
                        ..Default::default()
                    }),
                );
                mode.handle_ui_requests().await;
                assert_eq!(result.await, Err(CallbackError::new("fixture constructor failed")));
                assert!(!mode.ui.has_overlay_entries());
                assert!(Rc::ptr_eq(&focused, &mode.ui.get_focused_component().unwrap()));
                assert_eq!(mode.editor().borrow().get_text().unwrap(), "draft 🚀");
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_factory_done_before_error_keeps_first_settlement() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let ui = mode.ui_context();
            let result = ui.custom(
                Arc::new(|_, done| {
                    done.call(Some(pi_js_compat::js_json!("closed first")));
                    Err(JsString::from("too late"))
                }),
                None,
            );
            mode.handle_ui_requests().await;
            assert_eq!(result.await.unwrap(), Some(pi_js_compat::js_json!("closed first")));
            assert!(!mode.ui.has_overlay_entries());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn closing_a_covered_extension_dialog_keeps_the_top_dialog_visible() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let first_done = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let first_capture = Rc::clone(&first_done);
            let first_disposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let first_disposed = first_disposals.clone();
            let (first_send, first_receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *first_capture.borrow_mut() = Some(done);
                    crate::core::extensions::ready_custom_component(Box::new(DisposableWidget(first_disposed.clone())))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(false),
                    ..Default::default()
                }),
                first_send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            let first_dialog = mode.editor_container.borrow().children()[0].clone();

            let second_done = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let second_capture = Rc::clone(&second_done);
            let second_disposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let second_disposed = second_disposals.clone();
            let (second_send, second_receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *second_capture.borrow_mut() = Some(done);
                    crate::core::extensions::ready_custom_component(Box::new(DisposableWidget(second_disposed.clone())))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(false),
                    ..Default::default()
                }),
                second_send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            let second_dialog = mode.editor_container.borrow().children()[0].clone();
            assert!(!Rc::ptr_eq(&first_dialog, &second_dialog));

            first_done.borrow().as_ref().unwrap().call(None);
            assert_eq!(first_receive.await.unwrap().unwrap(), None);
            assert_eq!(mode.editor_container.borrow().children().len(), 1);
            assert!(
                Rc::ptr_eq(&second_dialog, &mode.editor_container.borrow().children()[0]),
                "closing a covered dialog must keep the top dialog mounted"
            );
            assert_eq!(first_disposals.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert_eq!(second_disposals.load(std::sync::atomic::Ordering::SeqCst), 0);

            second_done.borrow().as_ref().unwrap().call(None);
            assert_eq!(second_receive.await.unwrap().unwrap(), None);
            assert!(Rc::ptr_eq(
                &mode.editor_handle.borrow(),
                &mode.editor_container.borrow().children()[0]
            ));
            assert_eq!(second_disposals.load(std::sync::atomic::Ordering::SeqCst), 1);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_input_stack_keeps_top_dialog_when_covered_input_cancels() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let editor = mode.editor_handle.borrow().clone();
            let (first_send, first_receive) = tokio::sync::oneshot::channel();
            mode.handle_ui_request(UiRequest::Input {
                title: "first".into(),
                placeholder: None,
                timeout: None,
                secret: false,
                signal: None,
                respond: first_send,
            })
            .await;
            let first = mode.editor_container.borrow().children()[0].clone();

            let (second_send, second_receive) = tokio::sync::oneshot::channel();
            mode.handle_ui_request(UiRequest::Input {
                title: "second".into(),
                placeholder: None,
                timeout: None,
                secret: false,
                signal: None,
                respond: second_send,
            })
            .await;
            let second = mode.editor_container.borrow().children()[0].clone();
            assert!(!Rc::ptr_eq(&first, &second));

            first.borrow_mut().handle_input(&"\x1b".into());
            assert_eq!(first_receive.await.unwrap(), None);
            assert!(
                Rc::ptr_eq(&second, &mode.editor_container.borrow().children()[0]),
                "canceling a covered input must leave the top input visible"
            );
            tokio::task::yield_now().await;

            second.borrow_mut().handle_input(&"\x1b".into());
            assert_eq!(second_receive.await.unwrap(), None);
            assert!(Rc::ptr_eq(&editor, &mode.editor_container.borrow().children()[0]));
            tokio::task::yield_now().await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn custom_editor_replacement_waits_for_extension_dialogs_to_close() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let done = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let capture = Rc::clone(&done);
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *capture.borrow_mut() = Some(done);
                    crate::core::extensions::ready_custom_component(Box::new(StaticWidget))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(false),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            let dialog = mode.editor_container.borrow().children()[0].clone();
            let factory: ExtensionEditorFactory =
                Arc::new(|_, _, _| Rc::new(RefCell::new(TestEditorComponent)) as Rc<RefCell<dyn EditorComponent>>);

            mode.set_custom_editor_component(Some(factory)).unwrap();
            assert!(
                Rc::ptr_eq(&dialog, &mode.editor_container.borrow().children()[0]),
                "custom editor replacement must not displace an open dialog"
            );
            done.borrow().as_ref().unwrap().call(None);
            assert_eq!(receive.await.unwrap().unwrap(), None);
            assert!(Rc::ptr_eq(
                &mode.editor_handle.borrow(),
                &mode.editor_container.borrow().children()[0]
            ));
            assert!(
                !Rc::ptr_eq(
                    &mode.editor(),
                    &(mode.default_editor.clone() as Rc<RefCell<dyn EditorComponent>>)
                ),
                "the replacement editor must appear when the dialog closes"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn reset_extension_ui_disposes_all_editor_dialogs_without_double_disposal() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let disposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let retained = Rc::new(RefCell::new(Vec::new()));

            for _ in 0..2 {
                let (send, _receive) = tokio::sync::oneshot::channel();
                let disposed = disposals.clone();
                let retained_done = Rc::clone(&retained);
                mode.show_extension_custom(
                    Rc::new(move |_, done| {
                        retained_done.borrow_mut().push(done);
                        crate::core::extensions::ready_custom_component(Box::new(DisposableWidget(disposed.clone())))
                    }),
                    Some(ExtensionUiCustomOptions {
                        overlay: Some(false),
                        ..Default::default()
                    }),
                    send,
                )
                .unwrap();
                tokio::task::yield_now().await;
            }

            mode.reset_extension_ui().unwrap();
            assert!(Rc::ptr_eq(
                &mode.editor_handle.borrow(),
                &mode.editor_container.borrow().children()[0]
            ));
            assert_eq!(disposals.load(std::sync::atomic::Ordering::SeqCst), 2);
            for done in retained.borrow().iter() {
                done.call(None);
            }
            assert_eq!(
                disposals.load(std::sync::atomic::Ordering::SeqCst),
                2,
                "late Done must not dispose a reset dialog again"
            );
            assert!(Rc::ptr_eq(
                &mode.editor_handle.borrow(),
                &mode.editor_container.borrow().children()[0]
            ));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn reset_extension_ui_removes_custom_overlays_and_preserves_other_overlays() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let unrelated = mode.ui.show_overlay(component(Text::new("unrelated", 1, 0)), None);
            let disposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let retained = Rc::new(RefCell::new(Vec::new()));

            for _ in 0..2 {
                let (send, _receive) = tokio::sync::oneshot::channel();
                let disposed = disposals.clone();
                let retained_done = Rc::clone(&retained);
                mode.show_extension_custom(
                    Rc::new(move |_, done| {
                        retained_done.borrow_mut().push(done);
                        crate::core::extensions::ready_custom_component(Box::new(DisposableWidget(disposed.clone())))
                    }),
                    Some(ExtensionUiCustomOptions {
                        overlay: Some(true),
                        ..Default::default()
                    }),
                    send,
                )
                .unwrap();
                tokio::task::yield_now().await;
            }

            assert!(!unrelated.is_focused());
            assert!(mode.ui.has_overlay_entries());
            mode.reset_extension_ui().unwrap();
            assert!(mode.ui.has_overlay_entries(), "reset must preserve unrelated overlays");
            unrelated.focus();
            assert!(unrelated.is_focused(), "reset must preserve unrelated overlays");
            assert_eq!(disposals.load(std::sync::atomic::Ordering::SeqCst), 2);
            for done in retained.borrow().iter() {
                done.call(None);
            }
            assert_eq!(
                disposals.load(std::sync::atomic::Ordering::SeqCst),
                2,
                "late done must not dispose twice"
            );
            assert!(unrelated.is_focused(), "late done must not close unrelated overlays");
            unrelated.hide();
            assert!(
                !mode.ui.has_overlay_entries(),
                "reset must remove every extension overlay"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_done_removes_its_overlay_without_closing_a_newer_overlay() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let retained = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let capture = Rc::clone(&retained);
            let disposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let disposed = disposals.clone();
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *capture.borrow_mut() = Some(done);
                    crate::core::extensions::ready_custom_component(Box::new(DisposableWidget(disposed.clone())))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;

            let unrelated = mode
                .extension_factory_context()
                .tui
                .show_overlay(Box::new(StaticWidget), None);
            assert!(unrelated.is_focused());
            retained.borrow().as_ref().unwrap().call(None);
            assert_eq!(receive.await.unwrap().unwrap(), None);
            assert!(unrelated.is_focused(), "Done must remove its own overlay");
            assert_eq!(disposals.load(std::sync::atomic::Ordering::SeqCst), 1);
            unrelated.hide();
            assert!(
                !mode.ui.has_overlay_entries(),
                "the custom overlay must not remain underneath"
            );
            assert_eq!(disposals.load(std::sync::atomic::Ordering::SeqCst), 1);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_overlay_uses_component_width_and_closes_once() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.ui.set_show_hardware_cursor(true);
            let width = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let disposed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let done = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let (w, d, callback) = (width.clone(), disposed.clone(), done.clone());
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *callback.borrow_mut() = Some(done.clone());
                    crate::core::extensions::ready_custom_component(Box::new(SizedExtensionInput {
                        done,
                        focus: std::sync::atomic::AtomicBool::new(false),
                        rendered_width: w.clone(),
                        disposed: d.clone(),
                    }))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            terminal.borrow_mut().writes.clear();
            mode.ui.render_now().unwrap();
            assert_eq!(width.load(std::sync::atomic::Ordering::SeqCst), 70);
            assert!(
                JsString::join(&terminal.borrow().writes, "").contains("\x1b[13G"),
                "centered 70-cell overlay plus seven input cells must position hardware cursor at column 13"
            );
            assert!(
                !JsString::join(&terminal.borrow().writes, "").contains(pi_tui::tui::CURSOR_MARKER),
                "renderer must consume cursor markers"
            );
            let done = done.borrow().clone().unwrap();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            assert_eq!(
                receive.await.unwrap().unwrap(),
                Some(pi_js_compat::js_json!({"action":"Search","query":"x"}))
            );
            assert!(!mode.ui.has_overlay_entries());
            assert_eq!(disposed.load(std::sync::atomic::Ordering::SeqCst), 1);
            done.call(None);
            assert_eq!(disposed.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert!(
                mode.editor()
                    .borrow_mut()
                    .render(40)
                    .iter()
                    .any(|line| line.contains(pi_tui::tui::CURSOR_MARKER))
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_overlay_explicit_options_and_synchronous_close() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let width = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let captured = width.clone();
            let done = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let callback = done.clone();
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *callback.borrow_mut() = Some(done.clone());
                    crate::core::extensions::ready_custom_component(Box::new(SizedExtensionInput {
                        done,
                        focus: std::sync::atomic::AtomicBool::new(false),
                        rendered_width: captured.clone(),
                        disposed: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    }))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    overlay_options: Some(Arc::new(|| crate::core::extensions::types::ExtensionUiOverlayOptions {
                        width: Some(pi_tui::tui::SizeValue::Absolute(47.0)),
                        ..Default::default()
                    })),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            mode.ui.render_now().unwrap();
            assert_eq!(width.load(std::sync::atomic::Ordering::SeqCst), 47);
            done.borrow().clone().unwrap().call(None);
            assert_eq!(receive.await.unwrap().unwrap(), None);
            assert!(!mode.ui.has_overlay_entries());
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(|_, done| {
                    done.call(Some(pi_js_compat::js_json!("immediate")));
                    crate::core::extensions::ready_custom_component(Box::new(StaticWidget))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            assert_eq!(
                receive.await.unwrap().unwrap(),
                Some(pi_js_compat::js_json!("immediate"))
            );
            assert!(
                !mode.ui.has_overlay_entries(),
                "factory completed synchronously: do not mount"
            );
            let (send, receive) = tokio::sync::oneshot::channel();
            let callback = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let captured = callback.clone();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *captured.borrow_mut() = Some(done);
                    crate::core::extensions::ready_custom_component(Box::new(StaticWidget))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(false),
                    overlay_options: Some(Arc::new(|| panic!("non-overlay UI must not resolve overlay options"))),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            callback.borrow().clone().unwrap().call(None);
            assert_eq!(receive.await.unwrap().unwrap(), None);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_overlay_focus_emits_cursor_and_restores_editor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let focused = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let state = focused.clone();
            let (send, _receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, _| {
                    crate::core::extensions::ready_custom_component(Box::new(FocusedExtensionInput(state.clone())))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            assert!(focused.load(std::sync::atomic::Ordering::SeqCst));
            let component = mode.ui.get_focused_component().unwrap();
            assert_eq!(
                component.borrow_mut().render(40),
                vec![format!("input{}", pi_tui::tui::CURSOR_MARKER)]
            );
            mode.ui.hide_overlay();
            assert!(!focused.load(std::sync::atomic::Ordering::SeqCst));
            assert!(
                mode.editor()
                    .borrow_mut()
                    .render(40)
                    .iter()
                    .any(|line| line.contains(pi_tui::tui::CURSOR_MARKER))
            );
        })
        .await;
}

async fn build_mode_with_custom_entry_renderer() -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    let runtime = crate::core::extensions::create_extension_runtime();
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(|api| {
        api.register_entry_renderer(
            "test-entry",
            Arc::new(|entry, _options, _theme| {
                let message = entry
                    .data
                    .as_ref()
                    .and_then(|data| data.get("message"))
                    .and_then(JsValue::as_string)
                    .cloned()
                    .unwrap_or_default();
                Some(component(Text::new(
                    encode_node_utf8(&(JsString::from("[Custom]\n") + message)),
                    0,
                    0,
                )))
            }),
        )
        .expect("entry renderer");
        Box::pin(async { Ok(()) })
    });
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &JsString::from("/tmp"),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &JsString::from("/tmp/test-extension"),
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
    build_mode_with_loader(loader, None).await
}

async fn build_mode_with_custom_message_renderers() -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    let runtime = crate::core::extensions::create_extension_runtime();
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(|api| {
        api.register_message_renderer(
            JsString::from_utf16(vec![0xd800]),
            Arc::new(|message, _, _| {
                assert_eq!(message.custom_type.units(), &[0xd800]);
                Some(component(Text::new("surrogate-handler", 0, 0)))
            }),
        )
        .unwrap();
        api.register_message_renderer(
            "�",
            Arc::new(|message, _, _| {
                assert_eq!(message.custom_type.units(), &[0xfffd]);
                Some(component(Text::new("replacement-handler", 0, 0)))
            }),
        )
        .unwrap();
        api.register_message_renderer(
            "supervisor",
            Arc::new(|message, _, _| {
                Some(component(Text::new(
                    js_format!("Supervisor renderer: {}", message.custom_type),
                    0,
                    0,
                )))
            }),
        )
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &JsString::from("/tmp"),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &JsString::from("/tmp/raw-role-extension"),
    )
    .await
    .unwrap();
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(crate::core::extensions::LoadExtensionsResult {
            extensions: vec![extension],
            errors: vec![],
            runtime,
        }),
        ..Default::default()
    }) as Arc<dyn crate::core::resource_loader::ResourceLoader>;
    build_mode_with_loader(loader, None).await
}

async fn render_lossless_custom_type(custom_type: JsString) -> JsString {
    use crate::core::messages::{CustomMessageContent, create_custom_message};

    let (mode, _, _, _temp) = build_mode_with_custom_message_renderers().await;
    let _events = start(&mode).await;
    let message = create_custom_message(
        &custom_type,
        CustomMessageContent::Text("raw-role-content".into()),
        true,
        None,
        "2026-11-30T00:00:00.000Z",
    );
    mode.add_message_to_chat(&message, false);
    JsString::join(mode.chat_container.borrow_mut().render(80), "\n")
}

#[tokio::test(flavor = "current_thread")]
async fn lossless_surrogate_custom_type_selects_its_distinct_callback() {
    let output = tokio::task::LocalSet::new()
        .run_until(render_lossless_custom_type(JsString::from_utf16(vec![0xd800])))
        .await;
    assert!(output.contains("surrogate-handler"));
    assert!(!output.contains("replacement-handler"));
}

#[tokio::test(flavor = "current_thread")]
async fn lossless_replacement_custom_type_selects_its_distinct_callback() {
    let output = tokio::task::LocalSet::new()
        .run_until(render_lossless_custom_type("�".into()))
        .await;
    assert!(output.contains("replacement-handler"));
    assert!(!output.contains("surrogate-handler"));
}

#[tokio::test(flavor = "current_thread")]
async fn custom_message_renderers_and_default_labels_use_custom_type() {
    use crate::core::messages::{CustomMessageContent, create_custom_message};

    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode_with_custom_message_renderers().await;
            let _events = start(&mode).await;
            for (custom_type, content) in [("supervisor", "Hello"), ("unregistered", "Default message body")] {
                let message = create_custom_message(
                    &custom_type.into(),
                    CustomMessageContent::Text(content.into()),
                    true,
                    None,
                    "2026-11-30T00:00:00.000Z",
                );
                mode.add_message_to_chat(&message, false);
            }
            let chat = encode_node_utf8(&chat_text(&mode));
            assert!(chat.contains("Supervisor renderer: supervisor"), "{chat}");
            assert!(chat.contains("[unregistered]"), "{chat}");
            assert!(chat.contains("Default message body"), "{chat}");
            assert!(!chat.contains("[custom]"), "{chat}");
            mode.stop().unwrap();
        })
        .await;
}

/// QA r85: a message appended just before the transcript is rebuilt from session state (a cwd
/// recovery notice sent before the session relocates) must not be drawn again when its queued
/// event is handled after the rebuild.
#[tokio::test(flavor = "current_thread")]
async fn message_events_queued_before_a_transcript_rebuild_are_not_drawn_twice() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            mode.session()
                .send_custom_message(
                    &"process_cwd_recovered".into(),
                    pi_agent_core::harness::messages::CustomMessageContent::Text("Recovered once.".into()),
                    true,
                    None,
                    Some(false),
                    None,
                )
                .await
                .unwrap();
            mode.render_current_session_state();
            pump(&mode, &mut events, &terminal, |_| true).await;
            let chat = encode_node_utf8(&chat_text(&mode));
            assert_eq!(chat.matches("Recovered once.").count(), 1, "{chat}");
            mode.stop().unwrap();
        })
        .await;
}

fn custom_entry(message: &str) -> crate::core::session_manager::CustomEntry {
    crate::core::session_manager::CustomEntry {
        custom_type: JsString::from("test-entry"),
        data: Some(pi_js_compat::js_json!({"message": message})),
        id: JsString::from("entry-1"),
        parent_id: None,
        timestamp: JsString::from("2026-06-27T00:00:00.000Z"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn entry_appended_renders_registered_custom_entries() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode_with_custom_entry_renderer().await;
            let _events = start(&mode).await;
            let resources = JsString::join(mode.loaded_resources_container.borrow_mut().render(80), "\n");
            assert!(resources.contains("test-extension"), "{resources:?}");
            mode.handle_event(AgentSessionEvent::EntryAppended(
                crate::core::agent_session::EntryAppendedEvent {
                    event_type: "entry_appended",
                    entry: SessionEntry::Known(KnownSessionEntry::Custom(custom_entry("appended entry"))),
                },
            ));
            let chat = chat_text(&mode);
            assert!(chat.contains("appended entry"), "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn rendered_message_history_persistence_error_bubbles_before_later_work() {
    tokio::task::LocalSet::new().run_until(async {
            let (mode, _terminal, _faux, temp) = build_mode().await;
            let database = temp.path().join("failing-history.db");
            let editor = CustomEditor::new(
                Rc::new(InteractiveTuiHost(Rc::clone(&mode.ui))),
                crate::modes::interactive::theme::get_editor_theme(),
                KeybindingsManager::new(Default::default(), None),
                CustomEditorOptions {
                    prompt_history_control_db_path: Some(database.display().to_string().into()),
                    ..Default::default()
                },
            ).unwrap();
            let editor = Rc::new(RefCell::new(editor));
            *mode.editor.borrow_mut() = editor.clone();
            let connection = rusqlite::Connection::open(&database).unwrap();
            connection.execute_batch("CREATE TRIGGER deny_history BEFORE INSERT ON prompt_history BEGIN SELECT RAISE(ABORT, 'history-write-failed'); END;").unwrap();
            let message = AgentMessage::User(pi_ai::types::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text("persist me".into()),
                input_source: None,
                provider_native: None,
                timestamp: 1.0,
            });
            let result = crate::utils::uncaught::catch_panics(|| mode.add_message_to_chat(&message, true));
            assert!(result.is_err(), "frozen render aborts when inherited addToHistory throws");
            let error = result.unwrap_err();
            assert!(format_uncaught(error.as_ref()).contains("history-write-failed"));
            assert_eq!(editor.borrow().get_history(), vec![JsString::from("persist me")]);
            assert_eq!(connection.query_row("SELECT count(*) FROM prompt_history", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
        }).await;
}

/// Slash input never steers the selected child.
#[tokio::test(flavor = "current_thread")]
async fn unknown_slash_command_is_not_steered_to_the_selected_agent() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let id = spawn_agent(&store, "writer", Some(1), Some(&"/tmp/child.jsonl".into()), None);
            let mut child = store.get_agent(&id).unwrap();
            child.parent_id = Some("main".into());
            child.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
            let steered = Arc::new(Mutex::new(Vec::<String>::new()));
            let recorded = Arc::clone(&steered);
            let (mode, _terminal, _faux, _temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                TestModeSetup {
                    multi_agent_store: Some(store.clone()),
                    steer_multi_agent: Some(Arc::new(move |_, message, _| {
                        recorded.lock().unwrap().push(format!("{message:?}"));
                        Box::pin(async { Ok(()) })
                    })),
                    ..Default::default()
                },
            )
            .await;
            assert!(matches!(
                store.select_agent_view_with_status(&id),
                crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
            ));
            mode.submit("/madeup".into()).await.unwrap();
            let input = take_test_user_input(&mode).await;
            mode.submit_main_loop_input(&input).await;
            assert!(steered.lock().unwrap().is_empty());
            assert!(
                chat_text(&mode).contains("Unknown slash command: /madeup"),
                "{:?}",
                chat_text(&mode)
            );
        })
        .await;
}

/// A rejected steer shows the coordinator error unchanged.
#[tokio::test(flavor = "current_thread")]
async fn rejected_child_steering_shows_the_coordinator_error() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let id = spawn_agent(&store, "writer", Some(1), Some(&"/tmp/child.jsonl".into()), None);
            let mut child = store.get_agent(&id).unwrap();
            child.parent_id = Some("main".into());
            child.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
            let (mode, _terminal, _faux, _temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                TestModeSetup {
                    multi_agent_store: Some(store.clone()),
                    steer_multi_agent: Some(Arc::new(|agent_id, _, _| {
                        Box::pin(async move {
                            Err(JsString::from("Could not steer ") + &agent_id + ": runtime ownership unavailable")
                        })
                    })),
                    ..Default::default()
                },
            )
            .await;
            assert!(matches!(
                store.select_agent_view_with_status(&id),
                crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
            ));
            mode.submit("check the config".into()).await.unwrap();
            let chat = chat_text(&mode);
            let expected = format!(
                "Error: Could not steer {}: runtime ownership unavailable",
                id.to_utf8_lossy()
            );
            assert!(chat.contains(&expected), "{chat:?}");
            assert!(!chat.contains("Could not steer writer"), "{chat:?}");
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "check the config");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn escape_cancellation_reports_the_returned_child_outcome() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (outcome, expected) in [
                (Ok(AgentLifecycle::Aborted), "Cancelled writer."),
                (Ok(AgentLifecycle::Cancelling), "Cancellation requested for writer."),
                (
                    Err(JsString::from("mutation_rejected")),
                    "Could not cancel writer: mutation_rejected",
                ),
            ] {
                let store = test_store();
                let id = spawn_agent(&store, "writer", Some(1), Some(&"/tmp/child.jsonl".into()), None);
                let mut child = store.get_agent(&id).unwrap();
                child.parent_id = Some("main".into());
                child.revision += 1;
                store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
                let (mode, _terminal, _faux, _temp) = build_mode_with_extra_providers(
                    StaticResourceLoader::new(),
                    None,
                    SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                    Vec::new(),
                    serde_json::Map::new(),
                    false,
                    TestModeSetup {
                        multi_agent_store: Some(store.clone()),
                        cancel_multi_agent: Some(Arc::new(move |_| {
                            let outcome = outcome.clone();
                            Box::pin(async move { Ok(outcome) })
                        })),
                        ..Default::default()
                    },
                )
                .await;
                assert!(matches!(
                    store.select_agent_view_with_status(&id),
                    crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
                ));
                assert!(mode.cancel_selected_agent_turn());
                for _ in 0..20 {
                    tokio::task::yield_now().await;
                }
                let shown = chat_text(&mode) + &status_text(&mode);
                assert!(shown.contains(expected), "{expected}: {shown:?}");
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn selected_agent_history_persistence_error_is_reported_and_restores_submitted_text() {
    tokio::task::LocalSet::new().run_until(async {
            let store = test_store();
            let id = spawn_agent(&store, "writer", Some(1), Some(&"/tmp/child.jsonl".into()), None);
            let mut child = store.get_agent(&id).unwrap();
            child.parent_id = Some("main".into());
            child.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
            let (mode, _terminal, _faux, temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(), None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(), serde_json::Map::new(), false,
                TestModeSetup {
                    multi_agent_store: Some(store.clone()),
                    steer_multi_agent: Some(Arc::new(|_, _, _| Box::pin(async { Ok(()) }))),
                    ..Default::default()
                },
            ).await;
            assert!(matches!(store.select_agent_view_with_status(&id), crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)));
            let database = temp.path().join("failing-steering-history.db");
            let editor = CustomEditor::new(
                Rc::new(InteractiveTuiHost(Rc::clone(&mode.ui))),
                crate::modes::interactive::theme::get_editor_theme(),
                KeybindingsManager::new(Default::default(), None),
                CustomEditorOptions {
                    prompt_history_control_db_path: Some(database.display().to_string().into()),
                    ..Default::default()
                },
            ).unwrap();
            let editor = Rc::new(RefCell::new(editor));
            *mode.editor.borrow_mut() = editor.clone();
            let connection = rusqlite::Connection::open(&database).unwrap();
            connection.execute_batch("CREATE TRIGGER deny_history BEFORE INSERT ON prompt_history BEGIN SELECT RAISE(ABORT, 'history-write-failed'); END;").unwrap();
            assert!(mode.submit_selected_agent_steering(&"persist me".into(), &" persist me ".into()).await.unwrap());
            assert_eq!(editor.borrow().get_text(), " persist me ");
            assert!(chat_text(&mode).contains("history-write-failed"));
            assert_eq!(editor.borrow().get_history(), vec![JsString::from("persist me")]);
            assert_eq!(connection.query_row("SELECT count(*) FROM prompt_history", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
        }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn initial_render_adds_interactive_user_messages_to_editor_history() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let user = |text: &str, input_source| {
                AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text(text.into()),
                    input_source,
                    provider_native: None,
                    timestamp: 1.0,
                })
            };
            {
                let session = mode.session();
                let mut manager = session.session_manager();
                manager.append_message(user("typed prompt", None)).expect("typed");
                manager
                    .append_message(user("extension prompt", Some(pi_ai::types::InputSource::Extension)))
                    .expect("extension");
                manager
                    .append_message(user(
                        "<skill name=\"demo\" location=\"/skills/demo/SKILL.md\">\nbody\n</skill>",
                        None,
                    ))
                    .expect("skill");
            }
            mode.render_initial_messages();
            let history = mode.default_editor.borrow().get_history();
            assert!(history.iter().any(|entry| entry == "typed prompt"), "{history:?}");
            assert!(!history.iter().any(|entry| entry == "extension prompt"), "{history:?}");
            assert!(!history.iter().any(|entry| entry.starts_with("<skill")), "{history:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn render_session_entries_renders_persisted_custom_entries() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode_with_custom_entry_renderer().await;
            let _events = start(&mode).await;
            mode.render_session_entries(&[SessionEntry::Known(KnownSessionEntry::Custom(custom_entry(
                "persisted entry",
            )))]);
            let chat = chat_text(&mode);
            assert!(chat.contains("persisted entry"), "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn message_end_ignores_removed_cache_notice_setting() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let settings = crate::core::settings_manager::Settings::from_iter([(
                "showCacheMissNotices".into(),
                JsValue::Bool(true),
            )]);
            mode.session().settings_manager().apply_overrides(&settings);
            let previous = faux_assistant_message(
                "previous",
                pi_ai::providers::faux::FauxAssistantMessageOptions {
                    timestamp: Some(0.0),
                    ..Default::default()
                },
            );
            let mut previous = previous;
            previous.provider = "test-provider".to_owned();
            previous.model = "test-model".to_owned();
            previous.usage.cache_write = 100_000.0;
            previous.usage.cost.cache_write = 0.375;
            previous.usage.cost.total = 0.375;
            mode.session()
                .session_manager()
                .append_message(AgentMessage::Assistant(Box::new(previous)))
                .expect("previous assistant");

            let mut current = faux_assistant_message(
                "current",
                pi_ai::providers::faux::FauxAssistantMessageOptions {
                    timestamp: Some(600_000.0),
                    ..Default::default()
                },
            );
            current.provider = "test-provider".to_owned();
            current.model = "test-model".to_owned();
            current.usage.cache_write = 110_000.0;
            current.usage.cost.cache_write = 0.4125;
            current.usage.cost.total = 0.4125;
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: AgentMessage::Assistant(Box::new(current.clone())),
            }));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(Box::new(current)),
            }));
            let chat = chat_text(&mode);
            assert!(chat.contains("current"), "{chat:?}");
            assert!(
                !chat.contains("Cache miss"),
                "removed setting must not create old-only notices: {chat:?}"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn render_session_entries_excludes_marked_duplicate_assistant_turn() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let mut first = faux_assistant_message("repeated answer", Default::default());
            first.timestamp = 1_000.0;
            let duplicate = first.clone();
            let first_message = AgentMessage::Assistant(Box::new(first));
            let duplicate_message = AgentMessage::Assistant(Box::new(duplicate));
            mode.session().session_manager().append_message(first_message).unwrap();
            mode.session()
                .session_manager()
                .append_message(duplicate_message.clone())
                .unwrap();

            mode.handle_event(AgentSessionEvent::Message(
                crate::core::agent_session::AgentMessageEvent {
                    event: AgentEvent::MessageEnd {
                        message: duplicate_message,
                    },
                    runtime_message_marker: Some(RuntimeMessageMarker::DuplicateTurnAssistant),
                },
            ));
            mode.chat_container.borrow_mut().clear();
            mode.rebuild_chat_from_messages();

            let chat = chat_text(&mode);
            assert_eq!(
                chat.to_utf8()
                    .expect("rendered chat fixture is valid UTF-8")
                    .matches("repeated answer")
                    .count(),
                1,
                "{chat:?}"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn render_session_entries_replays_tool_calls_and_results() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let mut assistant = faux_assistant_message(
                pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
                    "bash",
                    JsObject::from_iter([("command".into(), JsValue::String("echo replayed".into()))]),
                    Some("call-1".to_owned()),
                )]),
                pi_ai::providers::faux::FauxAssistantMessageOptions::default(),
            );
            assistant.stop_reason = pi_ai::types::StopReason::ToolUse;
            let result = pi_ai::types::ToolResultMessage {
                role: pi_ai::types::ToolResultRole::Tag,
                tool_call_id: "call-1".to_owned(),
                tool_name: "bash".to_owned(),
                content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                    "replayed tool output",
                ))],
                details: None,
                is_error: false,
                timestamp: 0.0,
            };
            let entries = vec![
                SessionEntry::Known(KnownSessionEntry::Message(
                    crate::core::session_manager::SessionMessageEntry {
                        mailbox_store_refs: None,
                        id: JsString::from("m1"),
                        parent_id: None,
                        timestamp: JsString::from("2026-06-27T00:00:00.000Z"),
                        message: Box::new(AgentMessage::Assistant(Box::new(assistant))),
                    },
                )),
                SessionEntry::Known(KnownSessionEntry::Message(
                    crate::core::session_manager::SessionMessageEntry {
                        mailbox_store_refs: None,
                        id: JsString::from("m2"),
                        parent_id: Some(JsString::from("m1")),
                        timestamp: JsString::from("2026-06-27T00:00:01.000Z"),
                        message: Box::new(AgentMessage::ToolResult(result)),
                    },
                )),
            ];
            mode.render_session_entries(&entries);
            let chat = chat_text(&mode);
            assert!(chat.contains("replayed tool output"), "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn text_only_partial_tool_result_requests_render_before_the_next_event() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let args = JsValue::Object(JsObject::default());
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionStart {
                tool_call_id: "partial-call".to_owned(),
                tool_name: "stream_text".to_owned(),
                args: args.clone(),
                started_at: mode.now_millis(),
            }));
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            terminal.borrow_mut().writes.clear();

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionUpdate {
                tool_call_id: "partial-call".to_owned(),
                tool_name: "stream_text".to_owned(),
                args,
                partial_result: pi_agent_core::agent::types::AgentToolResult::text("fresh partial result"),
            }));
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            let output = terminal.borrow().output();
            assert!(output.contains("fresh partial result"), "{output:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn rebuilding_chat_preserves_live_tool_output_and_stops_timer_after_completion() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let call_id = "call-live";
            let args = JsValue::Object(JsObject::from_iter([(
                "command".into(),
                JsValue::String("echo live".into()),
            )]));
            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);
            let loader = mode.create_working_loader(mode.get_working_loader_indicator(WorkingLoaderView::Main));
            *mode.loading_animation.borrow_mut() = Some(Rc::clone(&loader));
            *mode.interaction.working_loader_view.borrow_mut() = Some(WorkingLoaderView::Main);
            mode.status_container.borrow_mut().add_child(loader);
            mode.ensure_tool_component("bash", call_id, args.clone());
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionStart {
                tool_call_id: call_id.to_owned(),
                tool_name: "bash".to_owned(),
                args,
                started_at: clock.0.get(),
            }));
            let tool = mode
                .pending_tools
                .borrow()
                .get(&JsString::from(call_id))
                .cloned()
                .expect("live tool component");
            {
                let mut tool = tool.borrow_mut();
                tool.mark_execution_started(
                    1_000_000.0,
                    ToolExecutionStartOptions {
                        show_live_elapsed: true,
                    },
                );
                tool.update_result(
                    ToolExecutionResult {
                        content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                            "partial live output",
                        ))],
                        details: None,
                        is_error: false,
                    },
                    true,
                    None,
                );
            }
            mode.set_tools_expanded(true).unwrap();

            let mut assistant = faux_assistant_message(
                pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
                    "bash",
                    JsObject::from_iter([("command".into(), JsValue::String("echo live".into()))]),
                    Some(call_id.to_owned()),
                )]),
                pi_ai::providers::faux::FauxAssistantMessageOptions::default(),
            );
            assistant.stop_reason = pi_ai::types::StopReason::ToolUse;
            let entries = vec![SessionEntry::Known(KnownSessionEntry::Message(
                crate::core::session_manager::SessionMessageEntry {
                    mailbox_store_refs: None,
                    id: JsString::from("m-live"),
                    parent_id: None,
                    timestamp: JsString::from("2026-06-27T00:00:00.000Z"),
                    message: Box::new(AgentMessage::Assistant(Box::new(assistant))),
                },
            ))];

            mode.chat_container.borrow_mut().clear();
            mode.render_session_entries(&entries);
            let chat = chat_text(&mode);
            assert!(chat.contains("partial live output"), "{chat:?}");

            clock.advance(2_000.0);
            mode.poll_timers();
            let active_status = status_text(&mode);
            assert!(active_status.contains("Waiting for command... 2s"), "{active_status:?}");
            let finished_at = clock.0.get();
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionEnd {
                tool_call_id: call_id.to_owned(),
                tool_name: "bash".to_owned(),
                result: pi_agent_core::agent::types::AgentToolResult::text("final live output"),
                is_error: false,
                started_at: 1_000_000.0,
                finished_at,
            }));

            let completed_chat = chat_text(&mode);
            assert!(completed_chat.contains("final live output"), "{completed_chat:?}");
            let completed_status = status_text(&mode);
            clock.advance(3_000.0);
            mode.poll_timers();
            assert_eq!(status_text(&mode), completed_status);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn startup_renders_the_project_trust_warning() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let settings = SettingsManager::in_memory(
                Default::default(),
                SettingsManagerCreateOptions {
                    project_trusted: Some(false),
                },
            );
            let (mode, _terminal, _faux, _temp) =
                build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            let cwd = mode.cwd();
            std::fs::create_dir_all(
                Path::new(&encode_node_utf8(&cwd))
                    .join(encode_node_utf8(crate::config::config_dir_name()))
                    .join("skills"),
            )
            .expect("project resources");
            let _events = start(&mode).await;
            let chat = chat_text(&mode);
            assert!(chat.contains("This project is not trusted."), "{chat:?}");
            assert!(chat.contains("Use /trust to save a trust decision"), "{chat:?}");
        })
        .await;
}

#[derive(Default)]
struct TestEditorComponent;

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
async fn build_mode_for_stop(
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

fn stop_settings(value: Value) -> crate::core::settings_manager::Settings {
    value
        .as_object()
        .expect("settings object")
        .clone()
        .into_iter()
        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
        .collect::<pi_js_compat::js_json::JsObject>()
}

struct DisposingFooter(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl crate::core::extensions::types::ExtensionUiComponent for DisposingFooter {
    fn render(&self, _width: usize) -> Vec<JsString> {
        Vec::new()
    }

    fn dispose(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn prepared_user_message_renders_at_submit_and_is_reused() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let message = AgentMessage::User(pi_ai::types::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text("prepared-bubble-marker".into()),
                input_source: None,
                provider_native: None,
                timestamp: 1.0,
            });

            prepared_user_message_callback()(&message);

            let prepared: Vec<ComponentRef> = {
                let entries = mode.provisional_user_messages.borrow();
                assert_eq!(entries.len(), 1, "submit renders one provisional bubble");
                entries[0].1.clone()
            };
            let chat = mode.chat_container.borrow().children().to_vec();
            assert!(
                prepared
                    .iter()
                    .all(|component| chat.iter().any(|child| Rc::ptr_eq(child, component)))
            );

            assert!(mode.consume_prepared_user_message(&message));
            assert!(mode.provisional_user_messages.borrow().is_empty());
            assert!(!mode.consume_prepared_user_message(&message));
            let chat = mode.chat_container.borrow().children().to_vec();
            assert!(
                prepared
                    .iter()
                    .all(|component| chat.iter().any(|child| Rc::ptr_eq(child, component))),
                "message_start reuses the submit-time components"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn interrupt_keeps_queued_images_until_session_repackages_input() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let entered = Arc::new(tokio::sync::Notify::new());
            let captured = Arc::new(Mutex::new(Vec::new()));
            let first_entered = Arc::clone(&entered);
            let second_captured = Arc::clone(&captured);
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, options, _, _| {
                    let entered = Arc::clone(&first_entered);
                    Box::pin(async move {
                        let signal = options
                            .expect("initial request options")
                            .stream
                            .request
                            .signal
                            .expect("initial request abort signal");
                        entered.notify_one();
                        signal.wait().await;
                        Ok(faux_assistant_message(
                            "aborted response",
                            pi_ai::providers::faux::FauxAssistantMessageOptions {
                                stop_reason: Some(pi_ai::types::StopReason::Aborted),
                                ..Default::default()
                            },
                        ))
                    })
                })),
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
                    let captured = Arc::clone(&second_captured);
                    Box::pin(async move {
                        let user_content = context
                            .messages
                            .iter()
                            .rev()
                            .find_map(|message| match message {
                                pi_ai::types::Message::User(user) => Some(user.content.clone()),
                                _ => None,
                            })
                            .expect("replacement user message");
                        captured.lock().unwrap().push(user_content);
                        Ok(faux_assistant_message("replacement response", Default::default()))
                    })
                })),
            ]);

            let session = mode.session();
            let initial =
                tokio::task::spawn_local(
                    async move { session.prompt("initial request", PromptOptions::default()).await },
                );
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("initial provider request starts");
            let image = pi_ai::types::ImageContent::new("AQID", "image/png");
            mode.session()
                .follow_up("", Some(std::slice::from_ref(&image)))
                .await
                .unwrap();

            mode.cancel_streaming_and_submit_queued_messages().await.unwrap();
            initial.await.unwrap().unwrap();

            assert_eq!(
                *captured.lock().unwrap(),
                vec![pi_ai::types::UserContent::Blocks(vec![
                    pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new("")),
                    pi_ai::types::TextOrImageContent::Image(image),
                ])]
            );
            assert_eq!(mode.session().pending_message_count(), 0);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn failed_user_bash_extension_is_reported_without_local_execution() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let extension_runtime = crate::core::extensions::create_extension_runtime();
            let factory: crate::core::extensions::ExtensionFactory = Arc::new(|api| {
                api.on_user_bash(
                    |_: crate::core::extensions::types::UserBashEvent,
                     _: crate::core::extensions::types::ExtensionContext| {
                        Box::pin(async {
                            Err(HandlerError::with_stack(
                                "fixture routing failure",
                                "Error: fixture routing failure\n    at user_bash\n    at extension",
                            ))
                        })
                            as BoxFuture<
                                'static,
                                Result<Option<crate::core::extensions::types::UserBashEventResult>, HandlerError>,
                            >
                    },
                )
                .unwrap();
                Box::pin(async { Ok(()) })
            });
            let extension_path: JsString = "/tmp/failing-user-bash".into();
            let extension = crate::core::extensions::load_extension_from_factory(
                factory,
                &"/tmp".into(),
                Arc::new(crate::core::event_bus::EventBusController::new()),
                extension_runtime.clone(),
                &extension_path,
            )
            .await
            .unwrap();
            let loader = Arc::new(StaticResourceLoader {
                extensions: Some(crate::core::extensions::LoadExtensionsResult {
                    extensions: vec![extension],
                    errors: Vec::new(),
                    runtime: extension_runtime,
                }),
                ..Default::default()
            });
            let (mode, _terminal, _faux, temp) = build_mode_with_loader(loader, None).await;
            let _events = start(&mode).await;
            mode.bind_extensions().await.unwrap();
            let marker = temp.path().join("user-bash-must-not-run");
            mode.handle_bash_command(format!("touch {}", marker.display()).into(), false)
                .await;
            mode.handle_ui_requests().await;

            let displayed = chat_text(&mode);
            assert!(displayed.contains("Extension \"/tmp/failing-user-bash\" error: fixture routing failure"));
            assert!(displayed.contains("  at user_bash"));
            assert!(displayed.contains("  at extension"));
            assert!(
                !displayed.contains("Error: fixture routing failure"),
                "stack first line is already shown"
            );
            assert!(!marker.exists(), "failed extension routing must not execute local Bash");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_user_bash_respects_tool_output_expansion() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;

            let command: JsString =
                "printf '\\106\\111\\122\\123\\124\\n'; for i in {1..24}; do printf 'line-%s\\n' \"$i\"; done".into();
            mode.handle_bash_command(command.clone(), false).await;
            assert!(!chat_text(&mode).contains("FIRST"));

            mode.tool_output_expanded.set(true);
            mode.handle_bash_command(command, false).await;
            assert!(chat_text(&mode).contains("FIRST"));
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn tool_output_expansion_includes_pending_messages() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let expandable = component(ExpandableText::new(
                || JsString::from("collapsed pending output"),
                || JsString::from("expanded pending output"),
                false,
                0,
                0,
            ));
            mode.pending_messages_container
                .borrow_mut()
                .add_child(Rc::clone(&expandable));

            mode.set_tools_expanded(true).unwrap();
            let expanded = JsString::join(mode.pending_messages_container.borrow_mut().render(80), "\n");
            assert!(expanded.contains("expanded pending output"), "{expanded:?}");

            mode.set_tools_expanded(false).unwrap();
            let collapsed = JsString::join(mode.pending_messages_container.borrow_mut().render(80), "\n");
            assert!(collapsed.contains("collapsed pending output"), "{collapsed:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn terminal_input_handler_panics_are_reported_without_stopping_the_tui() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let (respond, receiver) = std::sync::mpsc::channel();
            mode.handle_ui_request(UiRequest::AddTerminalInput {
                handler: Arc::new(|_| panic!("terminal callback failed")),
                respond,
            })
            .await;
            let listener_id = receiver.recv().expect("registered listener");

            terminal.borrow_mut().send_input("x");
            mode.ui.process_events();
            let chat = chat_text(&mode);
            assert!(
                chat.contains("Extension terminal input handler failed: terminal callback failed"),
                "{chat:?}"
            );

            mode.handle_ui_request(UiRequest::RemoveTerminalInput(listener_id))
                .await;
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn disabling_terminal_progress_clears_the_active_indicator() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let settings = stop_settings(serde_json::json!({
                "terminal": {"showTerminalProgress": true}
            }));
            let (mode, terminal, _temp) = build_mode_for_stop(settings).await;
            let _events = start(&mode).await;
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::AgentStart));
            assert_eq!(terminal.borrow().progress.last(), Some(&true));

            mode.show_settings_selector();
            let settings_component = mode.editor_container.borrow().children()[0].clone();
            settings_component
                .borrow_mut()
                .handle_input(&JsString::from("Terminal progress"));
            let selected = settings_component
                .borrow_mut()
                .render(120)
                .iter()
                .map(pi_tui::utils::strip_terminal_sequences)
                .find(|line| line.starts_with("→"));
            assert!(
                selected.as_ref().is_some_and(|line| line.contains("Terminal progress")),
                "terminal-progress setting is selected: {selected:?}"
            );
            settings_component.borrow_mut().handle_input(&JsString::from("\r"));

            assert!(
                !mode.settings(
                    pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_terminal_progress
                )
            );
            assert_eq!(terminal.borrow().progress.last(), Some(&false));
            mode.stop().unwrap();
        })
        .await;
}

async fn redraws_loader() -> Arc<StaticResourceLoader> {
    use crate::core::extensions::{LoadExtensionsResult, create_extension_runtime, load_extension_from_factory};
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        pi_coding_agent_extensions::native_user_extensions::redraws::factory(),
        &"/project".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"/project/.pi/extensions/redraws.ts".into(),
    )
    .await
    .unwrap();
    Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    })
}

#[tokio::test(flavor = "current_thread")]
async fn redraws_command_is_silent_before_ui_binding() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode_with_loader(redraws_loader().await, None).await;
            let runner = mode.session().extension_runner();
            let ctx = runner.create_command_context();
            assert!(!ctx.has_ui().unwrap());
            let command = runner.get_command("tui").unwrap();
            assert_eq!(command.description, Some("Show TUI stats".into()));
            (command.handler)("ignored".into(), ctx).await.unwrap();
            assert!(terminal.borrow().output().is_empty());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn redraws_command_reports_live_renderer_after_resize() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode_with_loader(redraws_loader().await, None).await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            assert!(mode.is_extension_command(&"/tui".into()));
            let Renderer::Main(renderer) = mode.ui.renderer();
            let initial = renderer.full_redraws();
            assert!(initial > 0);
            for resize in [false, true] {
                if resize {
                    terminal.borrow_mut().columns += 8;
                    terminal.borrow_mut().events.push(TerminalEvent::Resize);
                    mode.ui.process_events();
                    mode.ui.flush_pending().unwrap();
                    assert!(renderer.full_redraws() > initial);
                }
                let notice = format!("TUI full redraws: {}", renderer.full_redraws());
                terminal.borrow_mut().send_input("/tui");
                mode.ui.process_events();
                terminal.borrow_mut().send_input("\r");
                pump(&mode, &mut events, &terminal, |output| output.contains(notice.as_str())).await;
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn mounted_default_footer_uses_new_theme_colors() {
    use crate::core::extensions::{
        ExtensionFactory, LoadExtensionsResult, create_extension_runtime, load_extension_from_factory,
    };
    use pi_coding_agent_extensions::bundled_extensions::default_footer::default_footer_extension;

    tokio::task::LocalSet::new()
        .run_until(async {
            let runtime = create_extension_runtime();
            let factory: ExtensionFactory =
                Arc::new(|api| Box::pin(std::future::ready(default_footer_extension(api, &Default::default()))));
            let extension = load_extension_from_factory(
                factory,
                &"/tmp".into(),
                Arc::new(crate::core::event_bus::EventBusController::new()),
                runtime.clone(),
                &"<first-party:default-footer>".into(),
            )
            .await
            .unwrap();
            let loader = Arc::new(StaticResourceLoader {
                extensions: Some(LoadExtensionsResult {
                    extensions: vec![extension],
                    errors: Vec::new(),
                    runtime,
                }),
                ..Default::default()
            });
            let (mode, _terminal, _faux, _temp) = build_mode_with_loader(loader, None).await;
            let _events = start_ui(&mode).await;
            mode.handle_ui_requests().await;
            let footer = mode.default_extension_footer.borrow().clone().expect("default footer");
            let cwd = mode.cwd();
            assert_eq!(
                footer.borrow_mut().render(200)[0],
                js_format!("\x1b[38;2;102;102;102m{}\x1b[39m", cwd)
            );

            let result = mode.set_theme_name(&"light".into());
            assert!(result.success, "{result:?}");
            assert_eq!(
                footer.borrow_mut().render(200)[0],
                js_format!("\x1b[38;2;118;118;118m{}\x1b[39m", cwd)
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn replacing_extension_footers_disposes_the_previous_ones() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let footer = |flag: &std::sync::Arc<std::sync::atomic::AtomicBool>| -> ExtensionUiFooterFactory {
                let flag = std::sync::Arc::clone(flag);
                std::sync::Arc::new(move |_context| {
                    Box::new(DisposingFooter(std::sync::Arc::clone(&flag)))
                        as Box<dyn crate::core::extensions::types::ExtensionUiComponent>
                })
            };
            let custom = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let default = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            mode.set_extension_footer(Some(footer(&custom)));
            mode.set_default_extension_footer(Some(footer(&default)));
            assert!(!custom.load(std::sync::atomic::Ordering::SeqCst));
            assert!(!default.load(std::sync::atomic::Ordering::SeqCst));

            mode.set_extension_footer(None);
            mode.set_default_extension_footer(None);
            assert!(custom.load(std::sync::atomic::Ordering::SeqCst));
            assert!(default.load(std::sync::atomic::Ordering::SeqCst));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn stop_clears_terminal_progress_and_disposes_footer_components() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let settings = stop_settings(serde_json::json!({
                "terminal": {"showTerminalProgress": true}
            }));
            let (mode, terminal, _temp) = build_mode_for_stop(settings).await;
            let _events = start(&mode).await;
            let disposed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let footer_flag = std::sync::Arc::clone(&disposed);
            mode.set_extension_footer(Some(std::sync::Arc::new(move |_context| {
                Box::new(DisposingFooter(std::sync::Arc::clone(&footer_flag)))
                    as Box<dyn crate::core::extensions::types::ExtensionUiComponent>
            })));
            let args = JsValue::Object(JsObject::from_iter([(
                "command".into(),
                JsValue::String("echo pending".into()),
            )]));
            let tool = mode.create_tool_component("bash", "tool-1", args, &mode.cwd());
            mode.pending_tools.borrow_mut().insert(JsString::from("tool-1"), tool);
            let listener = mode.ui.add_input_listener(Rc::new(|_data: &JsString| {
                pi_tui::tui::TuiInputListenerResult::default()
            }));
            mode.terminal_input_listeners
                .borrow_mut()
                .push((listener, std::sync::Arc::new(|_data: &JsString| None)));
            terminal.borrow_mut().progress.clear();

            mode.stop().unwrap();

            assert!(disposed.load(std::sync::atomic::Ordering::SeqCst));
            assert_eq!(terminal.borrow().progress.last(), Some(&false));
            assert!(mode.pending_tools.borrow().is_empty());
            assert!(mode.terminal_input_listeners.borrow().is_empty());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn editor_dialog_restore_preserves_mutated_children_and_absent_focus() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start_ui(&mode).await;
            for has_focus in [true, false] {
                let raw = JsString::from_utf16(vec![0xd800, b'x' as u16, 0xdc00]);
                let first = Rc::new(RefCell::new(Text::new(raw.clone(), 0, 0)));
                let first_ref: ComponentRef = first.clone();
                let second = component(Text::new("second", 0, 0));
                let container = mode.editor_container.clone();
                *container.borrow_mut() = Container::with_children(vec![first_ref, second.clone()]);
                mode.ui.set_focus(has_focus.then(|| second.clone()));
                let restore = crate::modes::interactive::editor_dialog_restore::capture_editor_dialog_restore(
                    container.clone(),
                    mode.ui.clone(),
                );
                let changed = JsString::from("changed ") + &raw;
                let expected = vec![
                    changed.clone() + " ".repeat(21),
                    JsString::from("second") + " ".repeat(24),
                ];
                for _ in 0..2 {
                    let dialog = component(Text::new("dialog", 0, 0));
                    *container.borrow_mut() = Container::with_children(vec![dialog.clone()]);
                    mode.ui.set_focus(Some(dialog));
                    mode.ui.render_now().unwrap();
                    terminal.borrow_mut().writes.clear();
                    first.borrow_mut().set_text(changed.clone());
                    restore();
                    mode.ui.flush_pending().unwrap();
                    assert!(
                        terminal.borrow().output().contains(&changed),
                        "restore must request render"
                    );
                    assert_eq!(container.borrow_mut().render(30), expected);
                    let focus = mode.ui.get_focused_component();
                    if has_focus {
                        assert!(Rc::ptr_eq(&focus.unwrap(), &second));
                    } else {
                        assert!(focus.is_none());
                    }
                }
            }
            mode.stop().unwrap();
        })
        .await;
}

const LITERAL_COMMAND_NAMES: [&str; 19] = [
    "new",
    "settings",
    "scoped-models",
    "share",
    "copy",
    "unname",
    "session",
    "tools",
    "extensions",
    "changelog",
    "hotkeys",
    "fork",
    "clone",
    "tree",
    "trust",
    "logout",
    "continue",
    "reload",
    "arminsayshi",
];

#[tokio::test(flavor = "current_thread")]
async fn literal_command_sequence_accepts_eighteen_then_rejects_unknown_command() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, faux, _temp) = build_mode().await;
            let _events = start_ui(&mode).await;
            let session_id = mode.session().session_manager().get_session_id().to_owned();
            let mut accepted = Vec::new();
            for name in LITERAL_COMMAND_NAMES {
                let text = JsString::from(format!("/{name} extra"));
                faux.set_responses(vec![
                    faux_assistant_message(faux_text("literal accepted"), Default::default()).into(),
                ]);
                mode.submit(text.clone()).await.unwrap();
                let input = take_test_user_input(&mode).await;
                assert_eq!(input, text);
                mode.submit_main_loop_input(&input).await;
                mode.session().agent().wait_for_idle().await;
                if name != "arminsayshi" {
                    accepted.push(text);
                }
                let actual = mode
                    .session()
                    .messages()
                    .iter()
                    .filter(|message| matches!(message, AgentMessage::User(_)))
                    .map(InteractiveMode::get_user_message_text)
                    .collect::<Vec<_>>();
                assert_eq!(actual, accepted, "{name}");
                let errors = mode
                    .chat_container
                    .borrow_mut()
                    .render(120)
                    .into_iter()
                    .map(|line| pi_tui::utils::strip_terminal_sequences(&line).trim())
                    .filter(|line| !line.is_empty())
                    .collect::<Vec<_>>();
                if name == "arminsayshi" {
                    assert_eq!(errors, ["Error: Unknown slash command: /arminsayshi"]);
                } else {
                    assert!(errors.is_empty(), "{name}: {errors:?}");
                }
                assert_eq!(mode.session().session_manager().get_session_id(), &session_id);
            }
            assert_eq!(accepted.len(), 18);
            mode.stop().unwrap();
        })
        .await;
}

/// A pasted clipboard image path at the start of the editor is a prompt, not a slash command.
#[tokio::test(flavor = "current_thread")]
async fn submitted_absolute_path_is_sent_as_a_prompt() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, faux, _temp) = build_mode().await;
            let _events = start_ui(&mode).await;
            faux.set_responses(vec![
                faux_assistant_message(faux_text("an image"), Default::default()).into(),
            ]);
            let text = JsString::from("/tmp/pi-clipboard-0f.png what is this?");
            mode.submit(text.clone()).await.unwrap();
            let input = take_test_user_input(&mode).await;
            mode.submit_main_loop_input(&input).await;
            mode.session().agent().wait_for_idle().await;
            let prompts = mode
                .session()
                .messages()
                .iter()
                .filter(|message| matches!(message, AgentMessage::User(_)))
                .map(InteractiveMode::get_user_message_text)
                .collect::<Vec<_>>();
            assert_eq!(prompts, [text]);
            assert!(
                !chat_text(&mode).contains("Unknown slash command"),
                "{:?}",
                chat_text(&mode)
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn unsupported_builtin_arguments_and_old_aliases_are_literal_prompts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start_ui(&mode).await;
            let session_id = mode.session().session_manager().get_session_id().to_owned();
            let inputs = LITERAL_COMMAND_NAMES
                .into_iter()
                .chain(["dementedelves", "resume", "agents", "quit"])
                .map(|name| format!("/{name} extra"))
                .chain(["/help", "/thinking", "/theme", "/daxnuts"].map(str::to_owned));
            for text in inputs {
                mode.submit(JsString::from(&text)).await.unwrap();
                assert_eq!(take_test_user_inputs(&mode), [JsString::from(&text)]);
                assert_eq!(mode.session().session_manager().get_session_id(), &session_id, "{text}");
            }
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn diagnostic_frames_preserve_padding_prefix_and_raw_utf16() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            init_zero_index_theme();
            let raw_error = JsString::from_utf16(vec![0xd800, 32, 0xd83d, 0xde00]);
            let raw_warning = JsString::from_utf16(vec![0xdc00]);
            mode.show_error(JsString::from("raw ") + &raw_error);
            mode.show_warning(JsString::from("warn ") + &raw_warning + "\nline");
            mode.show_error("Error: nested");
            let expected = vec![
                JsString::default(),
                JsString::from(" \x1b[38;5;0mError: raw ") + raw_error + "\x1b[39m" + " ".repeat(105),
                JsString::default(),
                JsString::from(" \x1b[38;5;0mWarning: warn ") + raw_warning + " ".repeat(105),
                JsString::from(" \x1b[38;5;0mline\x1b[39m") + " ".repeat(115),
                JsString::default(),
                JsString::from(" \x1b[38;5;0mError: Error: nested\x1b[39m") + " ".repeat(99),
            ];
            assert_eq!(mode.chat_container.borrow_mut().render(120), expected);
            mode.chat_container.borrow_mut().clear();
            mode.show_error("alpha beta");
            assert_eq!(
                mode.chat_container.borrow_mut().render(10),
                [
                    "",
                    " \x1b[38;5;0mError:   ",
                    " \x1b[38;5;0malpha    ",
                    " \x1b[38;5;0mbeta\x1b[39m     "
                ]
            );
            mode.stop().unwrap();
        })
        .await;
}

struct ExpansionHeaderFixture {
    expanded: Rc<Cell<bool>>,
    expandable: bool,
}

impl ExtensionUiComponent for ExpansionHeaderFixture {
    fn render(&self, width: usize) -> Vec<JsString> {
        let text = match (self.expandable, self.expanded.get()) {
            (true, true) => "custom-expanded",
            (true, false) => "custom-collapsed",
            (false, _) => "custom",
        };
        Text::new(text, 0, 0).render(width)
    }
}

fn padded_fixture_row(text: &str) -> JsString {
    JsString::from(text) + " ".repeat(100 - text.len())
}

fn assert_registered_header_frame(mode: &InteractiveMode, text: &str) {
    assert_eq!(
        mode.header_container.borrow_mut().render(100),
        [JsString::default(), padded_fixture_row(text), JsString::default()]
    );
}

fn expected_header_row(styled: &str, visible_columns: usize) -> JsString {
    JsString::from(" ") + styled + " ".repeat(99 - visible_columns)
}

fn fixture_header_hint(key: &str, description: &str) -> String {
    format!("\x1b[38;5;0m{key}\x1b[39m\x1b[38;5;0m {description}\x1b[39m")
}

fn expected_compact_header_hints() -> Vec<JsString> {
    let hints = [
        ("escape", "interrupt"),
        ("ctrl+x/ctrl+d", "clear/exit"),
        ("/", "commands"),
        ("!", "bash"),
        ("ctrl+y", "more"),
    ];
    let styled = hints
        .map(|(key, description)| fixture_header_hint(key, description))
        .join("\x1b[38;5;0m · \x1b[39m");
    let columns = hints
        .iter()
        .map(|(key, description)| key.len() + 1 + description.len())
        .sum::<usize>()
        + 12;
    let help = "Press ctrl+y to show full startup help and loaded resources.";
    vec![
        expected_header_row(&styled, columns),
        expected_header_row(&format!("\x1b[38;5;0m{help}\x1b[39m"), help.len()),
    ]
}

fn expected_expanded_header_hints() -> Vec<JsString> {
    let suspend = if cfg!(target_os = "windows") { "" } else { "ctrl+z" };
    let (follow_up, dequeue) = if cfg!(target_os = "macos") {
        ("option+enter", "option+up")
    } else {
        ("alt+enter", "alt+up")
    };
    let paste_image = if cfg!(target_os = "windows") { "alt+v" } else { "ctrl+v" };
    [
        ("escape", "to interrupt"),
        ("ctrl+x", "to clear"),
        ("ctrl+x twice", "to exit"),
        ("ctrl+d", "to exit (empty)"),
        (suspend, "to suspend"),
        ("ctrl+k", "to delete to end"),
        ("shift+tab", "to cycle thinking level"),
        ("ctrl+p/shift+ctrl+p", "to cycle models"),
        ("ctrl+l", "to select model"),
        ("ctrl+y", "to expand tools"),
        ("ctrl+b", "to background tools"),
        ("ctrl+t", "to expand thinking"),
        ("ctrl+g", "for external editor"),
        ("/", "for commands"),
        ("!", "to run bash"),
        ("!!", "to run bash (no context)"),
        (follow_up, "to queue follow-up"),
        (dequeue, "to edit all queued messages"),
        (paste_image, "to paste image"),
        ("drop files", "to attach"),
    ]
    .into_iter()
    .map(|(key, description)| {
        expected_header_row(
            &fixture_header_hint(key, description),
            key.len() + 1 + description.len(),
        )
    })
    .collect()
}

fn expected_startup_header_frame(version: &JsString, expanded: bool) -> Vec<JsString> {
    let version = version.to_utf8_lossy();
    let logo = format!("\x1b[38;5;0mpi\x1b[39m\x1b[38;5;0m v{version}\x1b[39m");
    let mut rows = vec![JsString::default(), expected_header_row(&logo, 4 + version.len())];
    rows.extend(if expanded {
        expected_expanded_header_hints()
    } else {
        expected_compact_header_hints()
    });
    let onboarding = "Pi can explain its own features and look up its docs. Ask it how to use or extend Pi.";
    rows.extend([
        JsString::from(" ".repeat(100)),
        expected_header_row(&format!("\x1b[38;5;0m{onboarding}\x1b[39m"), onboarding.len()),
        JsString::default(),
    ]);
    rows
}

#[tokio::test(flavor = "current_thread")]
async fn startup_header_hints_respect_expansion_quiet_verbose_and_keybindings() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (expanded, quiet, verbose) in [
                (false, false, false),
                (true, false, false),
                (false, true, false),
                (false, true, true),
            ] {
                let (initial, terminal, _faux, _temp) = build_mode().await;
                let terminal: Rc<RefCell<dyn Terminal>> = terminal;
                let mode = InteractiveMode::new(
                    initial.runtime.clone(),
                    InteractiveModeOptions {
                        verbose,
                        ..Default::default()
                    },
                    Some(terminal),
                )
                .unwrap();
                mode.settings_mut(|settings| settings.set_quiet_startup(quiet));
                mode.tool_output_expanded.set(expanded);
                KeybindingsManager::new(
                    vec![
                        ("app.clear".into(), vec!["ctrl+x".into()]),
                        ("app.tools.expand".into(), vec!["ctrl+y".into()]),
                    ],
                    None,
                )
                .install();
                init_zero_index_theme();
                mode.build_header();
                let expected = if quiet && !verbose {
                    Vec::new()
                } else {
                    expected_startup_header_frame(&mode.version, expanded || verbose)
                };
                assert_eq!(
                    mode.header_container.borrow_mut().render(100),
                    expected,
                    "expanded={expanded}, quiet={quiet}, verbose={verbose}"
                );
                mode.stop().unwrap();
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn ctrl_o_updates_startup_header_in_scrollback() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use crate::core::{resource_loader::LoadedAgentsFiles, system_prompt::ContextFile};

            const ROWS: usize = 28;
            const COMPACT_HINT: &str = "escape interrupt";
            const FIRST_EXPANDED_HINT: &str = "escape to interrupt";
            const LAST_EXPANDED_HINT: &str = "drop files to attach";
            let loader = Arc::new(StaticResourceLoader {
                agents_files: LoadedAgentsFiles {
                    agents_files: vec![ContextFile {
                        path: "/fixture/CLAUDE.md".into(),
                        content: "# Project context".into(),
                    }],
                },
                ..StaticResourceLoader::default()
            });
            let (mode, terminal, _faux, _temp) = build_mode_with_loader(loader, Some(vec![])).await;
            terminal.borrow_mut().columns = 25;
            terminal.borrow_mut().rows = ROWS;
            let _events = start_ui(&mode).await;
            mode.show_warning("Fixture diagnostic\nrow 2\nrow 3\nrow 4\nrow 5\nrow 6\nrow 7\nrow 8");
            mode.ui.flush_pending_renders().unwrap();

            let startup = encode_node_utf8(&terminal.borrow().output());
            let rows: Vec<_> = startup.lines().collect();
            let (scrollback, viewport) = rows.split_at(rows.len().saturating_sub(ROWS));
            assert!(scrollback.iter().any(|row| row.contains(COMPACT_HINT)), "{startup}");
            assert!(viewport.iter().any(|row| row.contains("CLAUDE.md")), "{startup}");

            for (first_hint, absent_hint) in [(FIRST_EXPANDED_HINT, COMPACT_HINT), (COMPACT_HINT, FIRST_EXPANDED_HINT)]
            {
                terminal.borrow_mut().writes.clear();
                terminal.borrow_mut().send_input("\x0f");
                mode.ui.process_events();
                mode.ui.flush_pending_renders().unwrap();
                let output = encode_node_utf8(&terminal.borrow().output());
                assert!(
                    output.contains("CLAUDE.md"),
                    "context resource was not redrawn: {output:?}"
                );
                assert!(output.contains(first_hint), "missing {first_hint:?}: {output:?}");
                assert!(!output.contains(absent_hint), "{output:?}");
                assert_eq!(output.contains(LAST_EXPANDED_HINT), first_hint == FIRST_EXPANDED_HINT);
            }
            mode.stop().unwrap();
        })
        .await;
}

fn assert_header_expansion_children(mode: &InteractiveMode, expanded: bool) {
    let suffix = if expanded { "expanded" } else { "collapsed" };
    assert_eq!(
        mode.loaded_resources_container.borrow_mut().render(100),
        [padded_fixture_row(&format!("resource-{suffix}"))]
    );
    assert_eq!(
        mode.chat_container.borrow_mut().render(100),
        [
            padded_fixture_row(&format!("chat-{suffix}")),
            padded_fixture_row("plain child")
        ]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn registered_header_expands_with_resources_and_chat_and_restores_builtin() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            mode.build_header();
            let compact = mode.header_container.borrow_mut().render(100);
            mode.loaded_resources_container
                .borrow_mut()
                .add_child(component(ExpandableText::new(
                    || "resource-collapsed".into(),
                    || "resource-expanded".into(),
                    false,
                    0,
                    0,
                )));
            mode.chat_container
                .borrow_mut()
                .add_child(component(ExpandableText::new(
                    || "chat-collapsed".into(),
                    || "chat-expanded".into(),
                    false,
                    0,
                    0,
                )));
            mode.chat_container
                .borrow_mut()
                .add_child(component(Text::new("plain child", 0, 0)));
            mode.set_tools_expanded(true).unwrap();
            let expanded = mode.header_container.borrow_mut().render(100);
            assert_ne!(expanded, compact);
            assert_header_expansion_children(&mode, true);
            for expandable in [true, false] {
                mode.set_tools_expanded(true).unwrap();
                mode.set_extension_header(Some(Arc::new(move |_| {
                    let expanded = Rc::new(Cell::new(false));
                    let set_expanded: Option<HeaderExpansionHandler> = expandable.then(|| {
                        let expanded = expanded.clone();
                        let handler: HeaderExpansionHandler = Rc::new(move |value| {
                            expanded.set(value);
                            Ok(())
                        });
                        handler
                    });
                    Ok(crate::core::extensions::types::ExtensionUiHeader {
                        component: Box::new(ExpansionHeaderFixture { expanded, expandable }),
                        set_expanded,
                    })
                })))
                .unwrap();
                assert_registered_header_frame(&mode, if expandable { "custom-expanded" } else { "custom" });
                for flag in [true, false, true] {
                    mode.set_tools_expanded(flag).unwrap();
                    let expected = match (expandable, flag) {
                        (true, true) => "custom-expanded",
                        (true, false) => "custom-collapsed",
                        (false, _) => "custom",
                    };
                    assert_registered_header_frame(&mode, expected);
                    assert_header_expansion_children(&mode, flag);
                }
            }
            mode.set_extension_header(None).unwrap();
            assert_eq!(mode.header_container.borrow_mut().render(100), expanded);
            mode.set_tools_expanded(false).unwrap();
            assert_eq!(mode.header_container.borrow_mut().render(100), compact);
            assert_header_expansion_children(&mode, false);
            assert_eq!(
                mode.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_output_pad),
                1
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn escape_during_a_tool_batch_keeps_the_result_of_a_finished_sibling() {
    use pi_ai::providers::faux::{FauxContent, faux_tool_call};
    use pi_js_compat::js_json::JsObject;

    tokio::task::LocalSet::new()
        .run_until(async {
            let settings = SettingsManager::in_memory(
                serde_json::from_value(serde_json::json!({
                    "approvalPreset": "auto-approve",
                    "approvalPolicy": "auto-approve"
                }))
                .unwrap(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, terminal, faux, temp) =
                build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            std::fs::write(temp.path().join("b.txt"), "beta\n").unwrap();
            let mut events = start(&mode).await;
            let call = |name: &str, key: &str, value: &str, id: &str| {
                faux_tool_call(
                    name,
                    JsObject::from_iter([(key.into(), JsValue::String(value.into()))]),
                    Some(id.to_owned()),
                )
            };
            let mut batch = faux_assistant_message(
                FauxContent::Blocks(vec![
                    call("bash", "command", "sleep 30", "slow-bash"),
                    call("read", "path", "b.txt", "fast-read"),
                ]),
                Default::default(),
            );
            batch.stop_reason = pi_ai::types::StopReason::ToolUse;
            faux.set_responses(vec![batch.into(), completed_fixture_response("unreached")]);
            let session = mode.session();
            let prompt =
                tokio::task::spawn_local(async move { session.prompt("run both", PromptOptions::default()).await });

            let read_finished = async {
                loop {
                    while let Ok(event) = events.try_recv() {
                        mode.handle_session_event(event);
                    }
                    let bash_running_read_done = {
                        let pending = mode.pending_tools.borrow();
                        pending.contains_key(&JsString::from("slow-bash"))
                            && !pending.contains_key(&JsString::from("fast-read"))
                    };
                    if bash_running_read_done {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(10), read_finished)
                .await
                .expect("read finishes while bash runs");

            terminal.borrow_mut().send_input("\x1b");
            mode.ui.process_events();
            tokio::time::timeout(Duration::from_secs(10), prompt)
                .await
                .expect("aborted batch finishes")
                .unwrap()
                .unwrap();
            while let Ok(event) = events.try_recv() {
                mode.handle_session_event(event);
            }
            terminal.borrow_mut().send_input("\x0f");
            mode.ui.process_events();

            // The finished read keeps its output; only the aborted bash and the
            // aborted follow-up assistant message report the abort.
            let chat = encode_node_utf8(&chat_text(&mode));
            assert!(chat.contains("beta"), "{chat}");
            assert!(chat.contains("Agent run aborted"), "{chat}");
            assert_eq!(chat.matches("Operation aborted").count(), 1, "{chat}");
            mode.stop().unwrap();
        })
        .await;
}
