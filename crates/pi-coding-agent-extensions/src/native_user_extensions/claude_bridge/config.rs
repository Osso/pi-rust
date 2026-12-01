//! Source config.ts: shallow nested override, lossless user settings and notice marker.
use std::path::Path;

use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_fs::{NodeReadApi, decode_node_path, node_read_error_record};

pub fn merge_config(global: &JsValue, project: &JsValue) -> JsValue {
    let mut merged = JsObject::new();
    let notice = project
        .get("startupNoticeShown")
        .filter(|v| !matches!(v, JsValue::Null))
        .or_else(|| global.get("startupNoticeShown"));
    if let Some(notice) = notice {
        merged.insert("startupNoticeShown".into(), notice.clone());
    }
    let mut provider = global
        .get("provider")
        .and_then(JsValue::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(overrides) = project.get("provider").and_then(JsValue::as_object) {
        provider.extend(overrides.clone());
    }
    merged.insert("provider".into(), JsValue::Object(provider));
    JsValue::Object(merged)
}

pub fn load_config(agent_dir: &Path, cwd: &Path, config_dir_name: &str) -> JsValue {
    merge_config(
        &read_config(&agent_dir.join("claude-bridge.json")),
        &read_config(&cwd.join(config_dir_name).join("claude-bridge.json")),
    )
}

fn read_config(path: &Path) -> JsValue {
    let result = match std::fs::read(path) {
        Ok(bytes) => {
            js_json::parse_lossless(String::from_utf8_lossy(&bytes).as_ref()).map_err(|error| error.to_string())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return JsValue::Object(JsObject::new()),
        Err(error) => {
            let path_text = decode_node_path(path.as_os_str());
            let failure = node_read_error_record(&error, &path_text, NodeReadApi::ReadFileSync);
            Err(format!("{}: {}", failure.name, encode_node_utf8(&failure.message)))
        }
    };
    match result {
        Ok(value) => value,
        Err(error) => {
            eprintln!("claude-bridge: failed to parse {}: {error}", path.display());
            JsValue::Object(JsObject::new())
        }
    }
}

pub fn write_startup_notice(agent_dir: &Path, date: &str) -> Result<JsString, CallbackError> {
    let path = agent_dir.join("claude-bridge.json");
    let path_text: JsString = path
        .as_os_str()
        .to_str()
        .ok_or_else(|| CallbackError::new("Invalid config path"))?
        .into();
    let mut existing = match std::fs::read(&path) {
        Ok(bytes) => match js_json::parse_lossless(String::from_utf8_lossy(&bytes).as_ref()) {
            Ok(value) => value.into_object().unwrap_or_default(),
            Err(error) => {
                eprintln!(
                    "claude-bridge: leaving {} alone, it does not parse: {error}",
                    path.display()
                );
                return Ok(path_text);
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => JsObject::new(),
        Err(error) => {
            eprintln!(
                "claude-bridge: leaving {} alone, it does not parse: {error}",
                path.display()
            );
            return Ok(path_text);
        }
    };
    existing.insert("startupNoticeShown".into(), JsValue::String(date.into()));
    std::fs::create_dir_all(agent_dir).map_err(|e| CallbackError::new(e.to_string()))?;
    let json = js_json::stringify_lossless_pretty(&JsValue::Object(existing));
    std::fs::write(&path, format!("{json}\n")).map_err(|e| CallbackError::new(e.to_string()))?;
    Ok(path_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_bridge_config_project_fields_override_without_losing_global_settings() {
        let global = js_json::parse_lossless(
            r#"{"startupNoticeShown":"2026-10-01","provider":{"plan":"max","strictMcpConfig":true}}"#,
        )
        .unwrap();
        let project = js_json::parse_lossless(r#"{"provider":{"strictMcpConfig":false}}"#).unwrap();
        let expected = js_json::parse_lossless(
            r#"{"startupNoticeShown":"2026-10-01","provider":{"plan":"max","strictMcpConfig":false}}"#,
        )
        .unwrap();
        assert_eq!(merge_config(&global, &project), expected);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_project_config_reports_node_fs_error() {
        use std::fs::{self, Permissions};
        use std::os::unix::fs::PermissionsExt;
        use std::path::PathBuf;
        use std::process::Command;

        const PROJECT_ENV: &str = "PI_TEST_CLAUDE_BRIDGE_UNREADABLE_PROJECT";
        if rustix::process::geteuid().is_root() {
            return;
        }
        if let Some(project) = std::env::var_os(PROJECT_ENV) {
            let cwd = PathBuf::from(project);
            let config = load_config(&cwd.join("agent"), &cwd, ".pi");
            assert_eq!(config, pi_js_compat::js_json!({"provider": {}}));
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let config_dir = root.path().join(".pi");
        fs::create_dir(&config_dir).unwrap();
        let path = config_dir.join("claude-bridge.json");
        fs::write(&path, r#"{"provider":{"plan":"max"}}"#).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o000)).unwrap();

        let test =
            "native_user_extensions::claude_bridge::config::tests::unreadable_project_config_reports_node_fs_error";
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(PROJECT_ENV, root.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!(
                "claude-bridge: failed to parse {0}: Error: EACCES: permission denied, open '{0}'\n",
                path.display()
            )
        );
    }

    #[test]
    fn claude_bridge_config_files_round_trip_with_frozen_typescript() {
        use std::path::PathBuf;

        use super::super::oracle_test_support::Oracle;
        use pi_js_compat::js_json::JsValue;

        let root = tempfile::tempdir().unwrap();
        let source_agent = root.path().join("source-agent");
        let native_agent = root.path().join("native-agent");
        let cwd = root.path().join("project");
        let initial = r#"{"other":"\udfff","provider":{"plan":"max"}}"#;
        let mut oracle = Oracle::spawn(
            "claude-bridge-config-oracle.ts",
            "packages/coding-agent/extensions/claude-bridge/src",
        );
        let request = JsValue::object([
            ("id", JsValue::Number(1.0)),
            ("op", JsValue::String("writeNotice".into())),
            ("agentDir", JsValue::String(source_agent.to_str().unwrap().into())),
            ("initial", JsValue::String(initial.into())),
        ]);
        let source = oracle.request(&request);
        assert_eq!(source["ok"], JsValue::Bool(true), "{source:?}");
        let source_content = source["result"]["content"].as_string().unwrap();
        let date = source["result"]["date"].as_string().unwrap();

        std::fs::create_dir_all(&native_agent).unwrap();
        std::fs::write(native_agent.join("claude-bridge.json"), initial).unwrap();
        let native_path = write_startup_notice(&native_agent, &date.to_utf8().unwrap()).unwrap();
        assert_eq!(
            PathBuf::from(native_path.to_utf8().unwrap()),
            native_agent.join("claude-bridge.json")
        );
        assert_eq!(
            std::fs::read_to_string(native_agent.join("claude-bridge.json")).unwrap(),
            source_content.to_utf8().unwrap()
        );

        let read_native = oracle.request(&JsValue::object([
            ("id", JsValue::Number(2.0)),
            ("op", JsValue::String("load".into())),
            ("agentDir", JsValue::String(native_agent.to_str().unwrap().into())),
            ("cwd", JsValue::String(cwd.to_str().unwrap().into())),
        ]));
        assert_eq!(read_native["ok"], JsValue::Bool(true), "{read_native:?}");
        assert_eq!(
            read_native["result"]["startupNoticeShown"],
            JsValue::String(date.clone())
        );
        assert_eq!(read_native["result"]["provider"]["plan"], JsValue::String("max".into()));

        let global = r#"{"startupNoticeShown":"2026-10-01","provider":{"plan":"max","strictMcpConfig":true}}"#;
        let project =
            r#"{"startupNoticeShown":null,"provider":{"strictMcpConfig":false,"pathToClaudeCodeExecutable":"\ud800"}}"#;
        let load_request = JsValue::object([
            ("id", JsValue::Number(3.0)),
            ("op", JsValue::String("load".into())),
            ("agentDir", JsValue::String(source_agent.to_str().unwrap().into())),
            ("cwd", JsValue::String(cwd.to_str().unwrap().into())),
            ("global", JsValue::String(global.into())),
            ("project", JsValue::String(project.into())),
        ]);
        let source = oracle.request(&load_request);
        assert_eq!(source["ok"], JsValue::Bool(true), "{source:?}");
        assert_eq!(load_config(&source_agent, &cwd, ".pi"), source["result"].clone());
    }

    #[test]
    fn claude_bridge_notice_preserves_unknown_utf16_and_does_not_destroy_invalid_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude-bridge.json");
        std::fs::write(&path, "{trailing,}").unwrap();
        write_startup_notice(dir.path(), "2026-10-25").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{trailing,}");
        std::fs::write(&path, r#"{"other":"\udfff","provider":{"plan":"max"}}"#).unwrap();
        write_startup_notice(dir.path(), "2026-10-25").unwrap();
        let actual = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            actual,
            "{\n  \"other\": \"\\udfff\",\n  \"provider\": {\n    \"plan\": \"max\"\n  },\n  \"startupNoticeShown\": \"2026-10-25\"\n}\n"
        );
    }
}
