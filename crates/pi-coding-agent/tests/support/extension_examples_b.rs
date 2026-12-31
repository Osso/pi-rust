use crate::extension_support as fixture;
use crate::shared_ui_thread as ui_thread;
use futures_util::FutureExt;
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use serde_json::{Map, Value, json};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Ui {
    calls: Arc<Mutex<Vec<Value>>>,
}
impl ExtensionUiContext for Ui {
    fn theme(&self) -> Result<Arc<pi_coding_agent::modes::interactive::theme::Theme>, pi_ai::request::CallbackError> {
        Ok(fixture_theme())
    }
    fn custom<'a>(
        &'a self,
        factory: ExtensionUiCustomFactory,
        _: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<JsValue>, pi_js_compat::callback_error::CallbackError>> {
        let calls = self.calls.clone();
        ui_thread::run(move || {
            Box::pin(async move {
                pi_coding_agent::modes::interactive::theme::set_theme_instance(fixture_theme());
                let done_value = Arc::new(Mutex::new(None));
                let value = done_value.clone();
                let done = ExtensionUiDone::new(Rc::new(move |v| {
                    let mut value = value.lock().unwrap();
                    if value.is_none() {
                        *value = Some(v);
                    }
                }));
                let component = factory(
                    ExtensionUiFactoryContext {
                        tui: ExtensionUiTui::new(Arc::new(FixtureTui)),
                        theme: fixture_theme().into(),
                        keybindings: pi_coding_agent::core::keybindings::KeybindingsManager::new(
                            Default::default(),
                            None,
                        ),
                    },
                    done,
                )
                .expect("custom component fixture factory")
                .now_or_never()
                .expect("fixture factory must resolve immediately")
                .expect("custom component fixture factory");
                let width = 40;
                calls.lock().unwrap().push(json!(["render", component.render(width)]));
                component.invalidate();
                calls.lock().unwrap().push(json!(["render", component.render(width)]));
                for _ in 0..1000 {
                    if done_value.lock().unwrap().is_some() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
                component.dispose();
                let result = done_value
                    .lock()
                    .unwrap()
                    .take()
                    .ok_or("custom fixture never completed")?;
                Ok(result)
            })
        })
    }
    fn set_editor_text(&self, text: &JsString) -> Result<(), pi_ai::request::CallbackError> {
        self.calls.lock().unwrap().push(json!(["editorText", text]));
        Ok(())
    }
    fn notify(
        &self,
        message: &JsString,
        level: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.calls.lock().unwrap().push(json!(["notify", message, level]));
        Ok(())
    }
}

pub async fn run(name: &str, factory: ExtensionFactory, request: &mut Value) -> Value {
    let cwd = "/fixture";
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        factory,
        &JsString::from(cwd),
        fixture::event_bus(),
        runtime.clone(),
        &JsString::from(name),
    )
    .await
    .unwrap();
    let model_registry = ModelRegistry::in_memory(AuthStorage::in_memory(Map::new())).unwrap();
    let model_calls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let model = configure_faux(&model_registry, &request["modelFixture"], model_calls.clone());
    let (core_session, _session_dir) = fixture::open_fixture_session(cwd, request.get("savedMessages"));
    let mut runner = ExtensionRunner::new(
        vec![extension],
        runtime,
        cwd,
        core_session,
        Arc::new(model_registry),
        None,
    );
    let mut context = fixture::context_actions();
    context.get_model = Arc::new(move || model.clone());
    runner.bind_core(fixture::actions(), context, None).unwrap();
    let ui = Arc::new(Ui::default());
    runner.set_ui_context(Some(ui.clone()), ExtensionMode::Tui);
    let command = runner
        .get_command(request["cases"][0]["name"].as_str().unwrap())
        .unwrap();
    (command.handler)(JsString::default(), runner.create_command_context())
        .await
        .unwrap();
    json!({"cases":[{"ui":ui.calls.lock().unwrap().clone()}],"modelCalls":model_calls.lock().unwrap().clone()})
}

struct FixtureTui;
impl ExtensionUiTuiBackend for FixtureTui {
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
    fn request_render(&self) {}
    fn terminal_rows(&self) -> usize {
        24
    }
    fn terminal_columns(&self) -> usize {
        40
    }
}
fn fixture_theme() -> Arc<pi_coding_agent::modes::interactive::theme::Theme> {
    use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, Theme};
    let roles = [
        "accent",
        "dim",
        "muted",
        "text",
        "success",
        "error",
        "warning",
        "toolTitle",
        "borderMuted",
        "border",
        "selectedBg",
    ];
    let colors = roles
        .into_iter()
        .enumerate()
        .map(|(i, role)| {
            (
                JsString::from(role),
                ColorValue::Text(JsString::from(format!("#{:02x}2020", 50 + i))),
            )
        })
        .collect::<Vec<_>>();
    Arc::new(Theme::new(&colors, &[], ColorMode::Truecolor, None, None).unwrap())
}
fn configure_faux(
    runtime: &ModelRegistry,
    fixture: &Value,
    calls: Arc<Mutex<Vec<Value>>>,
) -> Option<pi_ai::types::Model> {
    use pi_ai::providers::faux::*;
    let provider = fixture["provider"].as_str().unwrap_or("google");
    let id = fixture["id"].as_str().unwrap_or("gemini-2.5-flash");
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some(provider.into()),
        models: Some(if fixture["missing"] == true {
            vec![]
        } else {
            vec![FauxModelDefinition {
                id: id.into(),
                ..Default::default()
            }]
        }),
        tokens_per_second: Some(1_000_000.0),
        ..Default::default()
    });
    let model = faux.get_model(None);
    let content: Vec<pi_ai::types::AssistantContent> = serde_json::from_value(
        fixture
            .get("content")
            .cloned()
            .unwrap_or(json!([{ "type":"text","text":"fixture answer"}])),
    )
    .unwrap();
    let failure = fixture["error"].as_str().map(str::to_owned);
    let stop = serde_json::from_value(fixture.get("stopReason").cloned().unwrap_or(json!("stop"))).unwrap();
    let response: FauxResponseFactory = Arc::new(move |context, options, _, model| {
        let options = options.unwrap_or_default().stream;
        if let Some(session) = &options.session_id {
            assert!(
                pi_js_compat::js_regex::JsRegex::new(
                    r"^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$"
                )
                .unwrap()
                .is_match(session)
            );
        }
        calls.lock().unwrap().push(json!({"model":[model.provider,model.id],"context":context,"options":{"maxTokens":options.max_tokens.map(|n|n as u64),"cacheRetention":options.cache_retention,"sessionId":options.session_id.map(|_|"<uuid-v7>"),"aborted":options.request.signal.as_ref().is_some_and(pi_js_compat::abort::AbortSignal::aborted)}}));
        let response = faux_assistant_message(
            FauxContent::Blocks(content.clone()),
            FauxAssistantMessageOptions {
                stop_reason: Some(stop),
                timestamp: Some(0.0),
                ..Default::default()
            },
        );
        let failure = failure.clone();
        Box::pin(async move {
            match failure {
                Some(message) => Err(pi_ai::request::CallbackError::new(message)),
                None => Ok(response),
            }
        })
    });
    faux.set_responses((0..20).map(|_| FauxResponseStep::Factory(response.clone())).collect());
    scripted_registry::register_scripted_provider(runtime, faux.provider);
    model
}

use crate::shared_scripted_registry as scripted_registry;
