//! Batch A's real-runtime transcript fixture. No provider calls or live session files.
use pi_js_compat::js_json::JsString;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::core::footer_data_provider::FooterDataProvider;
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, Theme};
use serde_json::{Map, Value, json};

#[path = "footer_thread.rs"]
mod footer_thread;
use crate::extension_support as fixture;

pub type Trace = Arc<Mutex<Vec<Value>>>;

struct CaptureUi {
    trace: Trace,
    theme: Arc<Theme>,
    footer_data: FooterDataProvider,
    footer: footer_thread::FooterThread,
}
struct Terminal(Trace);
impl ExtensionUiTuiBackend for Terminal {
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

    fn create_fixed_cell(&self) -> std::rc::Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        panic!("this component fixture must not construct an editor")
    }
    fn request_render(&self) {
        self.0.lock().unwrap().push(json!(["requestRender"]));
    }
    fn terminal_rows(&self) -> usize {
        40
    }
    fn terminal_columns(&self) -> usize {
        80
    }
}
impl ExtensionUiContext for CaptureUi {
    fn set_footer(&self, factory: Option<ExtensionUiFooterFactory>) {
        self.trace.lock().unwrap().push(json!(["setFooter", factory.is_some()]));
        self.footer.mount(factory.map(|factory| {
            (
                factory,
                ExtensionUiFooterContext {
                    tui: ExtensionUiTui::new(Arc::new(Terminal(self.trace.clone()))),
                    theme: self.theme.clone().into(),
                    footer_data: self.footer_data.clone(),
                },
            )
        }));
    }
    fn notify(
        &self,
        message: &JsString,
        level: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.trace.lock().unwrap().push(json!(["notify", message, level]));
        Ok(())
    }
}

pub async fn run(factory: impl FnOnce(Trace) -> ExtensionFactory, request: &Value) -> Value {
    let trace: Trace = Arc::default();
    let runtime = fixture::runtime();
    let extension = load_extension_from_factory(
        factory(trace.clone()),
        &JsString::from("/fixture"),
        fixture::event_bus(),
        runtime.clone(),
        &JsString::from("<example:custom-footer>"),
    )
    .await
    .unwrap();
    let (manager, _session_dir) = fixture::open_fixture_session("/fixture", request.get("savedMessages"));
    let model_registry = ModelRegistry::in_memory(AuthStorage::in_memory(Map::new())).unwrap();
    let mut runner = ExtensionRunner::new(
        vec![extension],
        runtime,
        "/fixture",
        manager,
        Arc::new(model_registry),
        None,
    );
    fixture::bind(&mut runner);
    let footer_root = tempfile::tempdir().unwrap();
    let footer_data = FooterDataProvider::new(JsString::from(footer_root.path().to_str().unwrap()));
    let ui = Arc::new(CaptureUi {
        trace: trace.clone(),
        theme: fixture_theme(),
        footer_data: footer_data.clone(),
        footer: footer_thread::FooterThread::default(),
    });
    runner.set_ui_context(Some(ui.clone()), ExtensionMode::Tui);
    for step in request["steps"].as_array().unwrap() {
        match step["op"].as_str().unwrap() {
            "command" => {
                let command = runner.get_command(step["name"].as_str().unwrap()).unwrap();
                (command.handler)(JsString::default(), runner.create_command_context())
                    .await
                    .unwrap();
            }
            "footer" => {
                let lines = ui.footer.render(step["width"].as_u64().unwrap() as usize);
                trace.lock().unwrap().push(json!(["footer", lines]));
            }
            other => panic!("unexpected footer fixture step {other}"),
        }
    }
    footer_data.dispose();
    json!({"trace":trace.lock().unwrap().clone()})
}

fn fixture_theme() -> Arc<Theme> {
    let colors = [
        ("dim", "#5a5b5c"),
        ("accent", "#50b4e6"),
        ("success", "#22cc66"),
        ("toolTitle", "#d4d4d4"),
        ("text", "#eeeeee"),
        ("muted", "#808080"),
        ("error", "#cc2222"),
        ("warning", "#ccaa22"),
    ];
    Arc::new(
        Theme::new(
            &colors
                .into_iter()
                .map(|(role, color)| (role.into(), ColorValue::Text(color.into())))
                .collect::<Vec<_>>(),
            &[("customMessageBg".into(), ColorValue::Text("#101820".into()))],
            ColorMode::Truecolor,
            None,
            None,
        )
        .unwrap(),
    )
}

pub fn factory(register: fn(&ExtensionApi) -> Result<(), HandlerError>) -> impl FnOnce(Trace) -> ExtensionFactory {
    move |_trace| {
        Arc::new(move |api| {
            let result = register(api);
            Box::pin(async move { result })
        })
    }
}
