use super::*;

#[test]
fn closing_resume_does_not_abandon_a_confirmed_deletion() {
    use pi_coding_agent::core::session_control_db::{
        get_control_db_path, read_session_metadata, write_session_metadata,
    };
    use pi_coding_agent::core::session_manager::get_default_session_dir;
    use serde_json::json;

    let fixture = fixture();
    let cwd = JsString::from(fixture.work.to_str().unwrap());
    let agent_dir = JsString::from(fixture.agent_dir.to_str().unwrap());
    let session_dir = get_default_session_dir(&cwd, Some(&agent_dir)).unwrap();
    let file = Path::new(&encode_node_utf8(&session_dir)).join("held-deletion.jsonl");
    let header =
        json!({"type":"session","version":3,"id":"held-deletion","timestamp":"2026-10-23T00:00:00.000Z","cwd":cwd});
    let message = json!({"type":"message","id":"m1","parentId":null,"timestamp":"2026-10-23T00:00:01.000Z","message":{"role":"user","content":"Held deletion fixture","timestamp":1}});
    std::fs::write(&file, format!("{header}\n{message}\n")).unwrap();
    let db = get_control_db_path(fixture.state_dir.to_str().unwrap());
    let path = JsString::from(file.to_str().unwrap());
    write_session_metadata(
        &db,
        &serde_json::from_value(json!({
            "sessionPath": path, "id": "held-deletion", "cwd": cwd,
            "createdAt": "2026-10-23T00:00:00.000Z", "modifiedAt": "2026-10-23T00:00:01.000Z",
            "messageCount": 1, "firstMessage": "Held deletion fixture"
        }))
        .unwrap(),
    )
    .unwrap();

    let bin = fixture._temp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let started = fixture._temp.path().join("trash-started");
    let release = fixture._temp.path().join("trash-release");
    write_executable_script(
        &bin.join("trash"),
        r"#!/usr/bin/python3
import os, sys, time
from pathlib import Path
Path(os.environ['TRASH_STARTED']).write_text(str(os.getpid()))
release = Path(os.environ['TRASH_RELEASE'])
deadline = time.monotonic() + 30
while not release.exists():
    if time.monotonic() >= deadline:
        sys.exit(1)
    time.sleep(0.01)
for path in sys.argv[2:]:
    os.unlink(path)
",
    );
    let mut environment = agent_environment(&fixture);
    environment.extend([
        (
            "PATH".into(),
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        ),
        ("TRASH_STARTED".into(), started.display().to_string()),
        ("TRASH_RELEASE".into(), release.display().to_string()),
    ]);
    let mut child = crate::shared_pty::spawn(Path::new(env!("CARGO_BIN_EXE_pi")), &[], &environment, &fixture.work);
    let timeout = Duration::from_secs(20);
    child.wait_for("to show full startup help and loaded resources.", timeout);
    std::thread::sleep(Duration::from_millis(150));
    child.write_input("/resume\r");
    child.wait_for("Held deletion fixture", timeout);
    child.write_input("\x04");
    child.wait_for("Delete session?", timeout);
    child.write_input("\r");
    wait_for_pidfile(&started);

    child.write_input(ESCAPE);
    std::thread::sleep(Duration::from_millis(150));
    child.write_input("/session\r");
    child.wait_for("Session Info", timeout);
    assert!(file.exists(), "trash must still be pending when the selector closes");
    assert!(read_session_metadata(&db, &path).unwrap().is_some());

    std::fs::write(&release, "release").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while file.exists() || read_session_metadata(&db, &path).unwrap().is_some() {
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!file.exists(), "trash must finish removing the transcript");
    assert!(
        read_session_metadata(&db, &path).unwrap().is_none(),
        "metadata must be removed even after /resume closes"
    );
    child.write_input("/quit\r");
    assert_eq!(child.wait(timeout), 0, "{}", child.output());
}

#[test]
fn first_time_setup_persists_theme_and_analytics() {
    let fixture = fixture();
    let mut environment = base_environment(&fixture);
    environment.push(("PI_EXPERIMENTAL".to_owned(), "1".to_owned()));
    environment.push((
        "PI_CODING_AGENT_STATE_DIR".to_owned(),
        fixture.state_dir.display().to_string(),
    ));
    let inputs = vec![
        input("Pick a theme.", "j"),
        input("Pick a theme.", "\r"),
        input("Opt-in to anonymous usage data sharing?", "\r"),
        input("to show full startup help and loaded resources.", CTRL_C),
        input("to show full startup help and loaded resources.", CTRL_C),
    ];
    let outcome = run_under_pty(&fixture, &[], &environment, &inputs);
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(text.contains("Welcome to pi"), "stdout:\n{text:?}");
    assert!(text.contains("Pick a theme."), "stdout:\n{text:?}");
    assert!(
        text.contains("to show full startup help and loaded resources."),
        "stdout:\n{text:?}"
    );

    let settings_path = fixture.home.join(".config/pi/agent/settings.json");
    let settings = std::fs::read_to_string(&settings_path).expect("settings.json written");
    assert!(settings.contains(r#""theme": "light""#), "{settings}");
    assert!(settings.contains(r#""enableAnalytics": true"#), "{settings}");
}

#[test]
fn import_failure_exits_through_the_fatal_runtime_handler() {
    let fixture = fixture();
    std::fs::create_dir(fixture.work.join("bad-session")).expect("unreadable session path");
    let inputs = vec![
        input(
            "to show full startup help and loaded resources.",
            "/import bad-session\r",
        ),
        input("Replace current session with bad-session?", "\r"),
    ];
    let outcome = run_under_pty(&fixture, &[], &agent_environment(&fixture), &inputs);
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 1, "stdout:\n{}", encode_node_utf8(&text));
}

#[test]
fn quit_prints_the_resume_command() {
    let fixture = fixture();
    let work = fixture.work.display().to_string();
    let session_dir = pi_coding_agent::core::session_manager::get_default_session_dir(
        &JsString::from(&work),
        Some(&JsString::from(&fixture.agent_dir.display().to_string())),
    )
    .expect("session dir");
    std::fs::create_dir_all(encode_node_utf8(&session_dir)).expect("session dir");
    let session_file = Path::new(&encode_node_utf8(&session_dir)).join("quit-hint.jsonl");
    let entries = [
        serde_json::json!({"type":"session","version":3,"id":"quit-hint","timestamp":"2026-08-04T00:00:00.000Z","cwd":work}),
        serde_json::json!({"type":"message","id":"m-1","parentId":null,"timestamp":"2026-08-04T00:00:01.000Z","message":{"role":"user","content":"quit-hint-test","timestamp":1}}),
    ];
    let jsonl: String = entries.iter().map(|entry| format!("{entry}\n")).collect();
    std::fs::write(&session_file, jsonl).expect("session file");

    let inputs = vec![
        input("quit-hint-test", "\r"),
        input("to show full startup help and loaded resources.", CTRL_C),
        input("to show full startup help and loaded resources.", CTRL_C),
    ];
    let outcome = run_under_pty(
        &fixture,
        &["--session", &session_file.display().to_string()],
        &agent_environment(&fixture),
        &inputs,
    );
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(
        text.contains("To resume this session: pi --session quit-hint"),
        "stdout:\n{text:?}"
    );
}

#[test]
fn resume_picker_cancel_discards_later_archive_in_same_pty_write() {
    let fixture = fixture();
    let session_file = write_resume_picker_fixture(&fixture);
    let transcript = std::fs::read(&session_file).unwrap();
    let mut child = spawn_resume_picker_with_visible_row(&fixture);
    let db_path = fixture.state_dir.join("control.sqlite");
    let control_db = std::fs::read(&db_path).expect("control DB after the picker has loaded the row");

    let text = cancel_resume_picker_with_batch(&mut child, "\x03\x01"); // Ctrl+C, then Ctrl+A.

    assert!(
        std::fs::read(&db_path).unwrap() == control_db,
        "cancelling must leave the control DB unchanged; stdout:\n{text}"
    );
    assert_eq!(std::fs::read(&session_file).expect("active transcript"), transcript);
    assert!(!session_file.with_extension("jsonl.zst").exists());
    assert!(!text.contains("Session archived"), "stdout:\n{text}");
}

#[test]
fn resume_picker_keeps_archive_before_cancel_in_same_pty_write() {
    let fixture = fixture();
    let session_file = write_resume_picker_fixture(&fixture);
    let mut child = spawn_resume_picker_with_visible_row(&fixture);

    cancel_resume_picker_with_batch(&mut child, "\x01\x03"); // Ctrl+A, then Ctrl+C.

    assert_resume_picker_archived(&fixture, &session_file);
}

#[test]
fn resume_picker_reports_ordinary_archive_before_later_cancel() {
    let fixture = fixture();
    let session_file = write_resume_picker_fixture(&fixture);
    let mut child = spawn_resume_picker_with_visible_row(&fixture);

    child.write_input("\x01"); // Ctrl+A.
    child.wait_for("Session archived", Duration::from_secs(20));
    cancel_resume_picker_with_batch(&mut child, CTRL_C);

    assert_resume_picker_archived(&fixture, &session_file);
}

#[test]
fn resume_picker_rejects_missing_active_transcript() {
    assert_resume_picker_rejects_missing_transcript(false);
}

#[test]
fn resume_picker_rejects_missing_legacy_archive() {
    assert_resume_picker_rejects_missing_transcript(true);
}

#[test]
fn resume_flag_selects_a_session_and_starts_interactive_mode() {
    let fixture = fixture();
    write_resume_picker_fixture(&fixture);
    let inputs = vec![
        input("resume-pick-test", "\r"),
        input("to show full startup help and loaded resources.", CTRL_C),
        input("to show full startup help and loaded resources.", CTRL_C),
    ];
    let outcome = run_under_pty(&fixture, &["--resume"], &agent_environment(&fixture), &inputs);
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(text.contains("Resume Session"), "stdout:\n{text:?}");
    assert!(
        text.contains("to show full startup help and loaded resources."),
        "stdout:\n{text:?}"
    );
    assert!(!text.contains("No session selected"), "stdout:\n{text:?}");
}

#[test]
fn share_command_reports_a_missing_gh_login() {
    let fixture = fixture();
    let environment = share_environment(&fixture, "#!/bin/sh\nexit 1\n");
    let inputs = vec![
        input("to show full startup help and loaded resources.", "/share\r"),
        input("GitHub CLI is not logged in.", CTRL_C),
        input("to show full startup help and loaded resources.", CTRL_C),
    ];
    let outcome = run_under_pty(&fixture, &[], &environment, &inputs);
    let text = visible(&outcome.stdout);
    assert_eq!(outcome.code, 0, "stdout:\n{text:?}");
    assert!(
        text.contains("GitHub CLI is not logged in. Run 'gh auth login' first."),
        "stdout:\n{text:?}"
    );
}

#[test]
fn ctrl_z_stops_the_foreground_job() {
    let fixture = fixture();
    let binary = env!("CARGO_BIN_EXE_pi");
    // A job-control shell gives pi its own foreground process group, like a login terminal.
    let command_line = format!("bash --norc --noprofile -ic '{binary}; echo PI-JOB-STATUS=$?; kill -KILL %1'");
    let (mut child, output, reader) = spawn_pty_command(&fixture, &command_line, &agent_environment(&fixture));

    wait_for_marker(&output, "to show full startup help and loaded resources.");
    let mut stdin = child.stdin.take().expect("pty stdin");
    stdin.write_all(b"\x1a").expect("send Ctrl+Z");
    stdin.flush().expect("flush Ctrl+Z");
    // 148 = 128 + SIGTSTP: the shell regained control because the job stopped.
    wait_for_marker(&output, "PI-JOB-STATUS=148");

    // The shell kills the stopped job (`kill -KILL %1`) and exits.
    drop(stdin);
    wait_with_timeout(&mut child, Duration::from_secs(20));
    reader.join().expect("pty reader");
}

#[test]
fn sigterm_shuts_down_interactive_mode_gracefully() {
    let fixture = fixture();
    let pidfile = fixture._temp.path().join("pi.pid");
    let binary = env!("CARGO_BIN_EXE_pi");
    let command_line = format!("echo $$ > {}; exec {binary}", pidfile.display());
    let (mut child, output, reader) = spawn_pty_command(&fixture, &command_line, &agent_environment(&fixture));

    wait_for_marker(&output, "to show full startup help and loaded resources.");
    let pid = wait_for_pidfile(&pidfile);
    let Some(target) = rustix::process::Pid::from_raw(pid as i32) else {
        panic!("invalid pid {pid}");
    };
    rustix::process::kill_process(target, rustix::process::Signal::TERM).expect("SIGTERM");

    let code = wait_with_timeout(&mut child, Duration::from_secs(20));
    reader.join().expect("pty reader");
    let text = visible(&output.lock().expect("pty buffer"));
    assert_eq!(code, 0, "stdout:\n{text:?}");
    assert!(
        text.contains("to show full startup help and loaded resources."),
        "stdout:\n{text:?}"
    );
}

#[test]
fn sighup_restarts_interactive_mode_in_place() {
    let fixture = fixture();
    let pidfile = fixture._temp.path().join("pi.pid");
    let binary = env!("CARGO_BIN_EXE_pi");
    let command_line = format!(
        "{binary} < /dev/tty & echo $! > {}; wait $!; sleep 30",
        pidfile.display()
    );
    let (mut child, output, reader) = spawn_pty_command(&fixture, &command_line, &agent_environment(&fixture));

    wait_for_marker(&output, "to show full startup help and loaded resources.");
    let pid = wait_for_pidfile(&pidfile);
    let group = process_group_of(pid);
    let Some(target) = rustix::process::Pid::from_raw(pid as i32) else {
        panic!("invalid pid {pid}");
    };
    rustix::process::kill_process(target, rustix::process::Signal::HUP).expect("SIGHUP");

    wait_for_marker_count(&output, "to show full startup help and loaded resources.", 2);
    let text = visible(&output.lock().expect("pty buffer"));
    assert!(text.contains("Pi can explain its own features"), "stdout:\n{text:?}");

    kill_group(group);
    child.kill().ok();
    child.wait().ok();
    reader.join().expect("pty reader");
}

/// Voluntary context switches of all threads of `pid`.
#[cfg(target_os = "linux")]
fn wake_ups(pid: u32) -> u64 {
    std::fs::read_dir(format!("/proc/{pid}/task"))
        .expect("threads")
        .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("status")).ok())
        .filter_map(|status| {
            let count = status
                .lines()
                .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))?;
            count.trim().parse::<u64>().ok()
        })
        .sum()
}

#[test]
#[cfg(target_os = "linux")]
fn an_idle_prompt_seldom_wakes_and_still_shows_a_key() {
    let fixture = fixture();
    let mut child = crate::shared_pty::spawn(
        Path::new(env!("CARGO_BIN_EXE_pi")),
        &["--offline"],
        &agent_environment(&fixture),
        &fixture.work,
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let before = wake_ups(child.child.id());
        std::thread::sleep(Duration::from_secs(1));
        let count = wake_ups(child.child.id()) - before;
        // A 10 ms poll of the input alone makes 100.
        if !child.output().is_empty() && count < 50 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{count} wake-ups in one second at an idle prompt"
        );
    }
    child.write_input("idlekey");
    child.wait_for("idlekey", Duration::from_secs(5));
    child.write_input("\x03\x03");
    assert_eq!(child.wait(Duration::from_secs(20)), 0);
}
