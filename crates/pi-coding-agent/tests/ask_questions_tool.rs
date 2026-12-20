//! Frozen core question-tool and panel proofs, all state isolated by Cargo runner.
use crate::shared_executable_script as executable_script;
use crate::shared_tool_context as tool_context;
#[path = "support/env_probe.rs"]
pub(crate) mod env_probe;
use futures_util::FutureExt;
use pi_ai::request::BoxFuture;
use pi_coding_agent::core::desktop_notification::{DesktopNotification, DesktopNotificationHandle, DesktopNotifier};
use pi_coding_agent::core::extensions::types::ContextTool;
use pi_coding_agent::core::extensions::types::*;
use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, RuntimeMailboxRegistrationOptions, SupervisorReplyRoute, SupervisorRequest,
    SupervisorRequestKind, SupervisorRequestStatus, claim_next_supervisor_request, complete_supervisor_request,
    get_control_db_path, list_runtime_mailbox_messages, read_supervisor_request, register_runtime_mailbox_listener,
};
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::core::tools::ask_questions::{
    AskQuestionsTool, Question, ask_questions_in_ui, desktop_notification_session, notify_ask_questions_waiting,
    read_queued_question_answers, read_queued_question_request_id,
};
use pi_coding_agent::supervisor::mail::send_supervisor_reply;
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::{JsObject, JsString, JsValue as Value};
use pi_js_compat::{js_json, js_json as json};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
#[derive(Default)]
struct Backend(std::sync::atomic::AtomicUsize, Option<pi_ai::types::ImageContent>);
impl ExtensionUiTuiBackend for Backend {
    fn read_clipboard_image(&self) -> Result<pi_ai::types::ImageContent, JsString> {
        self.1.clone().ok_or_else(|| "No image in clipboard".into())
    }

    fn request_component_render(&self, _identity: usize) {}
    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        panic!("no editor")
    }
    fn request_render(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    fn request_render_force(&self) {}
    fn stop(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        Ok(())
    }
    fn start(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        Ok(())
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
        panic!("no overlays")
    }
}
struct Ui {
    scripts: Mutex<VecDeque<Result<Vec<JsString>, JsString>>>,
    seen: Mutex<Vec<JsString>>,
    width: usize,
    clipboard: Option<pi_ai::types::ImageContent>,
}
impl Ui {
    fn new(scripts: Vec<Result<Vec<JsString>, JsString>>) -> Arc<Self> {
        Arc::new(Self {
            scripts: Mutex::new(scripts.into()),
            seen: Mutex::new(Vec::new()),
            width: 80,
            clipboard: None,
        })
    }
}
impl ExtensionUiContext for Ui {
    fn theme(&self) -> Result<Arc<pi_coding_agent::modes::interactive::theme::Theme>, pi_ai::request::CallbackError> {
        Ok(crate::render_theme::dark_theme())
    }
    fn custom<'a>(
        &'a self,
        factory: ExtensionUiCustomFactory,
        _: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<Value>, pi_js_compat::callback_error::CallbackError>> {
        Box::pin(async move {
            let keys = self.scripts.lock().unwrap().pop_front().expect("UI request")?;
            let result = Arc::new(Mutex::new(None));
            let output = result.clone();
            let component = factory(
                ExtensionUiFactoryContext {
                    tui: ExtensionUiTui::new(Arc::new(Backend(Default::default(), self.clipboard.clone()))),
                    theme: self.theme().unwrap().into(),
                    keybindings: pi_coding_agent::core::keybindings::KeybindingsManager::new(Vec::new(), None),
                },
                ExtensionUiDone::new(Rc::new(move |value| *output.lock().unwrap() = value)),
            )?
            .now_or_never()
            .expect("ready panel")?;
            self.seen
                .lock()
                .unwrap()
                .push(JsString::join(component.render(self.width), "\n"));
            component.set_focused(true);
            for key in keys {
                component.handle_input(&JsString::from(&key));
                self.seen
                    .lock()
                    .unwrap()
                    .push(JsString::join(component.render(self.width), "\n"));
            }
            let result = result.lock().unwrap().clone();
            Ok(result)
        })
    }
}
fn keys(keys: &[&str]) -> Result<Vec<JsString>, JsString> {
    Ok(keys.iter().map(|key| JsString::from(*key)).collect())
}
async fn ctx(ui: Arc<Ui>) -> ExtensionContext {
    tool_context::TestContextBuilder::new("/repo", tool_context::in_memory_session("/repo", "session"))
        .mode(ExtensionMode::Tui)
        .ui(ui)
        .build()
        .await
        .1
}

struct RpcNotificationProbe;
impl ExtensionUiContext for RpcNotificationProbe {
    fn supports_questions(&self) -> bool {
        true
    }
    fn questions<'a>(
        &'a self,
        _: &'a [ExtensionUiQuestion],
        _: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<ExtensionUiQuestionsResult, pi_ai::request::CallbackError>> {
        Box::pin(async {
            Ok(ExtensionUiQuestionsResult {
                answers: [("Proceed?".into(), json!("Yes"))].into_iter().collect(),
                cancelled: false,
                images: Vec::new(),
            })
        })
    }
}

#[test]
#[ignore = "child process probe"]
fn ask_questions_notification_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        pi_coding_agent::core::desktop_notification::set_desktop_notification_session_provider(None);
        let session = tool_context::in_memory_session("/repo", "sdk-session");
        let session_name = JsString::from("SDK Session");
        session
            .lock()
            .unwrap()
            .set_session_name(Some(&session_name), None)
            .expect("set SDK session name");
        let config = std::path::PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("pi-desktop");
        std::fs::create_dir_all(&config).unwrap();
        for (mode, settings) in [
            (ExtensionMode::Tui, None),
            (ExtensionMode::Tui, Some(r#"{"enabled":false}"#)),
            (ExtensionMode::Tui, Some(r#"{"questions":false}"#)),
            (ExtensionMode::Rpc, Some(r#"{"questions":false}"#)),
            (ExtensionMode::Rpc, Some(r#"{"enabled":false}"#)),
            (ExtensionMode::Rpc, Some(r#"{"sound":true}"#)),
            (ExtensionMode::Tui, Some(r#"{"sound":false,"completed":false}"#)),
            (ExtensionMode::Tui, Some(r#"{"sound":true}"#)),
        ] {
            if let Some(settings) = settings {
                std::fs::write(config.join("notifications.json"), settings).unwrap();
            }
            let ui: Arc<dyn ExtensionUiContext> = if mode == ExtensionMode::Rpc {
                Arc::new(RpcNotificationProbe)
            } else {
                Ui::new(vec![keys(&["\r"])])
            };
            let context = tool_context::TestContextBuilder::new("/repo", session.clone())
                .mode(mode)
                .ui(ui)
                .build()
                .await
                .1;
            let tool = pi_coding_agent::core::tools::ask_questions::create_ask_questions_tool_definition();
            let result = (tool.execute)(
                "sdk-question".into(),
                json!({
                    "blocking": true,
                    "questions": [{
                        "question": "Proceed?",
                        "options": [{"label": "Yes"}, {"label": "No"}]
                    }]
                }),
                None,
                None,
                Some(context),
            )
            .await
            .expect("ask questions panel completes");
            assert_eq!(result.details.unwrap()["answers"]["Proceed?"], json!("Yes"));
        }
    });
}

static SUPERVISOR_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct PrivateKbEnv {
    previous: Option<JsString>,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}
impl PrivateKbEnv {
    async fn set(path: &JsString) -> Self {
        let lock = SUPERVISOR_ENV_LOCK.lock().await;
        let previous = pi_js_compat::process_env::get_native("PI_KB_DIR");
        let path = path.to_utf8().expect("private KB path is Unicode");
        pi_js_compat::process_env::set("PI_KB_DIR", &path);
        Self { previous, _lock: lock }
    }
}
impl Drop for PrivateKbEnv {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            let previous = previous.to_utf8().expect("previous KB path is Unicode");
            pi_js_compat::process_env::set("PI_KB_DIR", &previous);
        } else {
            pi_js_compat::process_env::remove("PI_KB_DIR");
        }
    }
}

fn supervisor_settings() -> Arc<Mutex<SettingsManager>> {
    let mut supervisor = JsObject::new();
    supervisor.insert("sessionId".into(), Value::String("supervisor-session".into()));
    let mut settings = JsObject::new();
    settings.insert("supervisor".into(), Value::Object(supervisor));
    Arc::new(Mutex::new(SettingsManager::in_memory(
        settings,
        SettingsManagerCreateOptions::default(),
    )))
}

fn register_supervisor_mailbox(db: &JsString, session_id: &JsString) {
    register_runtime_mailbox_listener(
        db,
        &RuntimeMailboxAddress {
            agent_id: None,
            session_id: session_id.clone(),
        },
        std::process::id(),
        None,
        RuntimeMailboxRegistrationOptions::default(),
    )
    .unwrap();
}

async fn wait_for_question_request(db: &JsString) -> SupervisorRequest {
    let claim_token = JsString::from("supervisor-worker");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(request) = claim_next_supervisor_request(db, &claim_token).unwrap() {
                return request;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Supervisor question request arrived")
}

fn supervisor_question_route(request: &SupervisorRequest) -> SupervisorReplyRoute {
    js_json::from_value(request.reply_to.as_ref().expect("routed Supervisor request")).unwrap()
}

fn send_supervisor_question_reply(db: &JsString, request: &SupervisorRequest, response: &Value) {
    let route = supervisor_question_route(request);
    let mut reply = JsObject::new();
    reply.insert("requestKind".into(), Value::String("question".into()));
    reply.insert("response".into(), response.clone());
    send_supervisor_reply(db, &"supervisor-session".into(), &route, &reply).unwrap();
}

fn answer_supervisor_question(db: &JsString, request: &SupervisorRequest, response: &Value) {
    let claim_token = request.claim_token.as_ref().expect("claimed Supervisor request");
    complete_supervisor_request(db, request.id, claim_token, response).unwrap();
    send_supervisor_question_reply(db, request, response);
}

async fn wait_for_queued_reply(
    db: &JsString,
    message_id: &str,
) -> pi_coding_agent::core::session_control_db::RuntimeMailboxMessage {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(message) = list_runtime_mailbox_messages(db)
                .unwrap()
                .into_iter()
                .find(|message| message.store_ref.message_id == message_id)
            {
                return message;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("queued reply delivered to inbox")
}

#[derive(Default)]
struct CapturedNotification(Mutex<Option<JsString>>);

impl DesktopNotifier for CapturedNotification {
    fn notify(
        &self,
        notification: &DesktopNotification,
    ) -> Result<Option<Box<dyn DesktopNotificationHandle>>, pi_js_compat::callback_error::CallbackError> {
        *self.0.lock().unwrap() = Some(notification.title.clone());
        Ok(None)
    }
}

#[derive(Default)]
struct PendingUi {
    panels: Mutex<Vec<tokio::sync::oneshot::Sender<Value>>>,
    entered: tokio::sync::Notify,
    dismissed: tokio::sync::Notify,
    dismissal_gate: Option<tokio::sync::Semaphore>,
    notifications: Mutex<Vec<(JsString, Option<NotifyType>)>>,
    notification_received: tokio::sync::Notify,
}
impl PendingUi {
    fn settle(&self) {
        let sender = self.panels.lock().unwrap().remove(0);
        sender
            .send(json!({"answers":{"Question?":"settled"},"cancelled":false}))
            .unwrap();
    }

    async fn dismiss(&self) {
        if let Some(gate) = &self.dismissal_gate {
            gate.acquire().await.unwrap().forget();
        }
        self.panels.lock().unwrap().clear();
        self.dismissed.notify_one();
    }
}
impl ExtensionUiContext for PendingUi {
    fn notify(
        &self,
        message: &JsString,
        kind: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.notifications.lock().unwrap().push((message.clone(), kind));
        self.notification_received.notify_one();
        Ok(())
    }

    fn custom<'a>(
        &'a self,
        _: ExtensionUiCustomFactory,
        options: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<Value>, pi_js_compat::callback_error::CallbackError>> {
        Box::pin(async move {
            let dismissal = options
                .and_then(|options| options.inline_dismissal)
                .expect("question dismissal signal");
            let (sender, receiver) = tokio::sync::oneshot::channel();
            self.panels.lock().unwrap().push(sender);
            self.entered.notify_one();
            tokio::select! {
                result = receiver => Ok(Some(result.unwrap())),
                _ = dismissal.wait() => {
                    self.dismiss().await;
                    Ok(None)
                }
            }
        })
    }
}

#[path = "ask_questions_tool/part_1.rs"]
mod part_1;

#[path = "ask_questions_tool/part_2.rs"]
mod part_2;
