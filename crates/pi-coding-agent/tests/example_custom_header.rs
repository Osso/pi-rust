//! Composition proof: opt-in example loaded through the real native extension API.
#[path = "../examples/extensions/custom_header.rs"]
mod custom_header;
use crate::shared_extensions as extensions;

use pi_js_compat::js_json::JsString;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use pi_coding_agent::core::extensions::loader::{ExtensionFactory, ExtensionRegistry, load_extension_from_factory};
use pi_coding_agent::core::extensions::types::{
    ExtensionMode, ExtensionUiContext, ExtensionUiFactoryContext, ExtensionUiHeaderFactory, ExtensionUiTui,
    ExtensionUiTuiBackend, NotifyType, SessionStartEvent, SessionStartReason,
};
use pi_coding_agent::core::keybindings::KeybindingsManager;
use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, Theme};
use serde_json::{Value, json};

const WIDTHS: [usize; 5] = [0, 1, 16, 80, 200];

struct Terminal;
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
        panic!("static header must not request rendering");
    }
    fn terminal_rows(&self) -> usize {
        40
    }
    fn terminal_columns(&self) -> usize {
        80
    }
}

struct CaptureUi {
    theme: Arc<Theme>,
    calls: Mutex<Vec<Value>>,
}
impl ExtensionUiContext for CaptureUi {
    fn set_header(&self, factory: Option<ExtensionUiHeaderFactory>) -> Result<(), pi_ai::request::CallbackError> {
        let mut calls = self.calls.lock().unwrap();
        calls.push(json!([if factory.is_some() { "setHeader" } else { "clearHeader" }]));
        let Some(factory) = factory else {
            return Ok(());
        };
        let component = factory(ExtensionUiFactoryContext {
            tui: ExtensionUiTui::new(Arc::new(Terminal)),
            theme: Arc::clone(&self.theme).into(),
            keybindings: KeybindingsManager::new(Vec::new(), None),
        })?
        .component;
        calls.push(json!(["factory"]));
        for width in WIDTHS {
            calls.push(json!(["render", width, component.render(width)]));
        }
        component.invalidate();
        calls.push(json!(["invalidate"]));
        calls.push(json!(["render", 1, component.render(1)]));
        Ok(())
    }
    fn notify(
        &self,
        message: &JsString,
        level: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        assert_eq!(level, Some(NotifyType::Info));
        self.calls.lock().unwrap().push(json!(["notify", message, "info"]));
        Ok(())
    }
}

fn theme(colors: &Value) -> Arc<Theme> {
    let colors = colors
        .as_object()
        .unwrap()
        .iter()
        .map(|(role, rgb)| {
            let rgb = rgb.as_array().unwrap();
            (
                JsString::from(role.clone()),
                ColorValue::Text(JsString::from(format!(
                    "#{:02x}{:02x}{:02x}",
                    rgb[0].as_u64().unwrap(),
                    rgb[1].as_u64().unwrap(),
                    rgb[2].as_u64().unwrap()
                ))),
            )
        })
        .collect::<Vec<_>>();
    Arc::new(Theme::new(&colors, &[], ColorMode::Truecolor, None, None).unwrap())
}

#[tokio::test]
async fn custom_header_modes_theme_and_restore() {
    for (accent, dim, muted) in [
        ([80, 180, 230], [90, 91, 92], [150, 151, 152]),
        ([230, 100, 12], [30, 40, 50], [70, 80, 90]),
    ] {
        for mode in [
            ExtensionMode::Tui,
            ExtensionMode::Print,
            ExtensionMode::Rpc,
            ExtensionMode::Json,
        ] {
            verify_mode(mode, accent, dim, muted).await;
        }
    }
}

async fn verify_mode(mode: ExtensionMode, accent: [u8; 3], dim: [u8; 3], muted: [u8; 3]) {
    let runtime = extensions::runtime();
    let factory: ExtensionFactory = Arc::new(|api| {
        let result = custom_header::custom_header_extension(api);
        Box::pin(async move { result })
    });
    let mut registry = ExtensionRegistry::new();
    registry.register("<example:custom-header>", factory);
    let extension = load_extension_from_factory(
        registry
            .get(&JsString::from("<example:custom-header>"))
            .unwrap()
            .clone(),
        &JsString::from("/tmp"),
        extensions::event_bus(),
        runtime.clone(),
        &JsString::from("<example:custom-header>"),
    )
    .await
    .unwrap();
    assert_eq!(extension.read().commands.len(), 1);
    let command = extension
        .read()
        .commands
        .get(&JsString::from("builtin-header"))
        .unwrap()
        .clone();
    assert_eq!(
        command.description,
        Some("Restore built-in header with keybinding hints".into())
    );
    let ui = Arc::new(CaptureUi {
        theme: theme(&json!({"accent":accent,"dim":dim,"muted":muted})),
        calls: Mutex::new(Vec::new()),
    });
    let mut runner = extensions::runner_for(
        vec![extension.clone()],
        "/tmp",
        runtime,
        extensions::model_registry().await,
    );
    extensions::bind(&mut runner);
    runner.set_ui_context(Some(ui.clone()), mode);
    assert!(ui.calls.lock().unwrap().is_empty());
    let handler = extension.read().handlers.session_start[0].clone();
    handler
        .call(
            SessionStartEvent {
                reason: SessionStartReason::Startup,
                previous_session_file: None,
            },
            runner.create_context(),
        )
        .await
        .unwrap();
    let start_calls = ui.calls.lock().unwrap().clone();
    if mode == ExtensionMode::Tui {
        let lines = expected_lines(accent, dim, muted);
        let mut expected = vec![json!(["setHeader"]), json!(["factory"])];
        for width in WIDTHS {
            expected.push(json!(["render", width, lines]));
        }
        expected.push(json!(["invalidate"]));
        expected.push(json!(["render", 1, lines]));
        assert_eq!(start_calls, expected);
    } else {
        assert!(start_calls.is_empty());
    }
    for args in ["", "ignored 🚀 args"] {
        ui.calls.lock().unwrap().clear();
        (command.handler)(args.into(), runner.create_command_context())
            .await
            .unwrap();
        assert_eq!(
            *ui.calls.lock().unwrap(),
            vec![
                json!(["clearHeader"]),
                json!(["notify", "Built-in header restored", "info"])
            ]
        );
    }
}

fn expected_lines(accent: [u8; 3], dim: [u8; 3], muted: [u8; 3]) -> Vec<String> {
    let paint = |rgb: [u8; 3], s: &str| format!("\x1b[38;2;{};{};{}m{s}\x1b[39m", rgb[0], rgb[1], rgb[2]);
    let pupil = paint(dim, "▌");
    let leg = paint(accent, "██");
    let limbs = format!("     {leg}    {leg}");
    vec![
        String::new(),
        format!("     █{pupil}  █{pupil}"),
        format!("  {}", paint(accent, "██████████████")),
        limbs.clone(),
        limbs.clone(),
        limbs.clone(),
        limbs,
        String::new(),
        format!(
            "{}{}",
            paint(muted, "   shitty coding agent"),
            paint(
                dim,
                &format!(
                    " v{}",
                    pi_js_compat::js_json::encode_node_utf8(pi_coding_agent::config::version())
                )
            )
        ),
    ]
}
