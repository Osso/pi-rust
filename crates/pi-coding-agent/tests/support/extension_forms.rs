#[path = "extension_fixture_colors.rs"]
mod fixture_colors;
use fixture_colors::fixture_color_values;

use crate::shared_extensions as extensions;
use crate::shared_tool_context as tool_context;
use crate::shared_tui_virtual_terminal as virtual_terminal;
use futures_util::FutureExt;
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::core::keybindings::KeybindingsManager;
use pi_coding_agent::modes::interactive::theme::{ColorMode, Theme};
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_tui::components::editor::EditorFixedCell;
use pi_tui::tui::{FixedCell, TuiRenderer};
use serde_json::Value;
use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};

struct OwnedCell {
    _tui: Rc<TuiRenderer>,
    cell: FixedCell,
}
impl EditorFixedCell for OwnedCell {
    fn place(&self, row: i64, col: i64) {
        self.cell.place(row, col);
    }
    fn update(&self, value: &JsString) -> bool {
        self.cell.update(value)
    }
    fn clear(&self) {
        self.cell.clear();
    }
}
struct Backend(Arc<std::sync::atomic::AtomicUsize>);
impl ExtensionUiTuiBackend for Backend {
    fn request_component_render(&self, _identity: usize) {}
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
        let tui = TuiRenderer::new(virtual_terminal::concrete(80, 24).1);
        let cell = tui.create_fixed_cell();
        Rc::new(OwnedCell { _tui: tui, cell })
    }
    fn request_render(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    fn terminal_rows(&self) -> usize {
        24
    }
    fn terminal_columns(&self) -> usize {
        80
    }

    fn show_overlay(
        &self,
        _: Box<dyn ExtensionUiComponent>,
        _: Option<ExtensionUiOverlayOptions>,
    ) -> Rc<dyn ExtensionUiOverlayHandle> {
        panic!("forms do not create nested overlays")
    }
}
struct Ui {
    theme: Arc<Theme>,
    request: Value,
    renders: Mutex<Vec<JsValue>>,
    render_requests: Arc<std::sync::atomic::AtomicUsize>,
}
impl ExtensionUiContext for Ui {
    fn theme(&self) -> Result<Arc<Theme>, pi_ai::request::CallbackError> {
        Ok(self.theme.clone())
    }
    fn custom<'a>(
        &'a self,
        factory: ExtensionUiCustomFactory,
        _: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<JsValue>, pi_js_compat::callback_error::CallbackError>> {
        let result = Rc::new(std::cell::RefCell::new(None));
        let captured = result.clone();
        let component = factory(
            ExtensionUiFactoryContext {
                tui: ExtensionUiTui::new(Arc::new(Backend(self.render_requests.clone()))),
                theme: self.theme.clone().into(),
                keybindings: KeybindingsManager::new(Vec::new(), None),
            },
            ExtensionUiDone::new(Rc::new(move |value| *captured.borrow_mut() = Some(value))),
        )
        .expect("custom component fixture factory")
        .now_or_never()
        .expect("fixture factory must resolve immediately")
        .expect("custom component fixture factory");
        let record = || {
            pi_js_compat::js_json!(
                self.request["widths"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|w| component.render(w.as_u64().unwrap() as usize))
                    .collect::<Vec<_>>()
            )
        };
        self.renders.lock().unwrap().push(record());
        for step in self.request["steps"].as_array().into_iter().flatten() {
            if result.borrow().is_some() {
                break;
            }
            if step["invalidate"] == true {
                component.invalidate();
            }
            if let Some(input) = step["input"].as_str() {
                component.handle_input(&JsString::from(input));
            }
            if let Some(units) = step["inputUnits"].as_array() {
                let units = units.iter().map(|u| u.as_u64().unwrap() as u16).collect::<Vec<_>>();
                component.handle_input(&JsString::from_utf16(units));
            }
            self.renders.lock().unwrap().push(record());
        }
        let value = result.borrow().clone().flatten();
        component.dispose();
        Box::pin(async move { Ok(value) })
    }
}
pub(crate) async fn run_form(
    name: &str,
    register: fn(&ExtensionApi) -> Result<(), HandlerError>,
    mut request: Value,
) -> JsValue {
    let colors = fixture_color_values(&mut request);
    let theme = Arc::new(Theme::new(&colors, &colors, ColorMode::Truecolor, None, None).unwrap());
    let extension = load_form_extension(name, register).await;
    let tool = extension.read().tools.get(name).unwrap().definition.clone();
    let ui = Arc::new(Ui {
        theme: theme.clone(),
        request: request.clone(),
        renders: Mutex::new(Vec::new()),
        render_requests: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    });
    let (_runner, context) =
        tool_context::TestContextBuilder::new("/fixture", tool_context::in_memory_session("/fixture", name))
            .mode(ExtensionMode::Tui)
            .ui(ui.clone())
            .build()
            .await;
    let result = (tool.execute)(
        "fixture".into(),
        JsValue::from(request["params"].clone()),
        None,
        None,
        Some(context),
    )
    .await
    .unwrap();
    let render_context = ToolRenderContext {
        args: JsValue::from(request["params"].clone()),
        tool_call_id: "fixture".into(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state: ToolRenderState::new(),
        cwd: "/fixture".into(),
        execution_started: true,
        args_complete: true,
        is_partial: false,
        expanded: false,
        show_images: false,
        is_error: false,
    };
    let call = tool.render_call.as_ref().unwrap()(&render_context.args, &theme, &render_context).unwrap();
    let result_component = tool.render_result.as_ref().unwrap()(
        &result,
        &ToolRenderResultOptions {
            expanded: false,
            is_partial: false,
        },
        &theme,
        &render_context,
    )
    .unwrap();
    let render_call = call.borrow_mut().render(100);
    let render_result = result_component.borrow_mut().render(100);
    pi_js_compat::js_json!({"result":result,"renders":*ui.renders.lock().unwrap(),"renderCall":render_call,"renderResult":render_result})
}

async fn load_form_extension(name: &str, register: fn(&ExtensionApi) -> Result<(), HandlerError>) -> Extension {
    let runtime = create_extension_runtime();
    load_extension_from_factory(
        Arc::new(move |api| {
            let result = register(api);
            Box::pin(async move { result })
        }),
        &JsString::from("/fixture"),
        extensions::event_bus(),
        runtime,
        &JsString::from(name),
    )
    .await
    .unwrap()
}
