//! QA r142 F1: a signal exit while the external editor is open removes the draft file
//! (`docs/specs/external-editor.md`: "Finally, attempt unlink").

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};

use super::{Fixture, agent_environment, fixture, pty, spawn_interactive, write_external_editor_setting};
use crate::shared_executable_script::write_executable_script;

const TIMEOUT: Duration = Duration::from_secs(20);

/// Installs an editor that records its pid and draft path, ignores HUP and TERM, then blocks.
fn install_blocking_editor(fixture: &Fixture) {
    let bin = fixture._temp.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin directory");
    let editor = bin.join("editor");
    let script = format!(
        "#!/bin/sh\ntrap '' HUP TERM\necho $$ > '{}'\nprintf '%s' \"$1\" > '{}'\nexec sleep 60\n",
        fixture.work.join("editor.pid").display(),
        fixture.work.join("editor-draft").display(),
    );
    write_executable_script(&editor, &script);
    write_external_editor_setting(fixture, &editor);
}

fn read_written_file(path: &Path, child: &pty::PtyChild) -> String {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && !text.trim().is_empty()
        {
            return text.trim().to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "{} was not written; output:\n{}",
            path.display(),
            child.output()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Types a draft, opens the editor, and returns the draft file path the editor received.
fn open_editor(fixture: &Fixture, child: &mut pty::PtyChild) -> PathBuf {
    child.wait_for("to show full startup help and loaded resources.", TIMEOUT);
    child.write_input("signal draft");
    child.wait_for("signal draft", TIMEOUT);
    child.write_input("\x07");
    let draft = PathBuf::from(read_written_file(&fixture.work.join("editor-draft"), child));
    assert_eq!(draft.parent(), Some(fixture._temp.path()));
    let content = std::fs::read_to_string(&draft).expect("draft file exists while the editor is open");
    assert_eq!(content, "signal draft");
    let mode = std::fs::metadata(&draft).expect("draft metadata").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "the draft is readable only by its owner (mode {mode:o})");
    draft
}

fn signal(child: &pty::PtyChild, signal: Signal) {
    let pid = Pid::from_raw(i32::try_from(child.child.id()).expect("pid fits i32")).expect("nonzero pid");
    kill_process(pid, signal).expect("signal the pi process this test started");
}

/// Stops the fake editor; its pid comes from the script this test wrote.
fn stop_editor(fixture: &Fixture) {
    let pid = std::fs::read_to_string(fixture.work.join("editor.pid")).expect("editor pid");
    if let Some(pid) = pid.trim().parse().ok().and_then(Pid::from_raw) {
        let _ = kill_process(pid, Signal::KILL);
    }
}

#[test]
fn sigterm_while_the_external_editor_is_open_removes_the_draft() {
    let fixture = fixture();
    install_blocking_editor(&fixture);
    let mut child = spawn_interactive(&fixture, &agent_environment(&fixture));
    let draft = open_editor(&fixture, &mut child);
    signal(&child, Signal::TERM);
    let code = child.wait(TIMEOUT);
    stop_editor(&fixture);
    assert_eq!(code, 0, "SIGTERM shuts down; output:\n{}", child.output());
    assert!(!draft.exists(), "draft {} stays on disk", draft.display());
}

#[test]
fn terminal_hangup_while_the_external_editor_is_open_removes_the_draft() {
    let fixture = fixture();
    install_blocking_editor(&fixture);
    let pi = env!("CARGO_BIN_EXE_pi");
    // `setsid -c` makes the pty the controlling terminal, so closing it sends SIGHUP.
    let mut child = pty::spawn(
        Path::new("setsid"),
        &["-c", pi],
        &agent_environment(&fixture),
        &fixture.work,
    );
    let draft = open_editor(&fixture, &mut child);
    child.close_master();
    let code = child.wait(TIMEOUT);
    stop_editor(&fixture);
    assert_eq!(code, 129, "a hung-up terminal exits 129; output:\n{}", child.output());
    assert!(!draft.exists(), "draft {} stays on disk", draft.display());
}

#[test]
fn sighup_restart_while_the_external_editor_is_open_removes_the_draft() {
    let fixture = fixture();
    install_blocking_editor(&fixture);
    let mut child = spawn_interactive(&fixture, &agent_environment(&fixture));
    let draft = open_editor(&fixture, &mut child);
    signal(&child, Signal::HUP);
    let deadline = Instant::now() + TIMEOUT;
    while draft.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let removed = !draft.exists();
    drop(child);
    stop_editor(&fixture);
    assert!(
        removed,
        "draft {} stays on disk after the SIGHUP restart",
        draft.display()
    );
}
