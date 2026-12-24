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

fn in_peak_probe() -> bool {
    const PROBE: &str = "PI_RPC_BRANCH_PEAK";
    if std::env::var_os(PROBE).is_some() {
        return true;
    }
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
    false
}

#[test]
fn reopened_tool_starts_bound_decoded_message_scratch() {
    use pi_ai::types::{AssistantMessage, ToolCall};
    use serde_json::json;
    use std::io::Write;

    if !in_peak_probe() {
        return;
    }
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let timestamp = "2025-01-01T00:00:04Z";
    let header = json!({"type":"session", "version":3, "id":"large", "timestamp":timestamp, "cwd":"/repo"});
    writeln!(file, "{header}").unwrap();
    let mut message = AssistantMessage::empty("faux", "faux", "test", 1.0);
    let mut args = JsObject::new();
    args.insert("series".into(), JsValue::Array(vec![JsValue::Number(7.0); 8192]));
    message
        .content
        .push(AssistantContent::ToolCall(ToolCall::new("plot", "graph", args)));
    let mut parent = None;
    for i in 0..48 {
        let id = format!("m{i}");
        let entry = json!({"type":"message", "id":id,"parentId":parent,"timestamp":timestamp,"message":message});
        writeln!(file, "{entry}").unwrap();
        parent = Some(id);
    }
    let manager = SessionManager::open_read_only(&file.path().to_str().unwrap().into(), None).unwrap();
    assert_eq!(manager.branch_from_leaf(None).count(), 48);
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = peak_kib();
    let starts = tool_call_starts(&manager, &[("plot".to_owned(), 1_735_689_604_000.0)]);
    let growth = peak_kib().saturating_sub(before);
    eprintln!("RPC branch peak: +{growth} KiB");
    assert_eq!(js_json::stringify_object_lossless(&starts), r#"{"plot":1735689604000}"#);
    assert!(growth < 8192, "reopened tool times exceeded 8 MiB");
}

#[tokio::test]
async fn rpc_messages_bounds_scratch_for_non_conversation_branch_entries() {
    if !in_peak_probe() {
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
