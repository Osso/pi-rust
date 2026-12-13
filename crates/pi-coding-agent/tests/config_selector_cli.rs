//! `cli/config-selector.ts` TUI wiring, driven through a fake terminal.
//!
//! `init_theme` loads built-in themes from the package directory, so the TUI
//! runs in a child process with `PI_PACKAGE_DIR` pointed at the crate (edition
//! 2024 forbids a safe `std::env::set_var` in-process).

#[path = "support/env_probe.rs"]
mod env_probe;

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;

use pi_coding_agent::cli::config_selector::{ConfigSelectorOptions, SelectConfigOutcome, select_config};
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_tui::stdin_buffer::{StdinBuffer, StdinBufferEvent};
use pi_tui::terminal::{Terminal, TerminalEvent};
use serde_json::json;

const PROBE_KEY_ENV: &str = "PI_CONFIG_SELECTOR_KEY";
const PROBE_ADAPTER_ENV: &str = "PI_CONFIG_SELECTOR_ADAPTER";
const PROBE_AGENT_DIR_ENV: &str = "PI_CONFIG_SELECTOR_AGENT_DIR";
const PROBE_OUT_ENV: &str = "PI_CONFIG_SELECTOR_OUT";
const PROBE_RESOURCE_ENV: &str = "PI_CONFIG_SELECTOR_RESOURCE";

struct ScriptedTerminal {
    reads: Mutex<Vec<String>>,
    writes: Mutex<Vec<String>>,
}

impl ScriptedTerminal {
    fn new(reads: Vec<String>) -> Self {
        Self {
            reads: Mutex::new(reads),
            writes: Mutex::new(Vec::new()),
        }
    }
}

impl Terminal for ScriptedTerminal {
    fn start(&mut self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        Ok(())
    }

    fn stop(&mut self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        Ok(())
    }

    fn drain_input(&mut self, _max_ms: u64, _idle_ms: u64) {}

    fn write(&mut self, data: &JsString) {
        self.writes
            .lock()
            .unwrap()
            .push(pi_js_compat::js_json::encode_node_utf8(data));
    }

    fn columns(&self) -> usize {
        80
    }

    fn rows(&self) -> usize {
        24
    }

    fn kitty_protocol_active(&self) -> bool {
        false
    }

    fn move_by(&mut self, _lines: isize) {}

    fn hide_cursor(&mut self) {}

    fn show_cursor(&mut self) {}

    fn clear_line(&mut self) {}

    fn clear_from_cursor(&mut self) {}

    fn clear_screen(&mut self) {}

    fn set_title(&mut self, _title: &JsString) {}

    fn set_progress(&mut self, _active: bool) {}

    fn poll_events(&mut self) -> Vec<TerminalEvent> {
        let mut reads = self.reads.lock().unwrap();
        if reads.is_empty() {
            return Vec::new();
        }
        let read = reads.remove(0);
        let mut buffer = StdinBuffer::new();
        let mut events = buffer.process_bytes(read.as_bytes());
        if let Some(deadline) = buffer.next_deadline() {
            events.extend(buffer.poll(deadline));
        }
        events
            .into_iter()
            .map(|event| match event {
                StdinBufferEvent::Data(sequence) => TerminalEvent::Input(sequence),
                StdinBufferEvent::Paste(_) => panic!("expected key input"),
            })
            .collect()
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pi-config-selector-{name}-{}-{unique}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn in_memory_settings() -> Rc<RefCell<SettingsManager>> {
    Rc::new(RefCell::new(SettingsManager::in_memory(
        serde_json::Map::new()
            .into_iter()
            .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
            .collect::<pi_js_compat::js_json::JsObject>(),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )))
}

fn run_selector(key: &str, agent_dir: &std::path::Path) -> (SelectConfigOutcome, bool, bool) {
    let terminal = Rc::new(RefCell::new(ScriptedTerminal::new(vec![key.to_owned()])));
    let outcome = select_config(
        ConfigSelectorOptions {
            resolved_paths: Default::default(),
            settings_manager: in_memory_settings(),
            cwd: JsString::from("/work"),
            agent_dir: JsString::from(agent_dir.display().to_string()),
        },
        terminal,
    )
    .expect("selector starts");
    let keybindings = pi_tui::get_keybindings();
    let custom_up = keybindings
        .get_keys("tui.select.up")
        .contains(&JsString::from("ctrl+p"));
    let custom_down = keybindings
        .get_keys("tui.select.down")
        .contains(&JsString::from("ctrl+n"));
    (outcome, custom_up, custom_down)
}

fn run_probe(key: &str, rebind_cancel: bool) -> SelectConfigOutcome {
    let agent_dir = temp_dir("agent");
    if rebind_cancel {
        fs::write(
            agent_dir.join("keybindings.json"),
            r#"{"tui.select.cancel":["escape"]}"#,
        )
        .unwrap();
    }
    let value = run_probe_with_agent_dir(key, &agent_dir);
    fs::remove_dir_all(&agent_dir).unwrap();
    match value["outcome"].as_str().unwrap() {
        "closed" => SelectConfigOutcome::Closed,
        "exit" => SelectConfigOutcome::Exit,
        other => panic!("unexpected outcome {other}"),
    }
}

fn run_probe_with_agent_dir(key: &str, agent_dir: &std::path::Path) -> serde_json::Value {
    let dir = temp_dir("probe");
    let out = dir.join("outcome.json");
    let env_pairs = [
        (PROBE_KEY_ENV, key.into()),
        (PROBE_AGENT_DIR_ENV, agent_dir.as_os_str().to_owned()),
        (PROBE_OUT_ENV, out.as_os_str().to_owned()),
        (
            "PI_PACKAGE_DIR",
            std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory"),
        ),
    ];
    let output = env_probe::run_probe("config_selector_probe_child", &env_pairs);
    assert!(
        output.status.success(),
        "probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value = serde_json::from_str(&fs::read_to_string(&out).expect("probe outcome")).unwrap();
    fs::remove_dir_all(dir).unwrap();
    value
}

fn run_adapter_probe(key: &str) -> String {
    run_adapter_probe_with(&[key], false)["outcome"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn run_adapter_probe_with(reads: &[&str], with_resource: bool) -> serde_json::Value {
    let dir = temp_dir("adapter-probe");
    let out = dir.join("outcome.json");
    let mut env_pairs = vec![
        (PROBE_KEY_ENV, serde_json::to_string(reads).unwrap().into()),
        (PROBE_ADAPTER_ENV, "1".into()),
        (PROBE_OUT_ENV, out.as_os_str().to_owned()),
        (
            "PI_PACKAGE_DIR",
            std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory"),
        ),
    ];
    if with_resource {
        env_pairs.push((PROBE_RESOURCE_ENV, "1".into()));
    }
    let output = env_probe::run_probe("config_selector_probe_child", &env_pairs);
    assert!(
        output.status.success(),
        "adapter probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_str(&fs::read_to_string(&out).expect("adapter outcome")).unwrap();
    fs::remove_dir_all(dir).unwrap();
    value
}

#[test]
#[ignore = "child probe entry point"]
fn config_selector_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    let key = std::env::var(PROBE_KEY_ENV).expect("probe key");
    let out = std::env::var(PROBE_OUT_ENV).expect("probe out path");
    if std::env::var(PROBE_ADAPTER_ENV).is_ok() {
        let dir = temp_dir("adapter");
        let reads = serde_json::from_str(&key).expect("scripted terminal reads");
        let terminal = Rc::new(RefCell::new(ScriptedTerminal::new(reads)));
        let skill = dir.join("agent/skills/demo/SKILL.md");
        let resolved_paths = if std::env::var(PROBE_RESOURCE_ENV).is_ok() {
            use pi_coding_agent::core::package_manager::{
                MetadataOrigin, PathMetadata, ResolvedPaths, ResolvedResource, SourceScope,
            };
            ResolvedPaths {
                skills: vec![ResolvedResource {
                    path: skill.display().to_string().into(),
                    enabled: true,
                    metadata: PathMetadata {
                        source: "auto".into(),
                        scope: SourceScope::User,
                        origin: MetadataOrigin::TopLevel,
                        base_dir: None,
                    },
                }],
                ..Default::default()
            }
        } else {
            Default::default()
        };
        let selector = pi_coding_agent::cli::config_selector::TuiConfigSelector { terminal };
        let request = pi_coding_agent::package_manager_cli::SelectConfigRequest {
            resolved_paths,
            settings: std::sync::Arc::new(pi_coding_agent::core::package_manager::SettingsManagerStore::new(
                pi_coding_agent::core::settings_manager::SettingsManager::in_memory(
                    serde_json::Map::new()
                        .into_iter()
                        .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                        .collect::<pi_js_compat::js_json::JsObject>(),
                    SettingsManagerCreateOptions {
                        project_trusted: Some(false),
                    },
                ),
            )),
            cwd: JsString::from(dir.join("project").display().to_string()),
            agent_dir: JsString::from(dir.join("agent").display().to_string()),
        };
        let outcome = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(pi_coding_agent::package_manager_cli::ConfigSelector::select(
                &selector, request,
            ));
        let settings = match fs::read_to_string(dir.join("agent/settings.json")) {
            Ok(settings) => Some(settings),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("read settings: {error}"),
        };
        let value = json!({
            "outcome": if outcome.is_ok() { "adapter-ok" } else { "adapter-error" },
            "settings": settings,
        });
        fs::write(out, serde_json::to_string(&value).unwrap()).unwrap();
        fs::remove_dir_all(dir).unwrap();
        return;
    }
    let agent_dir = PathBuf::from(std::env::var(PROBE_AGENT_DIR_ENV).expect("probe agent dir"));
    let (outcome, custom_up, custom_down) = run_selector(&key, &agent_dir);
    let value = json!({
        "outcome": match outcome {
            SelectConfigOutcome::Closed => "closed",
            SelectConfigOutcome::Exit => "exit",
        },
        "customUp": custom_up,
        "customDown": custom_down,
    });
    fs::write(out, serde_json::to_string(&value).unwrap()).unwrap();
}

#[test]
fn escape_closes_the_selector() {
    assert_eq!(run_probe("\u{1b}", false), SelectConfigOutcome::Closed);
}

#[test]
fn ctrl_c_closes_through_the_default_cancel_binding() {
    // `tui.select.cancel` defaults to `["escape", "ctrl+c"]`, so ctrl+c takes
    // the onCancel branch before the explicit ctrl+c check.
    assert_eq!(run_probe("\u{3}", false), SelectConfigOutcome::Closed);
}

#[test]
fn loads_user_keybindings_from_agent_dir() {
    let agent_dir = temp_dir("user-keybindings");
    fs::write(
        agent_dir.join("keybindings.json"),
        r#"{"tui.select.up":["up","ctrl+p"],"tui.select.down":["down","ctrl+n"]}"#,
    )
    .unwrap();

    let result = run_probe_with_agent_dir("\u{1b}", &agent_dir);
    assert_eq!(result["outcome"], "closed");
    assert_eq!(result["customUp"], true);
    assert_eq!(result["customDown"], true);
    fs::remove_dir_all(agent_dir).unwrap();
}

#[test]
fn ctrl_c_exits_when_the_cancel_binding_excludes_it() {
    assert_eq!(run_probe("\u{3}", true), SelectConfigOutcome::Exit);
}

#[test]
fn package_command_adapter_returns_ok_after_the_tui_closes() {
    assert_eq!(run_adapter_probe("\u{1b}"), "adapter-ok");
}

/// Frozen settings writes are queued and run after the key event, so `pi config` persists a
/// toggle without any explicit save step.
#[test]
fn package_command_adapter_persists_a_resource_toggle() {
    let value = run_adapter_probe_with(&[" ", "\u{1b}"], true);
    assert_eq!(value["outcome"], "adapter-ok");
    let settings: serde_json::Value =
        serde_json::from_str(value["settings"].as_str().expect("settings.json written")).unwrap();
    assert_eq!(settings["skills"], json!(["-skills/demo/SKILL.md"]), "{settings}");
}

#[test]
fn batched_keys_after_config_close_do_not_persist_a_toggle() {
    let value = run_adapter_probe_with(&["\x03 "], true);
    assert_eq!(value["outcome"], "adapter-ok");
    assert_eq!(
        value["settings"],
        serde_json::Value::Null,
        "settings must remain unchanged"
    );
}
