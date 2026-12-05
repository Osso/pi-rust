use pi_coding_agent::core::session_control_db::read_session_metadata;

#[test]
fn concurrent_processes_initialize_shared_control_databases_without_column_races() {
    let tmp = tempfile::tempdir().unwrap();
    let start_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 500;
    let executable = std::env::current_exe().unwrap();
    let mut children = Vec::new();
    for _ in 0..6 {
        children.push(
            std::process::Command::new(&executable)
                .args([
                    "--exact",
                    "repin_control_schema::concurrent_migration_opener_process_helper",
                    "--nocapture",
                ])
                .env("PI_CONTROL_MIGRATION_OPENER_DIR", tmp.path())
                .env("PI_CONTROL_MIGRATION_OPENER_START_AT", start_at.to_string())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "concurrent opener failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn concurrent_migration_opener_process_helper() {
    let Ok(directory) = std::env::var("PI_CONTROL_MIGRATION_OPENER_DIR") else {
        return;
    };
    let start_at = std::env::var("PI_CONTROL_MIGRATION_OPENER_START_AT")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    while (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64)
        < start_at
    {}
    for index in 0..20 {
        let path = format!("{directory}/control-{index}.sqlite");
        read_session_metadata(&path, "/absent")
            .unwrap_or_else(|error| panic!("control DB open failed for {path}: {error}"));
    }
}
