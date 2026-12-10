use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use pi_coding_agent::core::permissions::presets::{ApprovalPresetName, SandboxProfileName};
use pi_coding_agent::core::settings_manager::{
    DefaultProjectTrust, DoubleEscapeAction, FileSettingsStorage, Settings, SettingsManager,
    SettingsManagerCreateOptions, SettingsScope, SettingsStorage, TreeFilterMode,
};
use serde_json::{Value, json};
use tempfile::TempDir;

struct Workspace {
    _temp: TempDir,
    agent_dir: PathBuf,
    project_dir: PathBuf,
}

impl Workspace {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let agent_dir = temp.path().join("agent");
        let project_dir = temp.path().join("project");
        fs::create_dir_all(&agent_dir).unwrap();
        fs::create_dir_all(project_dir.join(".pi")).unwrap();
        Self {
            _temp: temp,
            agent_dir,
            project_dir,
        }
    }

    fn manager(&self) -> SettingsManager {
        SettingsManager::create(
            &JsString::from(self.project_dir.to_string_lossy().as_ref()),
            Some(&JsString::from(self.agent_dir.to_string_lossy().as_ref())),
            SettingsManagerCreateOptions::default(),
        )
        .unwrap()
    }

    fn untrusted(&self) -> SettingsManager {
        SettingsManager::create(
            &JsString::from(self.project_dir.to_string_lossy().as_ref()),
            Some(&JsString::from(self.agent_dir.to_string_lossy().as_ref())),
            SettingsManagerCreateOptions {
                project_trusted: Some(false),
            },
        )
        .unwrap()
    }

    fn write_global(&self, content: &str) {
        fs::write(self.agent_dir.join("settings.json"), content).unwrap();
    }

    fn write_project(&self, content: &str) {
        fs::write(self.project_dir.join(".pi").join("settings.json"), content).unwrap();
    }

    fn global(&self) -> Value {
        read_json(&self.agent_dir.join("settings.json"))
    }

    fn project(&self) -> Value {
        read_json(&self.project_dir.join(".pi").join("settings.json"))
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn settings(value: Value) -> Settings {
    JsValue::from(value).as_object().unwrap().clone()
}

#[path = "settings_manager/part_1.rs"]
mod part_1;

#[path = "settings_manager/part_2.rs"]
mod part_2;
