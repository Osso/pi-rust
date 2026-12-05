//! Frozen-source differential and bidirectional inspection relay proof.
use std::time::Duration;

use pi_coding_agent::core::session_control_db::list_runtime_mailbox_messages;
use pi_coding_agent::supervisor::inspect_session::{InspectRemoteSessionInput, inspect_remote_session};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::JsString;

fn temp() -> (tempfile::TempDir, String) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("UTF-8 fixture path")
        .to_owned();
    (directory, path)
}

#[tokio::test(start_paused = true)]
async fn remote_inspection_timeout_and_abort_return_pinned_errors() {
    let _watcher_test_guard = crate::supervisor_mail::REPLY_WATCHER_TEST_LOCK.lock().await;
    let (_directory, control_db_path) = temp();
    let input = || InspectRemoteSessionInput {
        control_db_path: JsString::from(&control_db_path),
        inspector_session_id: "supervisor-session".into(),
        target_session_id: "worker-session".into(),
        target_host: "offline-host".into(),
        signal: None,
    };
    let timeout = tokio::spawn(inspect_remote_session(input()));
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(30)).await;
    assert_eq!(
        timeout.await.unwrap().unwrap_err().to_string(),
        "No inspection reply from host offline-host; is its pi server linked to the hub?"
    );

    let controller = AbortController::new();
    let mut abort_input = input();
    abort_input.signal = Some(controller.signal());
    let aborted = tokio::spawn(inspect_remote_session(abort_input));
    tokio::task::yield_now().await;
    controller.abort(None);
    assert_eq!(
        aborted.await.unwrap().unwrap_err().to_string(),
        "Session inspection cancelled"
    );
    assert_eq!(
        list_runtime_mailbox_messages(JsString::from(&control_db_path))
            .unwrap()
            .len(),
        2
    );
}
