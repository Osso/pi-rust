use super::repin_storage_history as oracle;
use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, RuntimeMailboxRegistrationOptions, read_runtime_mailbox_listener, read_session_health,
    register_runtime_mailbox_listener,
};
use pi_js_compat::js_json::JsString;
use serde_json::json;

#[test]
fn same_pid_new_runtime_advances_session_health_generation_in_both_runtimes() {
    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("source.sqlite");
    let native_db = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let recipient = RuntimeMailboxAddress {
        session_id: "same-pid-replacement".into(),
        agent_id: None,
    };
    let session_path = "/fixture/same-pid-replacement.jsonl";
    let native_session_path = JsString::from(session_path);
    let pid = std::process::id();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let source_result = source.request(&json!({
        "id": 1,
        "steps": [
            {"op":"call","args":["registerRuntimeMailboxListener",[source_db,recipient.clone(),pid,session_path,{"runtimeInstanceId":"runtime-a"}]]},
            {"op":"call","args":["registerRuntimeMailboxListener",[source_db,recipient.clone(),pid,session_path,{"runtimeInstanceId":"runtime-b"}]]},
            {"op":"call","args":["readSessionHealth",[source_db,recipient.session_id]]}
        ]
    }));
    assert_eq!(source_result["output"][0]["ok"], true, "{source_result}");
    assert_eq!(source_result["output"][1]["ok"], true, "{source_result}");
    let source_health = &source_result["output"][2]["value"];
    assert_eq!(source_health["agentGeneration"], json!(2));
    assert_eq!(source_health["pid"], json!(pid));
    assert_eq!(source_health["checkStatus"], json!("ok"));

    for runtime_instance_id in ["runtime-a", "runtime-b"] {
        register_runtime_mailbox_listener(
            &native_db,
            &recipient,
            pid,
            Some(&native_session_path),
            RuntimeMailboxRegistrationOptions {
                runtime_instance_id: Some(runtime_instance_id.into()),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let native_health = read_session_health(&native_db, &recipient.session_id).unwrap().unwrap();
    assert_eq!(native_health.pid, Some(pid));
    assert_eq!(native_health.agent_generation, 2);
    assert_eq!(
        native_health.check_status,
        pi_coding_agent::core::session_health::SessionCheckStatus::Ok
    );
}

#[test]
fn listener_path_assertion_distinguishes_absent_empty_and_real_paths() {
    let root = tempfile::tempdir().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let recipient = RuntimeMailboxAddress {
        session_id: "recipient".into(),
        agent_id: None,
    };
    for (index, path) in [None, Some(""), Some("/fixture/recipient.jsonl")]
        .into_iter()
        .enumerate()
    {
        let source_db = root.path().join(format!("source{index}.sqlite"));
        let native_db = JsString::from(root.path().join(format!("native{index}.sqlite")).to_str().unwrap());
        let mut args = vec![json!(source_db), json!(recipient), json!(std::process::id())];
        if let Some(path) = path {
            args.push(json!(path));
        }
        let result = source.request(&json!({"id":index,"steps":[{"op":"call","args":["registerRuntimeMailboxListener",args]},{"op":"call","args":["readRuntimeMailboxListener",[source_db,recipient]]}]}));
        assert_eq!(result["output"][0]["ok"], true, "{result}");
        assert_eq!(result["output"][1]["ok"], true, "{result}");
        register_runtime_mailbox_listener(
            &native_db,
            &recipient,
            std::process::id(),
            path.map(JsString::from).as_ref(),
            RuntimeMailboxRegistrationOptions::default(),
        )
        .unwrap();
        let native = read_runtime_mailbox_listener(&native_db, &recipient).unwrap().unwrap();
        assert_eq!(
            native.session_path.as_deref(),
            result["output"][1]["value"]["sessionPath"].as_str(),
            "input path {path:?}"
        );
    }
}
