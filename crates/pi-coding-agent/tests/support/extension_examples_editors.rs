use crate::shared_extensions as extensions;
use crate::shared_tui_virtual_terminal as virtual_terminal;
use pi_js_compat::js_json::JsString;

use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::core::keybindings::KeybindingsManager;
use pi_coding_agent::core::model_registry::ModelRegistry;
#[path = "extension_fixture_colors.rs"]
mod fixture_colors;
use fixture_colors::fixture_color_values;

use pi_coding_agent::modes::interactive::theme::{ColorMode, Theme};
use pi_tui::components::editor::{EditorFixedCell, EditorTheme};
use pi_tui::tui::TuiRenderer;
use serde_json::{Map, Value, json};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

thread_local! {
    static TUI: Rc<TuiRenderer> = TuiRenderer::new(virtual_terminal::concrete(80, 24).1);
    static RENDER_REQUESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
struct Backend;
impl ExtensionUiTuiBackend for Backend {
    fn request_component_render(&self, _identity: usize) {}
    fn show_overlay(
        &self,
        _component: Box<dyn pi_coding_agent::core::extensions::ExtensionUiComponent>,
        _options: Option<pi_coding_agent::core::extensions::ExtensionUiOverlayOptions>,
    ) -> Rc<dyn pi_coding_agent::core::extensions::ExtensionUiOverlayHandle> {
        panic!("this fixture does not mount nested overlays")
    }

    fn request_render_force(&self) {
        panic!("fixture does not force redraw")
    }
    fn stop(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        panic!("fixture does not release terminal")
    }
    fn start(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        panic!("fixture does not acquire terminal")
    }

    fn create_fixed_cell(&self) -> Rc<dyn EditorFixedCell> {
        TUI.with(|tui| Rc::new(tui.create_fixed_cell()))
    }
    fn request_render(&self) {
        RENDER_REQUESTS.with(|count| count.set(count.get() + 1));
        TUI.with(|tui| pi_tui::tui::TuiExt::request_render(tui.as_ref(), false));
    }
    fn terminal_rows(&self) -> usize {
        24
    }
    fn terminal_columns(&self) -> usize {
        80
    }
}
fn tui() -> ExtensionUiTui {
    ExtensionUiTui::new(Arc::new(Backend))
}
struct Ui {
    theme: Arc<Theme>,
    editor: Mutex<Option<ExtensionEditorFactory>>,
}

fn snapshot(component: &mut dyn pi_tui::EditorComponent, widths: &[Value]) -> Value {
    let text = component.get_text().unwrap();
    let focused = component.as_focusable_mut().map(|f| f.focused());
    json!({"text":text,"focused":focused,"lines": widths.iter().map(|w| component.render(w.as_u64().unwrap() as usize)).collect::<Vec<_>>()})
}
impl ExtensionUiContext for Ui {
    fn theme(&self) -> Result<Arc<Theme>, pi_ai::request::CallbackError> {
        Ok(self.theme.clone())
    }
    fn set_editor_component(&self, factory: Option<ExtensionEditorFactory>) {
        *self.editor.lock().unwrap() = factory;
    }
}

pub async fn native(name: &str, factory: ExtensionFactory, mut request: Value) -> Value {
    tokio::time::pause();
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().to_str().unwrap();
    let colors = fixture_color_values(&mut request);
    let theme = Arc::new(Theme::new(&colors, &colors, ColorMode::Truecolor, None, None).unwrap());
    pi_coding_agent::modes::interactive::theme::set_theme_instance(theme.clone());
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        factory,
        &JsString::from(cwd),
        extensions::event_bus(),
        runtime.clone(),
        &JsString::from(name),
    )
    .await
    .unwrap();
    let model_registry = ModelRegistry::in_memory(AuthStorage::in_memory(Map::new())).unwrap();
    let mut runner = extensions::runner_for(vec![extension], cwd, runtime, Arc::new(model_registry));
    runner
        .bind_core(extensions::actions(), extensions::context_actions(), None)
        .unwrap();
    let errors = Arc::new(Mutex::new(Vec::new()));
    let captured = errors.clone();
    let _errors = runner.on_error(Arc::new(move |error| {
        captured.lock().unwrap().push(error.error.clone())
    }));
    let ui = Arc::new(Ui {
        theme,
        editor: Mutex::new(None),
    });
    runner.set_ui_context(Some(ui.clone()), ExtensionMode::Tui);
    runner
        .emit(&mut ExtensionEvent::SessionStart(SessionStartEvent {
            reason: SessionStartReason::Startup,
            previous_session_file: None,
        }))
        .await;
    let factory = ui.editor.lock().unwrap().clone().expect("registered editor");
    let editor = factory(tui(), EditorTheme::plain(), KeybindingsManager::new(Vec::new(), None));
    editor.borrow_mut().as_focusable_mut().unwrap().set_focused(true);
    let widths = request["widths"].as_array().unwrap();
    let mut renders = vec![snapshot(&mut *editor.borrow_mut(), widths)];
    for step in request["steps"].as_array().unwrap() {
        let input = editor
            .borrow_mut()
            .handle_input_deferred(&JsString::from(step["input"].as_str().unwrap()));
        input.run(|resume| resume(&mut *editor.borrow_mut()));
        tokio::task::yield_now().await;
        renders.push(snapshot(&mut *editor.borrow_mut(), widths));
    }
    assert!(errors.lock().unwrap().is_empty(), "{:?}", errors.lock().unwrap());
    json!({"renders":renders})
}
