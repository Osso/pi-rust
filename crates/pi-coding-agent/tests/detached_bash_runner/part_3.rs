use super::*;
use pi_coding_agent::core::session_delete::{SessionDeleteResult, delete_session_tree};

async fn delete_fixture_session(fixture: &Fixture) {
    fs::write(&fixture.session_path, "{}\n").expect("session transcript");
    let result = delete_session_tree(
        &fixture.session_path.clone().into(),
        Some(&fixture.control_db_path.clone().into()),
    )
    .await;
    assert!(matches!(result, SessionDeleteResult::Success { .. }), "{result:?}");
    assert!(!Path::new(&fixture.session_path).exists());
}

async fn assert_output_stopped(job: &LoopingRunner) {
    wait_for(|| !is_process_identity_alive(&job.payload), "payload exit").await;
    let stopped_len = job.output_len();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(job.output_len(), stopped_len, "output must stop growing after delete");
}

/// QA r135 F8 (user decision 2026-12-10): deleting a session stops its running background
/// jobs through the detached cancellation command before the rows disappear.
#[tokio::test]
async fn deleting_a_session_stops_its_running_background_job() {
    let fixture = fixture("2026-12-10T22:00:00.000Z");
    let mut job = spawn_looping_runner(&fixture);
    let runner_identity = read_process_identity(job.runner.id()).expect("runner identity");

    delete_fixture_session(&fixture).await;

    assert!(
        !is_process_identity_alive(&runner_identity),
        "delete returns only after the runner exits"
    );
    assert!(job.runner.try_wait().expect("runner status").is_some());
    assert!(
        !is_process_identity_alive(&job.payload),
        "the runner stops its payload before it exits"
    );
    assert_output_stopped(&job).await;
    assert!(
        read_multi_agent_agent(&fixture.control_db_path, &fixture.session_path, &job.job_id)
            .expect("read")
            .is_none()
    );
}

#[derive(Clone, Copy)]
enum PickerAction {
    Delete,
    Archive,
}

/// Runs one session picker (`pi -r`) action on the fixture session and returns the rendered picker.
async fn run_picker_action(fixture: &Fixture, action: PickerAction) -> String {
    use pi_coding_agent::core::session_manager::SessionInfo;
    use pi_coding_agent::modes::interactive::components::session_selector::{
        SessionListLoader, SessionSelectorComponent, SessionSelectorOptions,
    };
    use pi_tui::Component;
    pi_coding_agent::modes::interactive::theme::init_theme(Some(&"dark".into()), false).unwrap();
    pi_coding_agent::core::keybindings::KeybindingsManager::new(Vec::new(), None).install();
    fs::write(&fixture.session_path, "{}\n").expect("session transcript");
    let session_path = JsString::from(&fixture.session_path);
    let listed = session_path.clone();
    let loader: SessionListLoader = std::rc::Rc::new(move |_| {
        let session = SessionInfo {
            path: listed.clone(),
            id: "main".into(),
            cwd: "/fixture".into(),
            name: Some("picked".into()),
            is_archived: Some(false),
            parent_session_path: None,
            created: 7258118400000.0,
            modified: 7258118400000.0,
            message_count: 2,
            first_message: "fixture".into(),
        };
        Box::pin(async move { Ok(vec![session]) })
    });
    let mut selector = SessionSelectorComponent::new(
        loader.clone(),
        loader,
        std::rc::Rc::new(|_| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        std::rc::Rc::new(|| {}),
        SessionSelectorOptions {
            rename_session: None,
            show_rename_hint: None,
            keybindings: None,
            control_db_path: Some(fixture.control_db_path.clone().into()),
            archived_sessions_loader: None,
            current_session_file_path: None,
        },
    );
    selector.load_current_sessions().await;
    match action {
        PickerAction::Delete => selector.delete_session(&session_path).await,
        PickerAction::Archive => selector.archive_selected_session(&session_path).await,
    }
    selector
        .render(120)
        .iter()
        .map(JsString::to_utf8_lossy)
        .collect::<Vec<_>>()
        .join("\n")
}

/// QA r137 F4: a job runner does not have the session open, so the session picker deletes a
/// session whose background job runs, with a live or a dead runner, and stops the job.
#[tokio::test]
async fn session_picker_delete_stops_running_background_jobs() {
    for kill_runner in [false, true] {
        let fixture = fixture("2026-12-11T10:00:00.000Z");
        let mut job = spawn_looping_runner(&fixture);
        if kill_runner {
            job.runner.kill().expect("SIGKILL the runner");
            job.runner.wait().expect("reap the runner");
        }

        let rendered = run_picker_action(&fixture, PickerAction::Delete).await;

        assert!(
            rendered.contains("Session deleted"),
            "dead runner {kill_runner}: {rendered}"
        );
        assert!(!Path::new(&fixture.session_path).exists());
        assert_output_stopped(&job).await;
        if !kill_runner {
            assert!(job.runner.try_wait().expect("runner status").is_some());
        }
    }
}

/// Archive still skips a session while its background job runs (session-archive.md).
#[tokio::test]
async fn session_picker_archive_keeps_a_session_with_a_running_background_job() {
    let fixture = fixture("2026-12-11T10:00:00.000Z");
    let mut job = spawn_looping_runner(&fixture);

    let rendered = run_picker_action(&fixture, PickerAction::Archive).await;

    assert!(
        rendered.contains("Session is open in another pi process; close it first"),
        "{rendered}"
    );
    assert!(Path::new(&fixture.session_path).exists());
    assert!(is_process_identity_alive(&job.payload));
    job.runner.kill().expect("stop the runner this test started");
    job.runner.wait().expect("reap the runner");
}

/// Resets VmHWM to the current RSS (proc(5) `clear_refs` value 5).
fn reset_peak_rss() {
    fs::write("/proc/self/clear_refs", "5").unwrap();
}

fn peak_rss_kib() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn sha256_file(path: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    std::io::copy(&mut fs::File::open(path).unwrap(), &mut hasher).unwrap();
    format!("{:x}", hasher.finalize())
}

/// A finished 96 MiB Bash log is hashed for the terminal receipt and replayed by a restored Bash
/// call without either step holding the whole log in memory.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn terminal_input_and_restored_bash_stream_a_96_mib_log() {
    use pi_agent_core::agent::AgentTool;
    use pi_ai::types::TextOrImageContent;
    const ZEROS: u64 = 96 << 20;
    const SHA256: &str = "7588f862785cf8247b66ac998726d7ba241e363d2c2093a9b8c546258b1b9cb5";
    const MAX_GROWTH_KIB: u64 = 64 * 1024;
    let fixture = fixture("2026-12-11T10:00:00.000Z");
    let job_id = JsString::from("bash_1");
    let ownership = register(&fixture, &job_id, test_process_identity("runner"));
    let output_path = encode_node_utf8(&ownership.artifacts.output_path);
    let log = fs::File::create(&output_path).unwrap();
    std::os::unix::fs::FileExt::write_all_at(&log, b"\nEND\n", ZEROS).unwrap();

    reset_peak_rss();
    let before = peak_rss_kib();
    let terminal = create_detached_job_terminal_input(
        &ownership.artifacts,
        &ownership.identity,
        DetachedJobOutcome::Completed {
            exit_code: None,
            summary: None,
        },
        &JsString::from("2026-12-11T10:00:00.000Z"),
        None,
        None,
    )
    .expect("terminal");
    let terminal_growth_kib = peak_rss_kib().saturating_sub(before);

    let tool = restored_tool(&fixture, "completed", None, Path::new(&output_path));
    let updates = Arc::new(std::sync::Mutex::new(Vec::new()));
    let received = Arc::clone(&updates);
    reset_peak_rss();
    let before = peak_rss_kib();
    let result = tool
        .execute(
            "restore".into(),
            pi_js_compat::js_json!({"command":"printf must-not-launch"}),
            None,
            Arc::new(move |update| {
                received.lock().unwrap().push(update.content);
                Ok(())
            }),
            None,
        )
        .await
        .expect("restored result");
    let tool_growth_kib = peak_rss_kib().saturating_sub(before);

    assert_eq!(terminal.output.size, ZEROS as i64 + 5);
    assert_eq!(terminal.output.sha256, SHA256);
    let [TextOrImageContent::Text(content)] = result.content.as_slice() else {
        panic!("expected one text result");
    };
    assert!(content.text.starts_with("END\n"));
    let updates = updates.lock().unwrap();
    assert_eq!(updates.len(), 2, "only initial and final snapshots");
    assert!(updates[0].is_empty());
    let [TextOrImageContent::Text(tail)] = updates[1].as_slice() else {
        panic!("expected the restored tail");
    };
    assert_eq!(tail.text, "END\n");
    let saved = result.details.expect("details")["fullOutputPath"]
        .as_string()
        .map(encode_node_utf8)
        .expect("fullOutputPath");
    assert_eq!(fs::metadata(&saved).unwrap().len(), ZEROS + 5);
    assert_eq!(sha256_file(&saved), SHA256);
    fs::remove_file(&saved).unwrap();
    assert!(
        terminal_growth_kib <= MAX_GROWTH_KIB && tool_growth_kib <= MAX_GROWTH_KIB,
        "peak RSS growth KiB: terminal input {terminal_growth_kib}, restored Bash {tool_growth_kib}; max {MAX_GROWTH_KIB}"
    );
}

/// A job whose runner already died does not block deletion; its orphaned payload is stopped.
#[tokio::test]
async fn deleting_a_session_with_a_dead_runner_stops_the_orphaned_payload() {
    let fixture = fixture("2026-12-10T22:00:00.000Z");
    let mut job = spawn_looping_runner(&fixture);
    job.runner.kill().expect("SIGKILL the runner");
    job.runner.wait().expect("reap the runner");
    assert!(is_process_identity_alive(&job.payload));

    delete_fixture_session(&fixture).await;

    assert_output_stopped(&job).await;
}
