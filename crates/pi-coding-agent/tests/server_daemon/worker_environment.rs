//! The environment that a real daemon gives its workers.

use super::file_manager_pilot::launch;
use super::*;
use serde_json::json;
use std::collections::HashMap;

const PROJECT: &str = "/home/osso/file-manager";
/// Prints the fixture's `manager` file. Without that file it fails after it printed a value.
const SYSTEMCTL: &str = r#"#!/usr/bin/python3
import pathlib, sys
assert sys.argv[1:] == ['--user', 'show-environment'], sys.argv
manager = pathlib.Path(__file__).with_name('manager')
if not manager.exists():
    print('NIRI_SOCKET=/run/secret.sock')
    sys.exit('Failed to connect to bus')
print(manager.read_text())
"#;

fn environment_of(pid: i32) -> HashMap<String, String> {
    let bytes = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
    String::from_utf8(bytes)
        .unwrap()
        .split('\0')
        .filter_map(|entry| entry.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

fn managed_launcher_pid(server: &tokio::process::Child) -> i32 {
    std::fs::read_dir(format!("/proc/{}/task", server.id().unwrap()))
        .unwrap()
        .filter_map(|task| std::fs::read_to_string(task.unwrap().path().join("children")).ok())
        .flat_map(|pids| pids.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
        .find(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/cmdline")).is_ok_and(|line| line.contains("pi-project-launch"))
        })
        .expect("managed worker launcher")
        .parse()
        .unwrap()
}

async fn resumed_environment(
    fixture: &RealDaemonFixture,
    server: &tokio::process::Child,
    client: &mut tokio::io::BufReader<UnixStream>,
    id: &str,
) -> HashMap<String, String> {
    let resume = json!({"id":id,"type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id});
    daemon_data(daemon_request(client, resume).await);
    environment_of(session_worker_pid(server, id).await)
}

/// aso, 2026-12-22: pi-server started before niri, so its workers kept the NIRI_SOCKET of an old login.
#[tokio::test]
async fn ordinary_workers_get_the_user_managers_current_environment() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    for id in ["restored", "second", "unread"] {
        fixture.seed_ended_session(id);
    }
    let owned = json!([{"sessionId":"restored","cwd":fixture.path("work")}]);
    std::fs::write(fixture.path("agent/server-sessions.json"), owned.to_string()).unwrap();
    let systemctl = fixture.path("systemctl");
    std::fs::write(&systemctl, SYSTEMCTL).unwrap();
    std::fs::set_permissions(systemctl, std::fs::Permissions::from_mode(0o700)).unwrap();
    let manager = fixture.path("manager");
    std::fs::write(&manager, "NIRI_SOCKET=/run/first.sock\nHOME=/wrong\nPATH=/wrong\n").unwrap();
    let mut command = fixture.server_command();
    command.env("NIRI_SOCKET", "/run/old.sock").env("ONLY_SERVER", "kept");
    let (mut server, mut client) = launch(&fixture, &mut command).await;

    let restored = environment_of(session_worker_pid(&server, "restored").await);
    assert_eq!(restored["NIRI_SOCKET"], "/run/first.sock");
    assert_eq!(restored["ONLY_SERVER"], "kept");
    assert_eq!(restored["HOME"], fixture.path("home").to_str().unwrap());
    assert_ne!(restored["PATH"], "/wrong");

    std::fs::write(&manager, "NIRI_SOCKET=$'/run/new\\x20login.sock'\n").unwrap();
    let second = resumed_environment(&fixture, &server, &mut client, "second").await;
    assert_eq!(second["NIRI_SOCKET"], "/run/new login.sock");

    let start = json!({"id":"managed","type":"start_session","cwd":PROJECT});
    daemon_data(daemon_request(&mut client, start).await);
    let managed = environment_of(managed_launcher_pid(&server));
    assert_eq!(managed["NIRI_SOCKET"], "/run/old.sock");

    std::fs::remove_file(manager).unwrap();
    let unread = resumed_environment(&fixture, &server, &mut client, "unread").await;
    assert_eq!(unread["NIRI_SOCKET"], "/run/old.sock");
    drop(client);
    fixture.stop(&mut server).await;
    let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
    let failure = "pi server: worker start: could not read the systemd user environment: \
                   Command failed: systemctl --user show-environment\nFailed to connect to bus";
    assert!(log.contains(failure), "{log}");
    assert!(!log.contains(".sock\n") && !log.contains("NIRI_SOCKET"), "{log}");
}
