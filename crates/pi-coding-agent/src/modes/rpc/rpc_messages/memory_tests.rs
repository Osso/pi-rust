use super::*;
use crate::core::auth_storage::AuthStorage;
use crate::core::model_registry::ModelRegistry;
use crate::core::resource_loader::StaticResourceLoader;
use crate::core::sdk::{CreateAgentSessionOptions, create_agent_session};
use pi_js_compat::js_json::JsString;

fn peak_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn rpc_messages_bounds_scratch_for_non_conversation_branch_entries() {
    const PROBE: &str = "PI_RPC_BRANCH_PEAK";
    if std::env::var_os(PROBE).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(PROBE, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.contains("RPC branch peak:"),
            "{stderr}"
        );
        eprint!("{stderr}");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let cwd = JsString::from(root.path().to_str().unwrap());
    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap()),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(SessionManager::in_memory(Some(&cwd), None).unwrap()),
        ..Default::default()
    })
    .await
    .unwrap()
    .session;
    for _ in 0..32 {
        let data = JsValue::Array(vec![JsValue::Number(7.0); 8192]);
        session
            .session_manager()
            .append_custom_entry(&"plot".into(), Some(data))
            .unwrap();
    }
    let before = peak_kib();
    let reply = rpc_messages(&session).unwrap();
    let growth = peak_kib().saturating_sub(before);
    eprintln!("RPC branch peak: +{growth} KiB");
    assert_eq!(
        js_json::stringify_lossless(&reply),
        r#"{"messages":[],"toolCallStarts":{}}"#
    );
    assert!(growth < 4096, "get_messages exceeded 4 MiB for an empty conversation");
}
