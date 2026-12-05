use pi_coding_agent::core::auth_storage::{AuthStorage, GetApiKeyOptions};
use pi_js_compat::js_json::JsString;
use serde_json::json;
use std::{fs, time::SystemTime};
fn fixture() -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!(
        "public-auth-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&p).unwrap();
    p.join("private/nested/auth.json")
}
#[test]
fn source_runtime_precedence_status_errors_and_reload_recovery() {
    let path = fixture();
    let storage = AuthStorage::create(Some(&JsString::from(path.to_str().unwrap()))).unwrap();
    storage.set_runtime_api_key("synthetic", &JsString::from("runtime"));
    assert!(storage.has_auth("synthetic").unwrap());
    assert!(!storage.has("synthetic"));
    assert_eq!(storage.get_auth_status("synthetic").source.as_deref(), Some("runtime"));
    assert!(!storage.get_auth_status("synthetic").configured);
    storage
        .set("synthetic", json!({"type":"api_key","key":"stored"}))
        .unwrap();
    assert!(storage.get_auth_status("synthetic").configured);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert_eq!(
        rt.block_on(storage.get_api_key("synthetic", GetApiKeyOptions::default()))
            .unwrap()
            .map(|key| key.to_utf8().unwrap())
            .as_deref(),
        Some("runtime")
    );
    storage.remove_runtime_api_key("synthetic");
    assert_eq!(
        rt.block_on(storage.get_api_key("synthetic", GetApiKeyOptions::default()))
            .unwrap()
            .map(|key| key.to_utf8().unwrap())
            .as_deref(),
        Some("stored")
    );
    fs::write(&path, "broken-json").unwrap();
    storage.reload();
    assert_eq!(storage.get("synthetic").unwrap().to_serde().unwrap()["key"], "stored");
    assert!(
        storage
            .set("other", json!({"type":"api_key","key":"x"}))
            .unwrap_err()
            .to_string()
            .contains("Cannot update auth storage because it could not be loaded")
    );
    assert!(!storage.drain_errors().is_empty());
    assert!(storage.drain_errors().is_empty());
    fs::write(&path, "{}").unwrap();
    storage.set("2", json!({"type":"api_key","key":"two"})).unwrap();
    storage.set("1", json!({"type":"api_key","key":"one"})).unwrap();
    assert_eq!(
        storage.list_providers(),
        ["1", "2"].map(pi_js_compat::js_json::JsString::from)
    );
    storage.logout("2").unwrap();
    assert!(!storage.has("2"));
    assert_eq!(
        rt.block_on(storage.get_api_key(
            "missing",
            GetApiKeyOptions {
                include_fallback: false,
                ..Default::default()
            }
        ))
        .unwrap(),
        None
    );
}
