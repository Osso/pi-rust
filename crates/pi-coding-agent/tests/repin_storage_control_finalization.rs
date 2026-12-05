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

#[test]
fn gap_control_store_detached_reference_orders_and_legacy_terminal_replay() {
    use pi_js_compat::js_json;
    let root = tempfile::tempdir().unwrap();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let identity = read_process_identity(std::process::id()).unwrap();
    for (kind, outcome, result_wire, error_wire) in [
        (
            "completed",
            json!({"kind":"completed","exitCode":0,"summary":"done"}),
            r#"{"fileRefs":[{"label":"Bash output","path":"/output"},{"path":"/prior","label":"prior"}],"summary":"done","durationMs":12,"toolCallId":"tool"}"#,
            "",
        ),
        (
            "failed",
            json!({"kind":"failed","error":{"message":"failed","code":"FIXTURE"}}),
            r#"{"fileRefs":[{"label":"Bash output","path":"/output"},{"path":"/prior","label":"prior"}],"summary":"failed","durationMs":12,"toolCallId":"tool"}"#,
            r#", "error":{"message":"failed","code":"FIXTURE"}"#,
        ),
        (
            "aborted",
            json!({"kind":"aborted","reason":"stop"}),
            r#"{"fileRefs":[{"label":"Bash output","path":"/output"},{"path":"/prior","label":"prior"}],"durationMs":12,"toolCallId":"tool"}"#,
            "",
        ),
    ] {
        let owner = MultiAgentRuntimeOwnerIdentity {
            session_id: "supervisor".into(),
            agent_id: None,
        };
        let agent: AgentSnapshot = from_value(&JsValue::from(json!({"id":"job","parentId":"main","displayName":"Job","agentType":"worker","lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true},"worker":{"adapter":"runtime","handleId":std::process::id().to_string()},"result":{"fileRefs":[{"label":"prior","path":"/prior"},{"path":"/output","label":"Bash output"}]}}))).unwrap();
        let terminal = FinalizeDetachedJobInput { session_path: "/main.jsonl".into(), terminal: from_value(&JsValue::from(json!({"jobId":"job","owner":owner,"processIdentity":identity,"outputLabel":"Bash output","terminalAt":now,"toolCallId":"tool","durationMs":12,"outcome":outcome,"output":{"label":"Bash output","path":"/output","size":8,"sha256":"abc"}}))).unwrap() };
        for legacy in [false, true] {
            let db = root.path().join(format!("{kind}-{legacy}.sqlite"));
            let db = db.to_str().unwrap();
            create_multi_agent_child_with_runtime_ownership(
                db,
                &CreateMultiAgentChildWithRuntimeOwnershipInput {
                    session_path: "/main.jsonl".into(),
                    agent_id: "job".into(),
                    process_identity: identity.clone(),
                    owner: owner.clone(),
                    now_iso: now.clone(),
                    agent: agent.clone(),
                },
            )
            .unwrap();
            let connection = rusqlite::Connection::open(db).unwrap();
            if legacy {
                let raw = format!(
                    r#"{{"id":"job","parentId":"main","displayName":"Job","agentType":"worker","lifecycle":"{kind}","revision":2,"createdAt":"{now}","updatedAt":"{now}","cwd":"/fixture","permission":{{"policy":"on-request","narrowed":true}},"result":{result_wire}{error_wire}}}"#
                );
                connection
                    .execute("UPDATE multi_agent_agents SET data=? WHERE agent_id='job'", [&raw])
                    .unwrap();
            }
            let result = finalize_detached_job(db, &terminal).unwrap();
            assert!(
                matches!(
                    result,
                    FinalizeDetachedJobResult::Ok {
                        terminal_revision: 2,
                        ..
                    }
                ),
                "{kind}, legacy={legacy}: {result:?}"
            );
            let raw: String = connection
                .query_row("SELECT data FROM multi_agent_agents WHERE agent_id='job'", [], |row| {
                    row.get(0)
                })
                .unwrap();
            let persisted = js_json::parse_lossless(raw).unwrap();
            assert_eq!(persisted["lifecycle"], JsValue::String(kind.into()));
            assert_eq!(js_json::stringify_lossless(&persisted["result"]), result_wire);
            assert_eq!(finalize_detached_job(db, &terminal).unwrap(), result);
        }
    }
}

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
fn gap_control_store_empty_host_notifies_for_both_enqueue_apis() {
    use pi_coding_agent::core::session_control_db::{
        EnqueueRuntimeMailboxMessageInput, EnqueueStoredRuntimeMailboxMessageInput, enqueue_runtime_mailbox_message,
        enqueue_stored_runtime_mailbox_message, upsert_multi_agent_mailbox_message,
    };
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};
    for existing in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("control.sqlite").display().to_string();
        let ready = root.path().join("ready");
        let notified = root.path().join("notified");
        let _listener = ListenerProcess(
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
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(ready.exists(), "listener registration failed");
        let input = json!({"recipientHost":"", "recipient":{"sessionId":"supervisor","agentId":null}, "sender":{"sessionId":"sender","agentId":null}, "kind":"message", "storeRef":{"sessionPath":"/main.jsonl","messageId":"wake"}, "message":{"id":"wake","fromAgentId":"main","toAgentId":"main","kind":"message","status":"pending","body":"wake"}});
        if existing {
            upsert_multi_agent_mailbox_message(&db, "/main.jsonl", "wake", &JsValue::from(input["message"].clone()))
                .unwrap();
            let input: EnqueueRuntimeMailboxMessageInput = from_value(&JsValue::from(input)).unwrap();
            enqueue_runtime_mailbox_message(&db, &input).unwrap();
        } else {
            let input: EnqueueStoredRuntimeMailboxMessageInput = from_value(&JsValue::from(input)).unwrap();
            enqueue_stored_runtime_mailbox_message(&db, &input).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while !notified.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(notified.exists(), "listener not notified; existing={existing}");
    }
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
