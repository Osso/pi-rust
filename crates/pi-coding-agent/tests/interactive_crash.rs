//! Process-level crash handling in interactive mode: `isDeadTerminalError`,
//! `emergencyTerminalExit`, `uncaughtCrash`, and the signal-handler wiring.
//!
//! The handlers end the process, so the observable behavior is asserted at the
//! process boundary: exit codes, stderr text, and terminal restore sequences.

use pi_js_compat::js_json::JsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pi_coding_agent::modes::interactive::{is_dead_terminal_error, terminal_error_message};

use crate::shared_executable_script as executable_script;
#[path = "support/package_themes.rs"]
mod package_themes;
#[path = "support/passwd_failure.rs"]
mod passwd_failure;
#[path = "support/pty.rs"]
mod pty;
#[path = "support/resource_display_home.rs"]
mod resource_home;

use executable_script::write_executable_script;

struct Fixture {
    _temp: tempfile::TempDir,
    work: PathBuf,
    agent_dir: PathBuf,
    state_dir: PathBuf,
    home: PathBuf,
    package_dir: PathBuf,
}

fn write_settings(agent_dir: &Path, mut settings: serde_json::Value) {
    settings["disabledExtensions"] = serde_json::json!(["claude-memory-enrich", "claude-memory-session-end"]);
    std::fs::write(agent_dir.join("settings.json"), settings.to_string()).expect("fixture settings");
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().expect("temp dir");
    let work = temp.path().join("work");
    let agent_dir = temp.path().join("agent");
    let state_dir = temp.path().join("state");
    let home = temp.path().join("home");
    let package_dir = temp.path().join("package");
    for directory in [&work, &agent_dir, &state_dir, &home, &package_dir] {
        std::fs::create_dir_all(directory).expect("fixture directory");
    }
    write_settings(&agent_dir, serde_json::json!({}));
    std::fs::write(
        package_dir.join("package.json"),
        r#"{"name":"@earendil-works/pi-coding-agent","version":"0.84.1"}"#,
    )
    .expect("package.json");
    crate::package_themes::install(&package_dir);
    Fixture {
        _temp: temp,
        work,
        agent_dir,
        state_dir,
        home,
        package_dir,
    }
}

fn agent_environment(fixture: &Fixture) -> Vec<(String, String)> {
    vec![
        ("HOME".to_owned(), fixture.home.display().to_string()),
        ("TMPDIR".to_owned(), fixture._temp.path().display().to_string()),
        ("PI_PACKAGE_DIR".to_owned(), fixture.package_dir.display().to_string()),
        (
            "PI_CODING_AGENT_DIR".to_owned(),
            fixture.agent_dir.display().to_string(),
        ),
        (
            "PI_CODING_AGENT_STATE_DIR".to_owned(),
            fixture.state_dir.display().to_string(),
        ),
        ("PI_OFFLINE".to_owned(), "1".to_owned()),
        ("NO_COLOR".to_owned(), "1".to_owned()),
        ("TERM".to_owned(), "xterm-256color".to_owned()),
        // The test children run interactive mode on a test thread; give it the stack of a main thread.
        ("RUST_MIN_STACK".to_owned(), (8 << 20).to_string()),
    ]
}

fn spawn_interactive(fixture: &Fixture, environment: &[(String, String)]) -> pty::PtyChild {
    pty::spawn(Path::new(env!("CARGO_BIN_EXE_pi")), &[], environment, &fixture.work)
}

#[test]
fn dead_terminal_errors_are_eio_epipe_and_enotconn() {
    let io_error = rustix::io::Errno::IO.raw_os_error();
    let pipe_error = rustix::io::Errno::PIPE.raw_os_error();
    let not_connected = rustix::io::Errno::NOTCONN.raw_os_error();
    let no_entry = rustix::io::Errno::NOENT.raw_os_error();

    assert!(is_dead_terminal_error(&io::Error::from_raw_os_error(io_error)));
    assert!(is_dead_terminal_error(&io::Error::from_raw_os_error(pipe_error)));
    assert!(is_dead_terminal_error(&io::Error::from_raw_os_error(not_connected)));

    assert!(!is_dead_terminal_error(&io::Error::from_raw_os_error(no_entry)));
    assert!(!is_dead_terminal_error(&io::Error::other("write failed")));
    assert!(!is_dead_terminal_error(&io::Error::new(
        io::ErrorKind::BrokenPipe,
        "kind only, no errno code"
    )));
}

#[test]
fn custom_settings_keep_memory_hooks_disabled() {
    let read = |fixture: &Fixture| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(fixture.agent_dir.join("settings.json")).unwrap()).unwrap()
    };
    let disabled = serde_json::json!(["claude-memory-enrich", "claude-memory-session-end"]);
    let editor = fixture();
    write_external_editor_setting(&editor, Path::new("fixture-editor"));
    let settings = read(&editor);
    assert_eq!(settings["externalEditor"], "fixture-editor");
    assert_eq!(settings["disabledExtensions"], disabled);
    let provider = fixture();
    write_bash_provider_config(&provider, "127.0.0.1:12345".parse().unwrap());
    let settings = read(&provider);
    assert_eq!(settings["quietStartup"], true);
    assert_eq!(settings["disabledExtensions"], disabled);
}

fn write_external_editor_setting(fixture: &Fixture, editor: &Path) {
    write_settings(
        &fixture.agent_dir,
        serde_json::json!({"externalEditor": editor.display().to_string()}),
    );
}

/// Types a draft, opens the external editor, and returns the output written after the launch.
fn run_external_editor_with_draft(fixture: &Fixture, wait_after_launch: &str) -> (String, i32) {
    let mut child = spawn_interactive(fixture, &agent_environment(fixture));
    child.wait_for(
        "to show full startup help and loaded resources.",
        Duration::from_secs(20),
    );
    child.write_input("unchanged sentinel");
    child.wait_for("unchanged sentinel", Duration::from_secs(20));
    child.write_input("\x07");
    child.wait_for("Launching external editor:", Duration::from_secs(20));
    child.wait_for(wait_after_launch, Duration::from_secs(20));
    std::thread::sleep(Duration::from_millis(300));
    let text = child.output();
    let launch = text.find("Launching external editor:").expect("launch marker");
    let after_launch = text[launch..].to_owned();
    child.write_input("\x03\x03\x03");
    let code = child.wait(Duration::from_secs(20));
    (after_launch, code)
}

/// An editor that cannot start reports an error and keeps the draft (Supervisor answer to an
/// ask_questions request, 2026-12-07).
#[test]
fn external_editor_that_cannot_start_reports_an_error_and_keeps_the_draft() {
    let fixture = fixture();
    let missing = fixture._temp.path().join("bin/no-such-editor");
    write_external_editor_setting(&fixture, &missing);
    let (after_launch, code) = run_external_editor_with_draft(&fixture, "External editor failed: could not start");
    assert_eq!(code, 0, "{after_launch}");
    assert!(
        after_launch.contains("External editor failed: could not start"),
        "{after_launch}"
    );
    assert!(after_launch.contains("ENOENT"), "{after_launch}");
    assert!(
        after_launch.contains("unchanged sentinel"),
        "draft is kept: {after_launch}"
    );
}

/// An editor that starts and exits nonzero keeps the draft without any diagnostic.
#[test]
fn external_editor_nonzero_exit_keeps_the_draft_without_a_diagnostic() {
    let fixture = fixture();
    let bin = fixture._temp.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin directory");
    let editor = bin.join("editor");
    write_executable_script(&editor, "#!/bin/sh\nprintf 'replaced' > \"$1\"\nexit 7\n");
    write_external_editor_setting(&fixture, &editor);
    let (after_launch, code) = run_external_editor_with_draft(&fixture, "\x1b[?2004h");
    assert_eq!(code, 0, "{after_launch}");
    assert!(
        after_launch.contains("unchanged sentinel"),
        "draft is kept: {after_launch}"
    );
    assert!(!after_launch.contains("replaced"), "{after_launch}");
    assert!(!after_launch.contains("External editor failed"), "{after_launch}");
    assert!(!after_launch.contains("Error:"), "{after_launch}");
}

/// The pinned external-editor action reports rejected promises in chat
/// (`interactive-mode.ts:161-165,3088-3090`); a failed read must not crash Pi.
#[test]
fn external_editor_read_failure_is_reported_and_tui_continues() {
    let fixture = fixture();
    let bin = fixture._temp.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin directory");
    let editor = bin.join("editor");
    write_executable_script(&editor, "#!/bin/sh\nrm -f \"$1\"\nexit 0\n");
    write_external_editor_setting(&fixture, &editor);

    let mut child = spawn_interactive(&fixture, &agent_environment(&fixture));
    child.wait_for(
        "to show full startup help and loaded resources.",
        Duration::from_secs(20),
    );
    child.write_input("\x07");
    child.wait_for("Launching external editor:", Duration::from_secs(20));
    // A long sandbox path wraps onto the next terminal row.
    let error = "Error: ENOENT: no such file or directory, open";
    child.wait_for(error, Duration::from_secs(20));
    let draft = format!("'{}/pi-editor-", fixture._temp.path().display());
    child.wait_for(&draft, Duration::from_secs(20));
    let text = child.output();
    let launch = text
        .find("Launching external editor:")
        .expect("external editor launch marker");
    let restarted = text[launch..]
        .find("\x1b[?2004h")
        .map(|offset| launch + offset)
        .expect("TUI restarts after external editor exits");
    let reported = text.find(error).expect("read error appears in chat");
    assert!(text[reported..].contains(&draft));
    assert!(launch < restarted, "TUI restart follows editor exit");
    assert!(restarted < reported, "the error appears after TUI restart");

    child.write_input("\x03\x03");
    let code = child.wait(Duration::from_secs(20));
    let text = child.output();
    assert_eq!(code, 0, "the TUI remains usable after the read error; output:\n{text}");
    assert!(text.contains(error) && text.contains(&draft), "{text}");
    assert!(!text.contains("pi exiting due to uncaughtException:"), "{text}");
}

/// `emergencyTerminalExit`: once the terminal is gone (the pty master closed,
/// so the stdin read fails with `EIO`), restore writes would fail again, so
/// the process exits 129 without the crash report.
#[test]
fn dead_terminal_exits_129_without_restoring() {
    let fixture = fixture();
    let mut child = spawn_interactive(&fixture, &agent_environment(&fixture));
    child.wait_for(
        "to show full startup help and loaded resources.",
        Duration::from_secs(20),
    );
    child.close_master();

    let code = child.wait(Duration::from_secs(20));
    let text = child.output();
    assert_eq!(code, 129, "dead terminals exit 129; output:\n{text}");
    assert!(
        !text.contains("pi exiting due to uncaughtException:"),
        "the terminal is not restored; output:\n{text}"
    );
}

/// QA r83: when the pty is pi's controlling terminal, closing it sends SIGHUP and later reads
/// return EOF instead of `EIO`. Pi must still exit 129 and not restart onto the dead terminal.
#[test]
fn controlling_terminal_hangup_exits_129() {
    let fixture = fixture();
    let pi = env!("CARGO_BIN_EXE_pi");
    // `setsid -c` makes the pty the controlling terminal of a new session, as a terminal emulator does.
    let mut child = pty::spawn(
        Path::new("setsid"),
        &["-c", pi],
        &agent_environment(&fixture),
        &fixture.work,
    );
    child.wait_for(
        "to show full startup help and loaded resources.",
        Duration::from_secs(20),
    );
    child.close_master();

    let code = child.wait(Duration::from_secs(20));
    let text = child.output();
    assert_eq!(code, 129, "a hung-up controlling terminal exits 129; output:\n{text}");
}

/// Serves one openai-completions turn that calls the bash tool with `command`; later requests
/// are left unanswered.
fn serve_one_bash_tool_call(command: String) -> std::net::SocketAddr {
    use std::io::{BufRead, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind provider fixture");
    let address = listener.local_addr().expect("provider address");
    std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let mut reader = io::BufReader::new(stream);
        let mut content_length = 0;
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|read| read > 0) && line.trim_end() != "" {
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                content_length = value.trim().parse().expect("content length");
            }
            line.clear();
        }
        let mut body = vec![0; content_length];
        reader.read_exact(&mut body).expect("request body");
        let call = serde_json::json!({
            "id": "chatcmpl-bash", "object": "chat.completion.chunk", "created": 1, "model": "fixture-model",
            "choices": [{"index": 0, "delta": {"tool_calls": [{
                "index": 0, "id": "call-bash", "type": "function",
                "function": {"name": "bash", "arguments": serde_json::json!({"command": command}).to_string()}
            }]}, "finish_reason": null}]
        });
        let done = serde_json::json!({
            "id": "chatcmpl-bash", "object": "chat.completion.chunk", "created": 1, "model": "fixture-model",
            "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
        });
        let body = format!("data: {call}\n\ndata: {done}\n\ndata: [DONE]\n\n");
        let mut stream = reader.into_inner();
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        // Keep accepting so later requests wait instead of failing fast.
        for stream in listener.incoming() {
            std::mem::forget(stream);
        }
    });
    address
}

fn write_bash_provider_config(fixture: &Fixture, provider: std::net::SocketAddr) {
    write_settings(
        &fixture.agent_dir,
        serde_json::json!({"approvalPreset":"auto-approve","approvalPolicy":"auto-approve","quietStartup":true}),
    );
    let models = serde_json::json!({"providers": {"bash-fixture": {
        "api": "openai-completions", "apiKey": "fixture-only", "baseUrl": format!("http://{provider}/v1"),
        "models": [{"id": "fixture-model", "name": "Bash fixture", "reasoning": false, "input": ["text"],
            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
            "contextWindow": 8192, "maxTokens": 1024}]
    }}});
    std::fs::write(fixture.agent_dir.join("models.json"), models.to_string()).expect("models.json");
}

fn process_is_running(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z'))
    })
}

/// QA r84: closing the terminal while a foreground bash tool call runs must not leave the
/// command running after pi exits 129.
#[test]
fn controlling_terminal_hangup_stops_a_running_foreground_bash_command() {
    let fixture = fixture();
    let pid_file = fixture.work.join("payload.pid");
    let provider = serve_one_bash_tool_call(format!("sleep 600 & echo $! > '{}'; wait", pid_file.display()));
    write_bash_provider_config(&fixture, provider);
    let pi = env!("CARGO_BIN_EXE_pi");
    let mut child = pty::spawn(
        Path::new("setsid"),
        &["-c", pi, "--provider", "bash-fixture", "--model", "fixture-model"],
        &agent_environment(&fixture),
        &fixture.work,
    );
    child.wait_for("fixture-model", Duration::from_secs(20));
    child.write_input("run the command\r");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let payload = loop {
        if let Some(pid) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<i32>().ok())
        {
            break pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "bash payload did not start; output:\n{}",
            child.output()
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    child.close_master();
    let code = child.wait(Duration::from_secs(20));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while process_is_running(payload) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let survived = process_is_running(payload);
    if survived && let Some(pid) = rustix::process::Pid::from_raw(payload) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
    assert_eq!(
        code,
        129,
        "a hung-up controlling terminal exits 129; output:\n{}",
        child.output()
    );
    assert!(
        !survived,
        "the foreground bash command must stop when pi exits on hangup"
    );
}

fn assert_worker_crash(kind: &str) {
    let fixture = fixture();
    let trigger = fixture._temp.path().join("panic-now");
    let mut environment = agent_environment(&fixture);
    environment.push(("PI_RUST_CRASH_TRIGGER".to_owned(), trigger.display().to_string()));
    environment.push(("PI_RUST_CRASH_WORKER".to_owned(), kind.to_owned()));
    let mut child = pty::spawn(
        &std::env::current_exe().expect("test executable"),
        &["--ignored", "--exact", "worker_panic_child", "--nocapture"],
        &environment,
        &fixture.work,
    );
    let original = child.initial_termios();
    child.wait_for(
        "to show full startup help and loaded resources.",
        Duration::from_secs(20),
    );
    // A DA reply without Kitty support enables modifyOtherKeys.
    child.write_input("\x1b[?1;2c");
    child.wait_for("\x1b[>4;2m", Duration::from_secs(5));
    assert_ne!(child.termios(), original, "interactive mode must enter raw mode");
    std::fs::write(&trigger, "panic").expect("trigger panic");
    let code = child.wait(Duration::from_secs(20));
    let text = child.output();
    if kind == "dead" {
        assert_eq!(code, 129, "dead worker terminal; output:\n{text}");
        assert!(!text.contains("pi exiting due to uncaughtException:"));
        assert!(!text.contains("\x1b[?2004l"));
        assert_ne!(child.termios(), original, "dead terminal must not attempt restoration");
        return;
    }
    assert_eq!(code, 1, "worker panic must exit 1; output:\n{text}");
    let banner = text
        .find("pi exiting due to uncaughtException:")
        .unwrap_or_else(|| panic!("missing crash banner; output:\n{text}"));
    for sequence in ["\x1b[?25h", "\x1b[?2004l", "\x1b[<u", "\x1b[>4;0m"] {
        assert!(
            text[..banner].contains(sequence),
            "missing restore {sequence:?}; output:\n{text}"
        );
    }
    assert!(text[banner..].contains("Error: worker boom"), "worker payload: {text}");
    assert_eq!(child.termios(), original, "restore original cooked mode");
}

#[test]
fn extension_thread_panic_restores_the_terminal() {
    assert_worker_crash("thread");
}

#[test]
fn dead_terminal_error_on_a_worker_exits_129_without_restoring() {
    assert_worker_crash("dead");
}

#[test]
fn blocking_pool_panic_restores_the_terminal() {
    assert_worker_crash("blocking");
}

#[test]
fn tokio_worker_panic_restores_the_frozen_terminal() {
    assert_worker_crash("task");
}

#[test]
#[ignore = "PTY child entry point"]
fn worker_panic_child() {
    let Some(trigger) = std::env::var_os("PI_RUST_CRASH_TRIGGER") else {
        return;
    };
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    let dead = std::env::var("PI_RUST_CRASH_WORKER").expect("worker kind") == "dead";
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(tokio::task::LocalSet::new().run_until(async move {
        let crash = move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while !Path::new(&trigger).exists() {
                assert!(std::time::Instant::now() < deadline, "panic trigger timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
            if dead {
                std::panic::panic_any(io::Error::from_raw_os_error(rustix::io::Errno::IO.raw_os_error()));
            }
            panic!("worker boom");
        };
        match std::env::var("PI_RUST_CRASH_WORKER").expect("worker kind").as_str() {
            "thread" | "dead" => {
                std::thread::spawn(crash);
            }
            "blocking" => {
                tokio::task::spawn_blocking(crash);
            }
            "task" => {
                tokio::spawn(async move { crash() });
            }
            _ => panic!("unknown worker kind"),
        }
        let code = pi_coding_agent::main_runner::main(&[], Default::default())
            .await
            .expect("main");
        std::process::exit(code);
    }));
}

fn capture_stop_output(fixture: &Fixture, worker: bool) -> String {
    let mut environment = agent_environment(fixture);
    environment.push(("PI_RUST_STOP_MODE".to_owned(), worker.to_string()));
    let mut child = pty::spawn(
        &std::env::current_exe().expect("test executable"),
        &["--ignored", "--exact", "terminal_stop_child", "--nocapture"],
        &environment,
        &fixture.work,
    );
    child.wait_for("STOP_READY", Duration::from_secs(10));
    // Fetch the stored baseline only after the child has entered raw mode.
    let original = child.initial_termios();
    assert_ne!(child.termios(), original, "interactive mode must enter raw mode");
    child.write_input("\x1b[?1;2c");
    child.wait_for("\x1b[>4;2m", Duration::from_secs(5));
    child.write_input("x");
    assert_eq!(child.wait(Duration::from_secs(10)), 0);
    assert_eq!(child.termios(), original);
    child
        .output()
        .split_once("STOP_START\n")
        .expect("stop marker")
        .1
        .to_owned()
}

#[test]
fn worker_restore_matches_normal_ui_stop_bytes() {
    let fixture = fixture();
    let normal = capture_stop_output(&fixture, false);
    let worker = capture_stop_output(&fixture, true);
    assert_eq!(worker, normal, "stop output must be byte-identical");
}

#[test]
#[ignore = "PTY child entry point"]
fn terminal_stop_child() {
    use pi_coding_agent::modes::interactive::interactive_mode::{
        InteractiveTuiHandle, InteractiveTuiOptions, create_interactive_tui,
    };
    use pi_tui::Terminal;
    use pi_tui::tui::component;
    use std::cell::RefCell;
    use std::io::Write;
    use std::rc::Rc;

    let Ok(mode) = std::env::var("PI_RUST_STOP_MODE") else {
        return;
    };
    let worker = mode.as_str();
    let terminal: Rc<RefCell<dyn Terminal>> = Rc::new(RefCell::new(pi_tui::ProcessTerminal::new()));
    let restore = terminal.borrow().crash_restore().expect("real terminal restore");
    let ui = InteractiveTuiHandle::new(create_interactive_tui(InteractiveTuiOptions {
        show_hardware_cursor: false,
        log_directory: JsString::from(std::env::var("PI_CODING_AGENT_DIR").expect("agent dir")),
        terminal: Some(terminal.clone()),
    }));
    ui.add_child(component(pi_tui::Text::new("restore fixture", 0, 0)));
    ui.set_terminal_color_scheme_notifications(true);
    ui.start().expect("start");
    ui.render_now().unwrap();
    terminal.borrow_mut().set_progress(true);
    // Drain input directly so the final 'x' is a deterministic stop request.
    std::io::stdout().write_all(b"STOP_READY\n").expect("ready");
    loop {
        let events = terminal.borrow_mut().poll_events();
        if events
            .iter()
            .any(|event| matches!(event, pi_tui::terminal::TerminalEvent::Input(text) if text == "x"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    std::io::stdout().write_all(b"STOP_START\n").expect("stop marker");
    if worker == "true" {
        std::thread::spawn(move || {
            restore.restore_then(|result| {
                result.expect("restore");
                std::process::exit(0);
            })
        })
        .join()
        .expect("restore thread");
    } else {
        ui.stop().unwrap();
        std::process::exit(0);
    }
}

#[test]
fn rethrown_terminal_errors_use_the_node_stream_message() {
    // Node: `Error: write EPIPE` / `Error: read EBADF` for stream `error` events.
    let write = pi_tui::terminal::TerminalIoError {
        syscall: "write",
        error: io::Error::from_raw_os_error(rustix::io::Errno::PIPE.raw_os_error()),
    };
    let read = pi_tui::terminal::TerminalIoError {
        syscall: "read",
        error: io::Error::from_raw_os_error(rustix::io::Errno::BADF.raw_os_error()),
    };
    assert_eq!(terminal_error_message(&write), "write EPIPE");
    assert_eq!(terminal_error_message(&read), "read EBADF");
}

/// Pinned `SessionList.render` calls `shortenPath`, which calls `os.homedir()`
/// without a catch (`session-selector.ts:31-34,499-500`); the failure reaches
/// the uncaught handler (`interactive-mode.ts:4527-4604`).
#[test]
fn uncaught_exception_restores_the_terminal_and_exits_one() {
    let fixture = fixture();
    let library = passwd_failure::compile(fixture._temp.path());
    let marker = fixture._temp.path().join("fail-passwd");
    let cwd = JsString::from(fixture.work.to_str().unwrap());
    let agent = JsString::from(fixture.agent_dir.to_str().unwrap());
    let session_dir = pi_coding_agent::core::session_manager::get_default_session_dir(&cwd, Some(&agent)).unwrap();
    let session_dir = PathBuf::from(session_dir.to_utf8().unwrap());
    std::fs::create_dir_all(&session_dir).unwrap();
    let header = serde_json::json!({"type":"session","version":3,"id":"q13-crash-fixture","timestamp":"2026-10-23T00:00:00.000Z","cwd":fixture.work});
    let message = serde_json::json!({"type":"message","id":"q13-user","parentId":null,"timestamp":"2026-10-23T00:00:00.000Z","message":{"role":"user","content":[{"type":"text","text":"Q13 resume crash fixture"}],"timestamp":1792713600000.0}});
    std::fs::write(
        session_dir.join("2026-10-23T00-00-00-000Z_q13-crash-fixture.jsonl"),
        format!("{header}\n{message}\n"),
    )
    .unwrap();
    let metadata = serde_json::from_value(serde_json::json!({
        "sessionPath": session_dir.join("2026-10-23T00-00-00-000Z_q13-crash-fixture.jsonl"),
        "id": "q13-crash-fixture", "cwd": fixture.work,
        "createdAt": "2026-10-23T00:00:00.000Z", "modifiedAt": "2026-10-23T00:00:00.000Z",
        "messageCount": 1, "firstMessage": "Q13 resume crash fixture"
    }))
    .unwrap();
    pi_coding_agent::core::session_control_db::write_session_metadata(
        JsString::from(fixture.state_dir.join("control.sqlite").to_str().unwrap()),
        &metadata,
    )
    .unwrap();
    let mut environment = agent_environment(&fixture);
    environment.extend([
        ("LD_PRELOAD".to_owned(), library.to_str().unwrap().to_owned()),
        (
            "PI_TEST_PASSWD_FAILURE_FILE".to_owned(),
            marker.to_str().unwrap().to_owned(),
        ),
        (
            "PI_TEST_PASSWD_HOME".to_owned(),
            fixture.home.to_str().unwrap().to_owned(),
        ),
    ]);
    let mut child = pty::spawn(
        Path::new("/usr/bin/env"),
        &["-u", "HOME", env!("CARGO_BIN_EXE_pi")],
        &environment,
        &fixture.work,
    );
    let original_termios = child.initial_termios();
    child.wait_for(
        "to show full startup help and loaded resources.",
        Duration::from_secs(20),
    );
    child.write_input("\x1b[?1;2c");
    child.wait_for("\x1b[>4;2m", Duration::from_secs(5));
    assert_ne!(child.termios(), original_termios, "interactive mode enters raw mode");
    child.write_input("/resume\r");
    child.wait_for("Q13 resume crash fixture", Duration::from_secs(20));
    std::fs::write(marker, "fail").unwrap();
    child.write_input("\x10");
    assert_eq!(child.wait(Duration::from_secs(20)), 1);
    let text = child.output();
    let banner = text
        .find("pi exiting due to uncaughtException:")
        .unwrap_or_else(|| panic!("missing crash report: {text}"));
    let restore = text
        .find("\x1b[?2004l")
        .unwrap_or_else(|| panic!("missing terminal restore: {text}"));
    assert!(restore < banner, "{text}");
    for sequence in ["\x1b[?25h", "\x1b[<u", "\x1b[>4;0m"] {
        assert!(
            text[..banner].contains(sequence),
            "missing restore {sequence:?}: {text}"
        );
    }
    assert_eq!(child.termios(), original_termios, "restore original cooked mode");
    assert!(
        text.contains(
            "SystemError [ERR_SYSTEM_ERROR]: A system error occurred: uv_os_homedir returned EIO (i/o error)"
        ),
        "{text}"
    );
    assert!(
        !text.contains("thread '"),
        "native crash must not print a Rust panic: {text}"
    );
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;

#[path = "interactive_crash/external_editor_draft.rs"]
mod external_editor_draft;
#[path = "interactive_crash/no_external_editor.rs"]
mod no_external_editor;
