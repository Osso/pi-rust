//! Behavioral tests for `core/package-manager.ts`.

use crate::shared_executable_script as executable_script;

use pi_js_compat::js_json::JsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pi_coding_agent::core::package_manager::{
    DefaultPackageManager, PackageFilter, PackageSettingsSnapshot, PackageSettingsStore, PackageSource, ParsedSource,
    SettingsManagerStore, SourceScope,
};
use serde_json::json;
use tempfile::TempDir;

#[derive(Default)]
struct FakeSettings {
    global: Mutex<PackageSettingsSnapshot>,
    project: Mutex<PackageSettingsSnapshot>,
    trusted: AtomicBool,
    npm_command: Mutex<Option<Vec<JsString>>>,
}

impl FakeSettings {
    fn new(global: PackageSettingsSnapshot, project: PackageSettingsSnapshot, trusted: bool) -> Self {
        Self {
            global: Mutex::new(global),
            project: Mutex::new(project),
            trusted: AtomicBool::new(trusted),
            npm_command: Mutex::new(None),
        }
    }

    fn with_npm_command(self, command: Vec<JsString>) -> Self {
        *self.npm_command.lock().unwrap() = Some(command);
        self
    }
}

impl PackageSettingsStore for FakeSettings {
    fn global_settings(&self) -> PackageSettingsSnapshot {
        self.global.lock().unwrap().clone()
    }

    fn project_settings(&self) -> PackageSettingsSnapshot {
        self.project.lock().unwrap().clone()
    }

    fn set_packages(&self, packages: Vec<PackageSource>) {
        self.global.lock().unwrap().packages = packages;
    }

    fn set_project_packages(&self, packages: Vec<PackageSource>) {
        self.project.lock().unwrap().packages = packages;
    }

    fn is_project_trusted(&self) -> bool {
        self.trusted.load(Ordering::SeqCst)
    }

    fn get_npm_command(&self) -> Option<Vec<JsString>> {
        self.npm_command.lock().unwrap().clone()
    }
}

fn snapshot(packages: Vec<PackageSource>) -> PackageSettingsSnapshot {
    PackageSettingsSnapshot {
        packages,
        ..PackageSettingsSnapshot::default()
    }
}

struct Fixture {
    temp: TempDir,
    agent_dir: PathBuf,
    cwd: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let agent_dir = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&agent_dir).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        Self { temp, agent_dir, cwd }
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.cwd.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn write_agent(&self, relative: &str, contents: &str) {
        let path = self.agent_dir.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn manager(&self, settings: FakeSettings) -> DefaultPackageManager {
        DefaultPackageManager::new(
            &JsString::from(self.cwd.to_str().unwrap()),
            &JsString::from(self.agent_dir.to_str().unwrap()),
            Arc::new(settings),
        )
        .unwrap()
    }

    fn manager_with(&self, settings: Arc<dyn PackageSettingsStore>) -> DefaultPackageManager {
        DefaultPackageManager::new(
            &JsString::from(self.cwd.to_str().unwrap()),
            &JsString::from(self.agent_dir.to_str().unwrap()),
            settings,
        )
        .unwrap()
    }

    fn path(&self, relative: &str) -> String {
        self.cwd.join(relative).to_string_lossy().into_owned()
    }

    fn agent_path(&self, relative: &str) -> String {
        self.agent_dir.join(relative).to_string_lossy().into_owned()
    }
}

fn ends_with(path: &JsString, suffix: &str) -> bool {
    path.replace('\\', "/").ends_with(suffix)
}

fn enabled_paths(resources: &[pi_coding_agent::core::package_manager::ResolvedResource]) -> Vec<JsString> {
    resources
        .iter()
        .filter(|resource| resource.enabled)
        .map(|resource| resource.path.clone())
        .collect()
}

fn write_fake_npm(dir: &Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    fs::create_dir_all(dir).unwrap();
    executable_script::write_executable_script(&path, body);
    path.to_string_lossy().into_owned()
}

fn futures_block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

#[path = "package_manager/part_1.rs"]
mod part_1;

#[path = "package_manager/part_2.rs"]
mod part_2;
