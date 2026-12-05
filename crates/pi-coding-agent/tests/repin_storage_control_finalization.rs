use pi_coding_agent::core::multi_agent_store::AgentSnapshot;
use pi_coding_agent::core::runtime_process::{ProcessIdentity, read_process_identity};
use pi_coding_agent::core::session_control_db::{
    CreateMultiAgentChildWithRuntimeOwnershipInput, FinalizeDetachedJobInput, FinalizeDetachedJobResult,
    MultiAgentRuntimeOwnerIdentity, RuntimeMailboxAddress, RuntimeMailboxRegistrationOptions,
    create_multi_agent_child_with_runtime_ownership, finalize_detached_job,
    mark_runtime_mailbox_signal_keepalive_installed, register_runtime_mailbox_listener,
};
use pi_js_compat::js_json::{JsString, JsValue, from_value};
use serde_json::json;

#[cfg(target_os = "linux")]
struct ListenerProcess(std::process::Child);

#[cfg(target_os = "linux")]
impl Drop for ListenerProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn detached_finalization_wakes_the_owner_listener() {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("control.sqlite").display().to_string();
    let ready = root.path().join("listener-ready");
    let notified = root.path().join("listener-notified");
    let mut listener = ListenerProcess(
        Command::new(std::env::current_exe().unwrap())
            .arg0("pi")
            .args([
                "--exact",
                "repin_storage_control_finalization::owner_listener_worker",
                "--nocapture",
            ])
            .env("PI_FINALIZATION_DB", &db)
            .env("PI_FINALIZATION_READY", &ready)
            .env("PI_FINALIZATION_NOTIFIED", &notified)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let ready_deadline = Instant::now() + Duration::from_secs(5);
    while !ready.exists() && Instant::now() < ready_deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(ready.exists(), "listener process did not register");

    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let process_identity: ProcessIdentity = read_process_identity(std::process::id()).unwrap();
    let owner = MultiAgentRuntimeOwnerIdentity {
        session_id: "supervisor".into(),
        agent_id: None,
    };
    let agent: AgentSnapshot = from_value(&JsValue::from(json!({
        "id": "job",
        "parentId": "main",
        "displayName": "Job",
        "agentType": "worker",
        "lifecycle": "running",
        "revision": 1,
        "createdAt": now,
        "updatedAt": now,
        "cwd": "/fixture",
        "permission": {"policy": "on-request", "narrowed": true},
        "detached": true
    })))
    .unwrap();
    assert!(matches!(
        create_multi_agent_child_with_runtime_ownership(
            &db,
            &CreateMultiAgentChildWithRuntimeOwnershipInput {
                session_path: "/main.jsonl".into(),
                agent_id: "job".into(),
                process_identity: process_identity.clone(),
                owner: owner.clone(),
                now_iso: now.clone(),
                agent,
            }
        )
        .unwrap(),
        pi_coding_agent::core::session_control_db::CreateMultiAgentChildWithRuntimeOwnershipResult::Ok { .. }
    ));
    let terminal = FinalizeDetachedJobInput {
        session_path: "/main.jsonl".into(),
        terminal: from_value(&JsValue::from(json!({
            "jobId": "job",
            "owner": owner,
            "processIdentity": process_identity,
            "outputLabel": "Bash output",
            "terminalAt": now,
            "durationMs": 12,
            "outcome": {"kind": "completed", "exitCode": 0, "summary": "done"},
            "output": {"label": "Bash output", "path": "/output", "size": 4, "sha256": "abc"}
        })))
        .unwrap(),
    };
    assert!(matches!(
        finalize_detached_job(&db, &terminal).unwrap(),
        FinalizeDetachedJobResult::Ok { .. }
    ));

    let notified_deadline = Instant::now() + Duration::from_secs(2);
    while !notified.exists() && Instant::now() < notified_deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(notified.exists(), "finalization did not wake the listener");
    let _ = listener.0.kill();
    let _ = listener.0.wait();
}

#[cfg(target_os = "linux")]
#[test]
fn owner_listener_worker() {
    use std::time::Duration;

    let (Ok(db), Ok(ready), Ok(notified)) = (
        std::env::var("PI_FINALIZATION_DB"),
        std::env::var("PI_FINALIZATION_READY"),
        std::env::var("PI_FINALIZATION_NOTIFIED"),
    ) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut signal = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined2()).unwrap();
        let recipient = RuntimeMailboxAddress {
            agent_id: None,
            session_id: "supervisor".into(),
        };
        register_runtime_mailbox_listener(
            &db,
            &recipient,
            std::process::id(),
            Some(&JsString::from("/main.jsonl")),
            RuntimeMailboxRegistrationOptions::default(),
        )
        .unwrap();
        mark_runtime_mailbox_signal_keepalive_installed();
        std::fs::write(ready, "ready").unwrap();
        tokio::time::timeout(Duration::from_secs(10), signal.recv())
            .await
            .unwrap();
        std::fs::write(notified, "notified").unwrap();
    });
}
