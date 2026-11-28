//! Host relay process and cross-implementation behavior; always run by the Cargo sandbox runner.
use std::process::{Command, Stdio};

#[test]
fn removed_relay_commands_fail_before_starting_a_session() {
    for subcommand in ["serve", "connect"] {
        let temp = tempfile::tempdir().unwrap();
        let sessions = temp.path().join("sessions");
        let result = Command::new(env!("CARGO_BIN_EXE_pi"))
            .args(["relay", subcommand])
            .env("PI_CODING_AGENT_DIR", temp.path().join("agent"))
            .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
            .env("PI_CODING_AGENT_SESSION_DIR", &sessions)
            .env("PI_OFFLINE", "1")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(result.stderr).unwrap(),
            "pi relay was removed: cross-host messages use the pi server hub link (server.hub).\n"
        );
        assert!(result.stdout.is_empty());
        assert!(!sessions.exists());
    }
}

#[test]
fn standalone_flag_and_resident_console_rejection_precede_startup() {
    use pi_coding_agent::cli::args::parse_args;
    let valid = parse_args(&["--no-supervisor".into(), "--no-session".into()]);
    assert_eq!(valid.no_supervisor, Some(true));
    assert!(valid.diagnostics.is_empty());
    assert!(!valid.unknown_flags.contains_key("no-supervisor"));
    let invalid = parse_args(&["--no-supervisor".into(), "--name".into(), "x".into()]);
    assert_eq!(
        invalid
            .diagnostics
            .iter()
            .map(|d| d.message.as_str())
            .collect::<Vec<_>>(),
        vec![
            "--no-supervisor requires --no-session",
            "--no-supervisor cannot be combined with --name"
        ]
    );
    let temp = tempfile::tempdir().unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["--architect", "--no-supervisor", "--no-session"])
        .env("PI_CODING_AGENT_DIR", temp.path())
        .env("PI_CODING_AGENT_STATE_DIR", temp.path())
        .env("PI_OFFLINE", "1")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(
        String::from_utf8(result.stderr)
            .unwrap()
            .contains("resident consoles are unavailable in standalone worker mode")
    );

    let after_terminator = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["--no-supervisor", "--no-session", "--print", "--", "--architect"])
        .env("PI_CODING_AGENT_DIR", temp.path())
        .env("PI_CODING_AGENT_STATE_DIR", temp.path())
        .env("PI_OFFLINE", "1")
        .output()
        .unwrap();
    assert!(
        !String::from_utf8(after_terminator.stderr)
            .unwrap()
            .contains("resident consoles are unavailable in standalone worker mode")
    );
}
