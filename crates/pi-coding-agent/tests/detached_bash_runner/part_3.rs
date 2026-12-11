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
