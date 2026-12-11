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
