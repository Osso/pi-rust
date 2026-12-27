//! Test prompt URL hooks, commands, names and component rows against fixed fixtures.
use super::extension;
use crate::core::{
    auth_storage::AuthStorage, event_bus::EventBusController, extensions::*, model_registry::ModelRegistry,
    session_control_db::SessionNameWriteResult, session_manager::SessionManager,
};
use crate::modes::interactive::theme::{ColorMode, ColorValue, Theme};
use pi_ai::{
    request::CallbackError,
    types::{AssistantMessage, UserMessage},
};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

const CASES: &str = include_str!("fixtures/cases.json");
const EXPECTED: &str = include_str!("fixtures/expected.json");
const FAKE_GH: &str = r"#!/usr/bin/python3
import json, sys, time
from pathlib import Path
with Path('commands').open('a') as log:
    print(json.dumps(['gh', *sys.argv[1:]]), file=log)
for _ in range(300):
    if Path('release').exists(): break
    time.sleep(0.01)
else: raise RuntimeError('metadata lookup blocked the event hook')
case = json.loads(Path('reply').read_text())
print(case.get('stdout', json.dumps(case.get('reply', {}))))
sys.exit(case.get('code', 0))
";

struct Terminal;
impl ExtensionUiTuiBackend for Terminal {
    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        unreachable!()
    }
    fn request_render(&self) {
        unreachable!()
    }
    fn request_component_render(&self, _: usize) {
        unreachable!()
    }
    fn request_render_force(&self) {
        unreachable!()
    }
    fn stop(&self) -> Result<(), CallbackError> {
        unreachable!()
    }
    fn start(&self) -> Result<(), CallbackError> {
        unreachable!()
    }
    fn terminal_rows(&self) -> usize {
        12
    }
    fn terminal_columns(&self) -> usize {
        24
    }
    fn show_overlay(
        &self,
        _: Box<dyn ExtensionUiComponent>,
        _: Option<ExtensionUiOverlayOptions>,
    ) -> Rc<dyn ExtensionUiOverlayHandle> {
        unreachable!()
    }
}

#[derive(Default)]
struct Ui(Mutex<Vec<Option<Vec<JsString>>>>);
impl ExtensionUiContext for Ui {
    fn set_widget_component(
        &self,
        key: &JsString,
        factory: Option<ExtensionUiComponentFactory>,
        options: Option<&ExtensionWidgetOptions>,
    ) {
        assert_eq!(key, "prompt-url");
        assert!(options.is_none());
        let rows = factory.map(|create| {
            let component = create(factory_context());
            assert!(!component.wants_input());
            let rows = component.render(24);
            component.handle_input(&"q".into());
            component.invalidate();
            assert_eq!(rows, component.render(24));
            rows
        });
        self.0.lock().unwrap().push(rows);
    }
    fn set_widget(
        &self,
        key: &JsString,
        lines: Option<&[JsString]>,
        options: Option<&ExtensionWidgetOptions>,
    ) -> Result<(), CallbackError> {
        assert!(lines.is_none());
        self.set_widget_component(key, None, options);
        Ok(())
    }
}

fn factory_context() -> ExtensionUiFactoryContext {
    let colors = [("accent", "#010203"), ("muted", "#040506"), ("dim", "#070809")]
        .map(|(key, color)| (key.into(), ColorValue::Text(color.into())));
    let theme = Theme::new(&colors, &[], ColorMode::Truecolor, None, None).unwrap();
    ExtensionUiFactoryContext {
        theme: Arc::new(theme).into(),
        tui: ExtensionUiTui::new(Arc::new(Terminal)),
        keybindings: crate::core::keybindings::KeybindingsManager::new(Default::default(), None),
    }
}

#[derive(Default)]
struct Names {
    current: Option<JsString>,
    writes: Vec<JsString>,
}
fn record_names(runtime: &ExtensionRuntime, initial: Option<&str>) -> Arc<Mutex<Names>> {
    let names = Arc::new(Mutex::new(Names {
        current: initial.map(Into::into),
        ..Names::default()
    }));
    let read = names.clone();
    let write = names.clone();
    let mut actions = runtime.actions();
    actions.get_session_name = Arc::new(move || Ok(read.lock().unwrap().current.clone()));
    actions.set_session_name = Arc::new(move |name, revision| {
        assert!(revision.is_none());
        let mut names = write.lock().unwrap();
        names.current = Some(name.clone());
        names.writes.push(name.clone());
        Ok(SessionNameWriteResult {
            name: Some(name.clone()),
            written: true,
            has_stored_value: true,
            revision: None,
        })
    });
    runtime.set_actions(actions);
    names
}

fn seed_session(cwd: &JsString, case: &Value) -> SessionManager {
    let mut session = SessionManager::in_memory(Some(cwd), None).unwrap();
    for entry in case["entries"].as_array().into_iter().flatten() {
        let mut msg = entry["message"].clone();
        match msg["role"].as_str() {
            Some("user") => {
                msg["timestamp"] = json!(1);
                session
                    .append_message(serde_json::from_value::<UserMessage>(msg).unwrap().into())
                    .unwrap();
            }
            Some("assistant") => {
                let mut assistant = AssistantMessage::empty("faux", "faux", "fixture", 1.0);
                assistant.content = serde_json::from_value(msg["content"].clone()).unwrap();
                session.append_message(assistant.into()).unwrap();
            }
            None => {
                session.append_custom_entry(&"not-a-message".into(), None).unwrap();
            }
            _ => unreachable!(),
        }
    }
    session
}

async fn load_fixture(
    cwd: &JsString,
    case: &Value,
    ui: Arc<Ui>,
    runtime: ExtensionRuntime,
) -> (Extension, ExtensionContext) {
    let factory: ExtensionFactory = Arc::new(|pi| Box::pin(std::future::ready(extension(pi))));
    let extension = load_extension_from_factory(
        factory,
        cwd,
        Arc::new(EventBusController::new()),
        runtime.clone(),
        &"<fixture>".into(),
    )
    .await
    .unwrap();
    let models = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
    let mut runner = ExtensionRunner::new(
        vec![extension.clone()],
        runtime,
        cwd,
        Arc::new(Mutex::new(seed_session(cwd, case))),
        Arc::new(models),
        None,
    );
    runner.set_ui_context((case["hasUI"] != false).then_some(ui), ExtensionMode::Tui);
    (extension, runner.create_context())
}

async fn dispatch(extension: &Extension, ctx: ExtensionContext, prompt: Option<&str>) {
    if let Some(prompt) = prompt {
        let event = BeforeAgentStartEvent {
            prompt: prompt.into(),
            images: None,
            source: InputSource::Interactive,
            system_prompt: "fixture".into(),
            system_prompt_options: Default::default(),
        };
        let hook = extension.read().handlers.before_agent_start[0].clone();
        assert!(hook.call(event, ctx).await.unwrap().is_none());
    } else {
        let event = SessionStartEvent {
            reason: SessionStartReason::Startup,
            previous_session_file: None,
        };
        let hook = extension.read().handlers.session_start[0].clone();
        hook.call(event, ctx).await.unwrap();
    }
}

fn write_fixture_files(dir: &Path, case: &Value) {
    fs::write(dir.join("reply"), case.to_string()).unwrap();
    if let Some(draft) = case["draft"].as_str() {
        let home = case["prompt"].as_str().unwrap().contains("~/");
        let base = if home {
            std::env::var_os("HOME").unwrap().into()
        } else {
            dir.to_owned()
        };
        fs::write(base.join("draft.md"), draft).unwrap();
    }
}

async fn replay(case: &Value, expected: &Value, dir: &Path) {
    write_fixture_files(dir, case);
    let ui = Arc::new(Ui::default());
    let runtime = create_extension_runtime();
    let names = record_names(&runtime, case["name"].as_str());
    let (extension, ctx) = load_fixture(&dir.to_str().unwrap().into(), case, ui.clone(), runtime).await;
    dispatch(&extension, ctx.clone(), case["prompt"].as_str()).await;
    if let Some(follow_up) = case["afterPrompt"].as_str() {
        dispatch(&extension, ctx, Some(follow_up)).await;
    }
    if let Some(rename) = case["renameWhilePending"].as_str() {
        names.lock().unwrap().current = Some(rename.into());
    }
    if !expected["commands"].as_array().unwrap().is_empty() {
        assert_eq!(ui.0.lock().unwrap().len(), 1, "initial widget must precede metadata");
    }
    fs::write(dir.join("release"), "").unwrap();
    wait_for_widgets(&ui, expected["widgets"].as_array().unwrap().len()).await;
    let names = names.lock().unwrap();
    let actual = json!({"widgets": *ui.0.lock().unwrap(), "names": names.writes, "finalName": names.current, "commands": read_commands(dir)});
    assert_eq!(&actual, expected, "{}", case["id"]);
}

async fn wait_for_widgets(ui: &Ui, count: usize) {
    tokio::time::timeout(Duration::from_secs(4), async {
        while ui.0.lock().unwrap().len() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("metadata refresh");
}

fn read_commands(dir: &Path) -> Vec<Value> {
    let path = dir.join("commands");
    if !path.exists() {
        return Vec::new();
    }
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect()
}

#[tokio::test]
async fn prompt_url_widget_renders_and_names_from_metadata() {
    if std::env::var_os("PROMPT_URL_FIXTURE").is_none() {
        let dir = tempfile::tempdir().unwrap();
        crate::executable_script::write_executable_script(&dir.path().join("gh"), FAKE_GH);
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["prompt_url_widget_renders_and_names_from_metadata", "--nocapture"])
            .env("PROMPT_URL_FIXTURE", "1")
            .env("HOME", dir.path())
            .env("PATH", dir.path())
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(String::from_utf8_lossy(&run.stdout).contains("1 passed"));
        return;
    }
    let expected: Value = serde_json::from_str(EXPECTED).unwrap();
    for case in serde_json::from_str::<Vec<Value>>(CASES).unwrap() {
        let dir = tempfile::tempdir().unwrap();
        replay(&case, &expected[case["id"].as_str().unwrap()], dir.path()).await;
    }
}
