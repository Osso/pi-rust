//! Platform-independent policy of `pi server --windows-service`: argument parsing, where the
//! server runs, restart timing, and the server environment.

use std::time::{Duration, Instant};

use pi_coding_agent::cli::windows_service::{
    Action, ChildState, ServiceArgs, Supervisor, Target, decode_environment_block, desired_target,
    encode_environment_block, parse_service_args, server_environment,
};

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn pairs(values: &[(&str, &str)]) -> Vec<(String, String)> {
    values
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn service_mode_takes_a_user_and_a_log_file() {
    assert_eq!(
        parse_service_args(&args(&["server", "--windows-service", "adeia", r"C:\pi\server.log"])),
        Some(Ok(ServiceArgs {
            user: "adeia".into(),
            log_file: r"C:\pi\server.log".into()
        }))
    );
    assert_eq!(parse_service_args(&args(&["server"])), None);
    assert_eq!(parse_service_args(&args(&["server", "--link"])), None);
    for invalid in [
        &["server", "--windows-service"][..],
        &["server", "--windows-service", "adeia"],
        &["server", "--windows-service", "", "log"],
        &["server", "--windows-service", "adeia", "log", "extra"],
    ] {
        assert_eq!(
            parse_service_args(&args(invalid)),
            Some(Err("Usage: pi server --windows-service <user> <log-file>".into()))
        );
    }
}

#[test]
fn server_runs_in_the_console_session_only_while_the_user_owns_it() {
    assert_eq!(desired_target("adeia", Some((1, "adeia"))), Target::Session(1));
    assert_eq!(desired_target("adeia", Some((3, "ADEIA"))), Target::Session(3));
    // Logon screen, another user at the console, or no console session.
    assert_eq!(desired_target("adeia", Some((1, ""))), Target::Background);
    assert_eq!(desired_target("adeia", Some((2, "guest"))), Target::Background);
    assert_eq!(desired_target("adeia", None), Target::Background);
}

#[test]
fn first_poll_launches_where_the_server_belongs() {
    let mut supervisor = Supervisor::new();
    let now = Instant::now();
    assert_eq!(
        supervisor.next_action(now, Target::Background, ChildState::None),
        Action::Launch(Target::Background)
    );
    assert_eq!(
        supervisor.next_action(now, Target::Background, ChildState::Running(Target::Background)),
        Action::Wait
    );
}

#[test]
fn logon_moves_the_server_into_the_session_without_delay() {
    let mut supervisor = Supervisor::new();
    let now = Instant::now();
    assert_eq!(
        supervisor.next_action(now, Target::Session(1), ChildState::Running(Target::Background)),
        Action::Switch {
            from: Target::Background,
            to: Target::Session(1)
        }
    );
    assert_eq!(
        supervisor.next_action(now, Target::Session(1), ChildState::None),
        Action::Launch(Target::Session(1))
    );
    // Logoff moves it back.
    assert_eq!(
        supervisor.next_action(now, Target::Background, ChildState::Running(Target::Session(1))),
        Action::Switch {
            from: Target::Session(1),
            to: Target::Background
        }
    );
}

#[test]
fn crashes_restart_with_a_doubling_delay_capped_at_a_minute() {
    let mut supervisor = Supervisor::new();
    let mut now = Instant::now();
    let target = Target::Session(1);
    let mut delays = Vec::new();
    for _ in 0..9 {
        let Action::Reap { delay } = supervisor.next_action(
            now,
            target,
            ChildState::Exited {
                ran_for: Duration::from_secs(2),
            },
        ) else {
            panic!("an exit is reaped");
        };
        delays.push(delay.as_secs());
        assert_eq!(
            supervisor.next_action(now + delay - Duration::from_millis(1), target, ChildState::None),
            Action::Wait
        );
        now += delay;
        assert_eq!(
            supervisor.next_action(now, target, ChildState::None),
            Action::Launch(target)
        );
    }
    assert_eq!(delays, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
}

#[test]
fn a_crash_after_a_healthy_run_restarts_after_one_second() {
    let mut supervisor = Supervisor::new();
    let now = Instant::now();
    let quick = ChildState::Exited {
        ran_for: Duration::from_secs(1),
    };
    for _ in 0..4 {
        supervisor.next_action(now, Target::Background, quick);
    }
    assert_eq!(
        supervisor.next_action(
            now,
            Target::Background,
            ChildState::Exited {
                ran_for: Duration::from_secs(600)
            }
        ),
        Action::Reap {
            delay: Duration::from_secs(1)
        }
    );
}

#[test]
fn a_move_during_restart_backoff_launches_at_once() {
    let mut supervisor = Supervisor::new();
    let now = Instant::now();
    for _ in 0..5 {
        supervisor.next_action(
            now,
            Target::Background,
            ChildState::Exited {
                ran_for: Duration::ZERO,
            },
        );
    }
    assert_eq!(
        supervisor.next_action(now, Target::Session(1), ChildState::None),
        Action::Wait,
        "a failing server still waits out its delay"
    );
    assert_eq!(
        supervisor.next_action(now, Target::Session(1), ChildState::Running(Target::Background)),
        Action::Switch {
            from: Target::Background,
            to: Target::Session(1)
        }
    );
    assert_eq!(
        supervisor.next_action(now, Target::Session(1), ChildState::None),
        Action::Launch(Target::Session(1))
    );
}

#[test]
fn server_environment_is_the_user_environment_plus_service_pi_variables() {
    let user = pairs(&[
        ("USERPROFILE", r"C:\Users\adeia"),
        ("Path", r"C:\Windows"),
        ("pi_coding_agent_dir", r"C:\old"),
    ]);
    let service = pairs(&[
        ("USERPROFILE", r"C:\Windows\system32\config\systemprofile"),
        ("PI_CODING_AGENT_DIR", r"C:\pi\agent"),
        ("PI_CODING_AGENT_STATE_DIR", r"C:\pi\state"),
        ("PIPE", "not-pi"),
    ]);
    assert_eq!(
        server_environment(user, &service),
        pairs(&[
            ("USERPROFILE", r"C:\Users\adeia"),
            ("Path", r"C:\Windows"),
            ("PI_CODING_AGENT_DIR", r"C:\pi\agent"),
            ("PI_CODING_AGENT_STATE_DIR", r"C:\pi\state"),
        ])
    );
}

#[test]
fn environment_blocks_round_trip_including_drive_entries() {
    let environment = pairs(&[
        ("=C:", r"C:\Users"),
        ("PATH", r"C:\a;C:\b"),
        ("Ünï", "x=y"),
        ("EMPTY", ""),
    ]);
    let block = encode_environment_block(&environment);
    assert_eq!(&block[block.len() - 2..], &[0, 0]);
    assert_eq!(decode_environment_block(&block), Ok(environment));
    assert_eq!(encode_environment_block(&[]), vec![0, 0]);
    assert_eq!(decode_environment_block(&[0, 0]), Ok(Vec::new()));
}
