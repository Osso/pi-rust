use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use pi_coding_agent::core::resource_loader::{
    first_party_extension_name, inline_extension_name, load_rules_from_dir, resolve_prompt_input,
};
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use tempfile::TempDir;

use pi_coding_agent::core::event_bus::{EventBus, create_event_bus};
use pi_coding_agent::core::extensions::loader::{ExtensionFactory, ExtensionRegistry};
use pi_coding_agent::core::extensions::types::{ExtensionApi, FlagType, FlagValue, ToolDefinition};
use pi_coding_agent::core::resource_loader::{
    DefaultResourceLoader, DefaultResourceLoaderOptions, ExtendedResourcePath, InlineExtension, ResourceExtensionPaths,
    ResourceLoader, load_project_context_files,
};
use pi_coding_agent::core::rules_scope::RulesScope;
use pi_coding_agent::core::sdk::main_session_rules_scope;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::{Settings, SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::package_manager_cli::ProjectTrustExtensionsLoader;
use serde_json::json;

fn run_resource_loader_startup(project: &Path, agent_dir: &Path, home: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_pi"))
        .args([
            "-p",
            "hi",
            "--provider",
            "startup-fixture-missing",
            "--model",
            "missing",
        ])
        .current_dir(project)
        .env("HOME", home)
        .env("PI_CODING_AGENT_DIR", agent_dir)
        .env("PI_CODING_AGENT_STATE_DIR", home.join("state"))
        .env("PI_OFFLINE", "1")
        .env("NO_COLOR", "1")
        .output()
        .expect("pi starts up")
}

fn settings(cwd: &Path, agent_dir: &Path, trusted: bool) -> Arc<Mutex<SettingsManager>> {
    Arc::new(Mutex::new(
        SettingsManager::create(
            &JsString::from(cwd.to_str().unwrap()),
            Some(&JsString::from(agent_dir.to_str().unwrap())),
            SettingsManagerCreateOptions {
                project_trusted: Some(trusted),
            },
        )
        .unwrap(),
    ))
}

fn loader(cwd: &Path, agent_dir: &Path, trusted: bool) -> DefaultResourceLoader {
    DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: cwd.to_string_lossy().into_owned().into(),
        agent_dir: agent_dir.to_string_lossy().into_owned().into(),
        settings_manager: Some(settings(cwd, agent_dir, trusted)),
        ..Default::default()
    })
    .unwrap()
}

fn write_skill(dir: &Path, name: &str, description: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\nSkill content."),
    )
    .unwrap();
}

fn theme_json(name: &str) -> String {
    let path = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory"))
        .join("theme/dark.json");
    let mut value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    value["name"] = json!(name);
    serde_json::to_string_pretty(&value).unwrap()
}

fn tool_definition(name: &str, description: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        label: name.into(),
        description: description.into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: json!({"type": "object"}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(|_id, _params, _signal, _on_update, _ctx| {
            Box::pin(async {
                Ok(pi_agent_core::AgentToolResult {
                    content: Vec::new(),
                    details: None,
                    is_error: None,
                    terminate: None,
                })
            })
        }),
        render_call: None,
        render_result: None,
    }
}

fn factory(register: impl Fn(&ExtensionApi) + Send + Sync + 'static) -> ExtensionFactory {
    Arc::new(move |api: &ExtensionApi| {
        register(api);
        Box::pin(async { Ok(()) })
    })
}

#[path = "resource_loader/part_1.rs"]
mod part_1;

#[path = "resource_loader/part_2.rs"]
mod part_2;

#[path = "resource_loader/part_3.rs"]
mod part_3;

#[path = "resource_loader/command_name_collisions.rs"]
mod command_name_collisions;
