use pi_js_compat::{js_json as json, js_json::JsString};
use pi_orchestrator::{
    config::orchestrator_dir,
    ipc::protocol::{encode_message, parse_request_line},
    storage::Storage,
};
#[test]
fn config_precedence_and_empty_overrides() {
    let mut env = std::collections::BTreeMap::new();
    assert_eq!(
        orchestrator_dir(&env, &JsString::from("/home/test")),
        JsString::from("/home/test/.pi/orchestrator")
    );
    env.insert("PI_CONFIG_DIR".into(), "/private/pi".into());
    assert_eq!(
        orchestrator_dir(&env, &JsString::from("/home/test")),
        JsString::from("/private/pi/orchestrator")
    );
    env.insert("PI_ORCHESTRATOR_DIR".into(), "/private/orch".into());
    assert_eq!(
        orchestrator_dir(&env, &JsString::from("/home/test")),
        JsString::from("/private/orch")
    );
    env.insert("PI_ORCHESTRATOR_DIR".into(), JsString::from(String::new()));
    assert_eq!(
        orchestrator_dir(&env, &JsString::from("/home/test")),
        JsString::from("/private/pi/orchestrator")
    );
}
#[test]
fn protocol_uses_js_numbers_key_order_and_newline() {
    let value = json!({"type":"rpc","instanceId":"中","command":{"type":"get_state","id":"x"},"n":1.0});
    assert_eq!(
        encode_message(&value),
        concat!(
            r#"{"type":"rpc","instanceId":"中","command":{"type":"get_state","id":"x"},"n":1}"#,
            "\n"
        )
    );
    assert_eq!(
        parse_request_line(&JsString::from(r#"{"type":"list"}"#)).unwrap(),
        json!({"type":"list"})
    );
    assert!(parse_request_line(&JsString::from("{")).is_err());
}
#[test]
fn storage_upsert_keeps_order_and_remove_preserves_other_records() {
    let d = tempfile::tempdir().unwrap();
    let s = Storage(JsString::from(
        (d.path().join("data")).to_str().expect("utf-8 test path"),
    ));
    assert!(s.load_instances().unwrap().is_empty());
    let record = |id, status| json!({"id":id,"status":status,"cwd":"/tmp","createdAt":"t"});
    s.upsert_instance(record("a", "online")).unwrap();
    s.upsert_instance(record("b", "starting")).unwrap();
    s.upsert_instance(record("a", "error")).unwrap();
    assert_eq!(
        s.load_instances().unwrap(),
        vec![record("a", "error"), record("b", "starting")]
    );
    s.remove_instance(&JsString::from("a")).unwrap();
    assert_eq!(s.load_instances().unwrap(), vec![record("b", "starting")]);
}

#[test]
fn config_paths_normalize_joined_segments_but_not_explicit_directory() {
    let env = [("PI_CONFIG_DIR".into(), "/private/pi/../config//".into())].into();
    assert_eq!(
        orchestrator_dir(&env, &JsString::from("/home/test")),
        JsString::from("/private/config/orchestrator")
    );
    let config = pi_orchestrator::config::Config {
        dir: "relative/../state//".into(),
    };
    assert_eq!(config.socket_path(), JsString::from("state/orchestrator.sock"));
}

#[test]
fn storage_absent_delete_corrupt_json_unknown_fields_and_enum_wire_values() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage(JsString::from(dir.path().to_str().expect("utf-8 test path")));
    assert!(storage.load_machine().unwrap().is_none());
    storage.delete_machine().unwrap();
    assert!(storage.get_instance(&JsString::from("missing")).unwrap().is_none());
    storage.remove_instance(&JsString::from("missing")).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("instances.json")).unwrap(),
        "[]"
    );
    std::fs::write(dir.path().join("machine.json"), "{").unwrap();
    assert!(storage.load_machine().is_err());
    std::fs::write(dir.path().join("instances.json"), "{").unwrap();
    assert!(storage.load_instances().is_err());
    use pi_orchestrator::types::{InstanceRecord, InstanceStatus, MachineRecord, RadiusRegistration};
    for (status, text) in [
        (InstanceStatus::Starting, "starting"),
        (InstanceStatus::Online, "online"),
        (InstanceStatus::Stopping, "stopping"),
        (InstanceStatus::Stopped, "stopped"),
        (InstanceStatus::Error, "error"),
    ] {
        assert_eq!(pi_js_compat::js_json::to_value(&status).unwrap(), json!(text));
        assert_eq!(
            pi_js_compat::js_json::from_value::<InstanceStatus>(&json!(text)).unwrap(),
            status
        );
    }
    let machine: MachineRecord = pi_js_compat::js_json::from_value(&json!({"id":"m","createdAt":"t"})).unwrap();
    assert_eq!(
        pi_js_compat::js_json::to_value(&machine).unwrap(),
        json!({"id":"m","createdAt":"t"})
    );
    let instance:InstanceRecord=pi_js_compat::js_json::from_value(&json!({"id":"i","status":"online","cwd":"/tmp","createdAt":"t","label":"test","sessionId":"s","sessionFile":"f","radiusPiId":"r","lastSeenAt":"seen"})).unwrap();
    assert_eq!(
        pi_js_compat::js_json::to_value(&instance).unwrap()["radiusPiId"],
        json!("r")
    );
    let registration: RadiusRegistration =
        pi_js_compat::js_json::from_value(&json!({"heartbeatIntervalMs":1000,"expiresInMs":2000})).unwrap();
    assert_eq!(registration.heartbeat_interval_ms, 1000);
}

#[test]
fn native_config_reports_packaging_version() {
    assert_eq!(pi_orchestrator::config::VERSION, "1.0.0");
    assert!(!std::hint::black_box(pi_orchestrator::config::IS_BUN_BINARY));
}

#[cfg(target_os = "linux")]
#[test]
fn storage_reports_filesystem_operation_failures() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let machine = dir.path().join("machine.json");
    let storage = Storage(dir.path().to_str().unwrap().into());
    let record = json!({"id":"m","createdAt":"t"});
    std::fs::create_dir(&machine).unwrap();
    assert_eq!(
        storage.load_machine().unwrap_err(),
        "EISDIR: illegal operation on a directory, read"
    );
    assert_eq!(
        storage.save_machine(&record).unwrap_err(),
        format!("EISDIR: illegal operation on a directory, open '{}'", machine.display())
    );
    assert_eq!(
        storage.delete_machine().unwrap_err(),
        format!(
            "Path is a directory: rm returned EISDIR (is a directory) {}",
            machine.display()
        )
    );
    std::fs::remove_dir(&machine).unwrap();
    symlink("/dev/full", &machine).unwrap();
    assert_eq!(
        storage.save_machine(&record).unwrap_err(),
        "ENOSPC: no space left on device, write"
    );
    std::fs::remove_file(&machine).unwrap();
    std::fs::write(&machine, "{}").unwrap();
    std::fs::set_permissions(&machine, std::fs::Permissions::from_mode(0o000)).unwrap();
    let read = storage.load_machine();
    let write = storage.save_machine(&record);
    std::fs::set_permissions(&machine, std::fs::Permissions::from_mode(0o600)).unwrap();
    let missing = dir.path().join("missing");
    let inaccessible = Storage(missing.to_str().unwrap().into());
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    let mkdir = inaccessible.save_machine(&record);
    let remove = storage.delete_machine();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        read.unwrap_err(),
        format!("EACCES: permission denied, open '{}'", machine.display())
    );
    assert_eq!(
        write.unwrap_err(),
        format!("EACCES: permission denied, open '{}'", machine.display())
    );
    assert_eq!(
        mkdir.unwrap_err(),
        format!("EACCES: permission denied, mkdir '{}'", missing.display())
    );
    assert_eq!(
        remove.unwrap_err(),
        format!("EACCES, Permission denied: '{}'", machine.display())
    );
}
