use pi_coding_agent::utils::open_browser::{browser_command, launch_browser_command};

#[test]
fn selects_the_platform_launcher() {
    assert_eq!(
        browser_command("darwin", "https://example.com"),
        ("open".to_owned(), vec!["https://example.com".to_owned()])
    );
    assert_eq!(
        browser_command("win32", "https://example.com"),
        (
            "rundll32".to_owned(),
            vec![
                "url.dll,FileProtocolHandler".to_owned(),
                "https://example.com".to_owned()
            ]
        )
    );
    assert_eq!(
        browser_command("linux", "https://example.com"),
        ("xdg-open".to_owned(), vec!["https://example.com".to_owned()])
    );
}

#[test]
fn keeps_metacharacters_as_a_single_argument() {
    let (program, arguments) = browser_command("linux", "https://example.com/?a=1&b=2|3;4^5");
    assert_eq!(program, "xdg-open");
    assert_eq!(arguments, vec!["https://example.com/?a=1&b=2|3;4^5".to_owned()]);
}

#[test]
fn launcher_failures_do_not_panic() {
    launch_browser_command("pi-definitely-missing-launcher", &[]);
}

/// Frozen `spawn(..., { detached: true }).unref()`: the launcher leads its own session (Node calls
/// `setsid`) and is reaped once it exits instead of staying a zombie child of Pi.
#[test]
fn launcher_runs_in_its_own_session_and_is_reaped() {
    let directory = tempfile::tempdir().unwrap();
    let report = directory.path().join("pgid");
    launch_browser_command(
        "sh",
        &[
            "-c".to_owned(),
            format!("ps -o pid=,pgid=,sid= -p $$ > '{}'", report.display()),
        ],
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let (pid, pgid, sid) = loop {
        let text = std::fs::read_to_string(&report).unwrap_or_default();
        let fields: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        if fields.len() == 3 {
            break (fields[0].clone(), fields[1].clone(), fields[2].clone());
        }
        assert!(std::time::Instant::now() < deadline, "launcher never reported");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(pid, pgid, "launcher must lead a new process group");
    assert_eq!(pid, sid, "launcher must lead a new session");
    let stat = std::path::Path::new("/proc").join(&pid).join("stat");
    while std::fs::read_to_string(&stat).is_ok_and(|stat| !stat.contains(") Z ")) {
        assert!(std::time::Instant::now() < deadline, "launcher never exited");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    while std::fs::read_to_string(&stat).is_ok() {
        assert!(std::time::Instant::now() < deadline, "exited launcher was not reaped");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
