use super::{McpServerConfig, read_mcp_server_configs, read_token_file};
use crate::core::settings_manager::Settings;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

fn settings(value: serde_json::Value) -> Settings {
    serde_json::from_value(value).expect("settings object")
}

#[test]
fn reads_valid_entries_and_reports_invalid_ones() {
    let global = settings(serde_json::json!({"mcpServers": {
        "atlas": {"url": "https://gateway.invalid/mcp/", "tokenFile": "/home/u/.config/pi/agent/atlas.token"},
        "plain": {"url": "http://gateway.invalid/mcp/", "tokenFile": "/t"},
        "relative": {"url": "https://gateway.invalid/mcp/", "tokenFile": "atlas.token"},
        "bad.name": {"url": "https://gateway.invalid/mcp/", "tokenFile": "/t"}
    }}));
    let configs = read_mcp_server_configs(&global);
    assert_eq!(
        configs[0],
        Ok(McpServerConfig {
            name: "atlas".to_owned(),
            url: "https://gateway.invalid/mcp/".to_owned(),
            token_file: PathBuf::from("/home/u/.config/pi/agent/atlas.token"),
        })
    );
    assert!(configs[1].as_ref().unwrap_err().contains("https://"));
    assert!(configs[2].as_ref().unwrap_err().contains("absolute"));
    assert!(configs[3].as_ref().unwrap_err().contains("bad.name"));
    assert!(read_mcp_server_configs(&settings(serde_json::json!({}))).is_empty());
}

#[test]
fn token_file_must_be_owner_private_and_is_never_echoed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("atlas.token");
    std::fs::write(&path, "secret-pat\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let error = read_token_file(&path).unwrap_err();
    assert!(error.contains("chmod 600"), "{error}");
    assert!(!error.contains("secret-pat"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(read_token_file(&path).unwrap(), "secret-pat");
}
