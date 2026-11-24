use super::repin_storage_history as oracle;
use pi_coding_agent::core::multi_agent_store::AgentSnapshot;
use pi_coding_agent::core::runtime_process::{ProcessIdentity, read_process_identity};
use pi_coding_agent::core::session_control_db::{
    CreateMultiAgentChildWithRuntimeOwnershipInput, FinalizeDetachedJobInput, FinalizeDetachedJobResult,
    MultiAgentRuntimeOwnerIdentity, RuntimeMailboxAddress, RuntimeMailboxRegistrationOptions,
    create_multi_agent_child_with_runtime_ownership, finalize_detached_job,
    mark_runtime_mailbox_signal_keepalive_installed, register_runtime_mailbox_listener, with_control_db,
};
use pi_js_compat::js_json::{JsString, JsValue, from_value};
use serde_json::json;

#[test]
fn detached_finalization_uses_distinct_new_and_existing_reference_orders_and_replays_cross_runtime() {
    let root = tempfile::tempdir().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    for (case, kind) in ["completed", "failed", "aborted"].into_iter().enumerate() {
        let source_db = root.path().join(format!("source{case}.sqlite"));
        let native_db = JsString::from(root.path().join(format!("native{case}.sqlite")).to_str().unwrap());
        let now = pi_coding_agent::utils::iso_time::now_iso_string();
        let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
        let agent = json!({"id":"job","parentId":"main","displayName":"Job","agentType":"worker","lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true},"worker":{"adapter":"runtime","handleId":std::process::id().to_string()},"result":{"fileRefs":[{"label":"prior","path":"/prior"},{"path":"/output","label":"Bash output"}]}});
        let outcome = match kind {
            "completed" => json!({"kind":"completed","exitCode":0,"summary":"done"}),
            "failed" => json!({"kind":"failed","error":{"message":"failed","code":"FIXTURE"}}),
            "aborted" => json!({"kind":"aborted","reason":"stop"}),
            _ => unreachable!(),
        };
        let terminal = json!({"jobId":"job","owner":{"sessionId":"supervisor","agentId":null},"processIdentity":identity,"outputLabel":"Bash output","terminalAt":now,"toolCallId":"tool","durationMs":12,"outcome":outcome,"output":{"label":"Bash output","path":"/output","size":8,"sha256":"abc"}});
        let seed = |db: serde_json::Value| json!({"op":"call","args":["createMultiAgentChildWithRuntimeOwnership",[db,{"sessionPath":"/main.jsonl","agentId":"job","nowIso":now,"agent":agent,"processIdentity":identity,"owner":{"sessionId":"supervisor","agentId":null}}]]});
        let input = json!({"sessionPath":"/main.jsonl","terminal":terminal});
        let response=source.request(&json!({"id":1,"steps":[seed(json!(source_db)),seed(json!(native_db)),{"op":"call","args":["finalizeDetachedJob",[source_db,input]]},{"op":"fixtureSql","args":[source_db,"SELECT data FROM multi_agent_agents WHERE agent_id='job'"]}]}));
        assert_eq!(response["output"][2]["value"]["ok"], true, "{response}");
        let input = FinalizeDetachedJobInput {
            session_path: "/main.jsonl".into(),
            terminal: from_value(&JsValue::from(terminal.clone())).unwrap(),
        };
        let result = finalize_detached_job(&native_db, &input).unwrap();
        assert!(matches!(result, FinalizeDetachedJobResult::Ok { .. }), "{result:?}");
        let data = with_control_db(&native_db, |db| {
            Ok(
                db.query_row("SELECT data FROM multi_agent_agents WHERE agent_id='job'", [], |row| {
                    row.get::<_, String>(0)
                })?,
            )
        })
        .unwrap();
        assert_eq!(json!(data), response["output"][3]["value"][0]["data"], "{kind}");
        let native_replay = finalize_detached_job(source_db.to_str().unwrap(), &input).unwrap();
        assert!(
            matches!(native_replay, FinalizeDetachedJobResult::Ok { .. }),
            "{native_replay:?}"
        );
        let replay=source.request(&json!({"id":2,"steps":[{"op":"call","args":["finalizeDetachedJob",[native_db,{"sessionPath":"/main.jsonl","terminal":terminal}]]}]}));
        assert_eq!(replay["output"][0]["value"]["ok"], true, "{replay}");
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
