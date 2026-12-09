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
        Ok(Arc::new(
            pi_coding_agent::modes::interactive::theme::load_theme_from_path(
                &JsString::from(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("theme/dark.json")
                        .to_str()
                        .expect("utf-8 test path"),
                ),
                Some(pi_coding_agent::modes::interactive::theme::ColorMode::Truecolor),
            )
            .unwrap(),
        ))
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

#[tokio::test]
async fn blocking_question_screenshot_reaches_tool_content() {
    let mut ui = Ui::new(vec![keys(&["\x16", "\r"])]);
    Arc::get_mut(&mut ui).unwrap().clipboard = Some(pi_ai::types::ImageContent::new("aW1hZ2U=", "image/png"));
    let result = AskQuestionsTool::new()
        .execute(
            "image-answer".into(),
            json!({"blocking":true,"questions":[{"question":"Screenshot?"}]}),
            None,
            None,
            Some(ctx(ui).await),
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.details.unwrap()["answers"]["Screenshot?"], json!("[image 1]"));
    assert!(result.content.iter().any(|block| matches!(block,
        pi_ai::types::TextOrImageContent::Image(image) if image.data == "aW1hZ2U=" && image.mime_type == "image/png"
    )));
}

#[tokio::test]
async fn question_paste_without_image_keeps_text_and_reports_warning() {
    let ui = Ui::new(vec![keys(&["typed answer", "\x16", "\r"])]);
    let result = AskQuestionsTool::new()
        .execute(
            "no-image".into(),
            json!({"blocking":true,"questions":[{"question":"Screenshot?"}]}),
            None,
            None,
            Some(ctx(ui.clone()).await),
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.details.unwrap()["answers"]["Screenshot?"], json!("typed answer"));
    assert_eq!(result.content.len(), 1);
    assert!(
        ui.seen
            .lock()
            .unwrap()
            .iter()
            .any(|frame| frame.contains("No image in clipboard"))
    );
}

#[tokio::test]
async fn question_other_limits_screenshots_and_discards_cancelled_draft() {
    let mut ui = Ui::new(vec![keys(&[
        "\x1b[B", "\x1b[B", "\r", "\x16", "\x16", "\x16", "\x16", "\x16", "\x1b", "\r", "\x16", "\r",
    ])]);
    Arc::get_mut(&mut ui).unwrap().clipboard = Some(pi_ai::types::ImageContent::new("aW1hZ2U=", "image/png"));
    let result = AskQuestionsTool::new().execute(
        "other".into(), json!({"blocking":true,"questions":[{"question":"Screenshot?","options":[{"label":"One"},{"label":"Two"}]}]}),
        None, None, Some(ctx(ui.clone()).await), None,
    ).await.unwrap();
    assert_eq!(result.details.unwrap()["answers"]["Screenshot?"], json!("[image 1]"));
    assert_eq!(result.content.len(), 2);
    assert!(
        ui.seen
            .lock()
            .unwrap()
            .iter()
            .any(|frame| frame.contains("Maximum 4 images per answer"))
    );
}

#[test]
fn ask_questions_notification_uses_explicit_sdk_session() {
    let directory = tempfile::tempdir().expect("probe directory");
    let bin = directory.path().join("bin");
    std::fs::create_dir(&bin).expect("probe bin directory");
    executable_script::write_executable_script(
        &bin.join("notify-send"),
        "#!/bin/sh\nprintf '%s\\n' \"$5\" > \"$PI_ASK_NOTIFY_LOG\"\nprintf '42\\n'\n",
    );
    executable_script::write_executable_script(&bin.join("setsid"), "#!/bin/sh\nexec \"$@\"\n");
    executable_script::write_executable_script(&bin.join("busctl"), "#!/bin/sh\nexit 0\n");
    let log = directory.path().join("notify.log");
    let env = [
        ("PATH", std::ffi::OsString::from(bin.to_string_lossy().into_owned())),
        (
            "PI_ASK_NOTIFY_LOG",
            std::ffi::OsString::from(log.to_string_lossy().into_owned()),
        ),
    ];
    env_probe::run_probe("ask_questions_tool::ask_questions_notification_probe_child", &env);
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
        let ui = Ui::new(vec![keys(&["\r"])]);
        let context = tool_context::TestContextBuilder::new("/repo", session)
            .mode(ExtensionMode::Tui)
            .ui(ui)
            .build()
            .await
            .1;
        let tool = pi_coding_agent::core::tools::ask_questions::create_ask_questions_tool_definition();
        (tool.execute)(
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
    });
    let log = std::path::PathBuf::from(std::env::var_os("PI_ASK_NOTIFY_LOG").expect("notification log"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let title = loop {
        let title = std::fs::read_to_string(&log).unwrap_or_default();
        if !title.is_empty() {
            break title.trim().to_owned();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "ask-questions notification was not captured"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(title, "SDK Session: Pi question needs input");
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

#[tokio::test]
async fn explicit_boolean_is_required_before_ui_or_question_validation() {
    let context = tool_context::TestContextBuilder::new("/repo", tool_context::in_memory_session("/repo", "session"))
        .build()
        .await
        .1;
    for blocking in [None, Some(Value::Null), Some(json!("true")), Some(json!(0))] {
        let mut params = json!({"questions":[]});
        if let Some(blocking) = blocking {
            params["blocking"] = blocking;
        }
        let error = AskQuestionsTool::new()
            .execute("id".into(), json!(params), None, None, Some(context.clone()), None)
            .await
            .unwrap_err();
        assert_eq!(error.message, "ask_questions requires explicit blocking: true or false");
    }
}

#[tokio::test]
async fn nonblocking_answers_and_cancellation_arrive_via_correlated_inbox() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().expect("utf-8 test path");
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path((dir.path()).as_os_str()))
        .to_utf8()
        .expect("fixture control path is scalar");
    let mut ui = Ui::new(vec![keys(&["answer", "\x16", "\r"]), keys(&["\u{1b}"])]);
    Arc::get_mut(&mut ui).unwrap().clipboard = Some(pi_ai::types::ImageContent::new("aW1hZ2U=", "image/png"));
    let controller = AbortController::new();
    controller.abort(None);
    let signal = controller.signal();
    let context = tool_context::TestContextBuilder::new(root, tool_context::persisted_session(root, root, "session"))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(&db)
        .build()
        .await
        .1;
    for id in ["one", "two"] {
        let result = AskQuestionsTool::new()
            .execute(
                id.into(),
                json!({"blocking":false,"questions":[{"question":"Free?"}]}),
                Some(signal.clone()),
                None,
                Some(context.clone()),
                None,
            )
            .await
            .unwrap();
        assert_eq!(result.details.as_ref().unwrap()["queued"], json!(true));
        assert_eq!(result.details.as_ref().unwrap()["requestId"], json!(id));
    }
    for _ in 0..100 {
        if list_runtime_mailbox_messages(&db).unwrap().len() == 2 {
            break;
        }
        tokio::task::yield_now().await;
    }
    let messages = list_runtime_mailbox_messages(&db).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].store_ref.message_id, "ask_questions:one");
    assert_eq!(
        messages[0].body,
        "User answered questions (request one):\n- Free? → answer [image 1]\nAttachment 1: Free?"
    );
    assert_eq!(messages[0].images[0].data, "aW1hZ2U=");
    assert_eq!(messages[0].images[0].question, "Free?");
    assert!(messages[1].images.is_empty());
    assert_eq!(messages[1].body, "Questions cancelled (request two)\n");
    let session = JsString::from("session");
    assert_eq!(
        read_queued_question_request_id(&messages[0], &session),
        Some("one".into())
    );
    assert_eq!(
        read_queued_question_answers(&messages[0], &session),
        Some(messages[0].body.clone())
    );
    assert_eq!(
        read_queued_question_request_id(&messages[1], &session),
        Some("two".into())
    );
    assert_eq!(read_queued_question_answers(&messages[1], &session), None);
}

#[tokio::test]
async fn supervisor_answer_wins_the_open_panel_and_keeps_answer_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().expect("utf-8 test path");
    let kb = dir.path().join("private-kb");
    std::fs::create_dir_all(&kb).unwrap();
    let _private_kb = PrivateKbEnv::set(&JsString::from(kb.to_str().expect("utf-8 test path"))).await;
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.path().as_os_str()));
    let session = JsString::from("main-session");
    register_supervisor_mailbox(&db, &session);
    let ui = Arc::new(PendingUi::default());
    let context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, &session))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let params = json!({
        "blocking":true,
        "questions":[{"question":"Question?","options":[{"label":"One","preview":"first preview"},{"label":"Two"}]}],
        "metadata":{"origin":"question-test"}
    });
    let running_context = context.clone();
    let task = tokio::spawn(async move {
        AskQuestionsTool::new()
            .execute(
                "supervisor-answer".into(),
                params,
                None,
                None,
                Some(running_context),
                None,
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.entered.notified())
        .await
        .expect("local panel opened");

    let request = wait_for_question_request(&db).await;
    assert_eq!(request.sender_session_id, session);
    assert_eq!(
        request.project_id,
        std::path::Path::new(root).file_name().unwrap().to_str().unwrap()
    );
    let route = supervisor_question_route(&request);
    assert_eq!(route.session_id, session);
    assert!(route.agent_id.is_none());
    assert_eq!(route.request_id, "supervisor-answer");
    assert!(route.host.is_none());
    assert_eq!(request.kind, SupervisorRequestKind::Question);
    assert_eq!(request.status, SupervisorRequestStatus::Claimed);
    assert_eq!(request.deadline_at, "9999-12-31T23:59:59.999Z");
    assert_eq!(request.payload["blocking"], json!(true));
    assert_eq!(
        request.payload["questions"][0]["options"][0]["preview"],
        json!("first preview")
    );
    assert!(request.payload.get("metadata").is_none());
    let escalation = json!({"kind":"escalate","reason":"Please choose locally"});
    send_supervisor_question_reply(&db, &request, &escalation);
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.notification_received.notified())
        .await
        .expect("Supervisor escalation notified the user");
    assert_eq!(
        ui.notifications.lock().unwrap().as_slice(),
        &[(
            JsString::from("The Supervisor asked the user to answer: Please choose locally"),
            Some(NotifyType::Info),
        )]
    );
    let response = json!({"kind":"answer","answers":{"Question?":{"answer":"blue","reason":"evidence","images":[{"question":"Question?","data":"aW1hZ2U=","mimeType":"image/png"}]}}});
    answer_supervisor_question(&db, &request, &response);
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.dismissed.notified())
        .await
        .expect("Supervisor reply dismissed the panel");

    let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .expect("question tool completed")
        .unwrap()
        .unwrap();
    let details = result.details.unwrap();
    assert_eq!(details["answers"]["Question?"], json!("blue (Supervisor: evidence)"));
    assert_eq!(details["answeredBy"], json!("supervisor"));
    assert_eq!(details["metadata"]["origin"], json!("question-test"));
    assert!(
        result
            .content
            .iter()
            .any(|block| matches!(block, pi_ai::types::TextOrImageContent::Image(image) if image.data == "aW1hZ2U="))
    );
    assert_eq!(
        read_supervisor_request(&db, request.id).unwrap().unwrap().status,
        SupervisorRequestStatus::Completed
    );
}

#[tokio::test]
async fn escalated_user_screenshot_reaches_asking_tool() {
    use pi_coding_agent::core::question_answers::answer_question_as_user;
    use pi_coding_agent::core::session_control_db::QuestionAnswerImage;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().to_str().unwrap();
    let kb = directory.path().join("private-kb");
    std::fs::create_dir_all(&kb).unwrap();
    let _private_kb = PrivateKbEnv::set(&kb.to_str().unwrap().into()).await;
    let db = get_control_db_path(root);
    let session = JsString::from("main-session");
    register_supervisor_mailbox(&db, &session);
    let ui = Arc::new(PendingUi::default());
    let context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, &session))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let task = tokio::spawn(AskQuestionsTool::new().execute(
        "escalated-image".into(),
        json!({"blocking":true,"questions":[{"question":"Screenshot?"}]}),
        None,
        None,
        Some(context),
        None,
    ));
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.entered.notified())
        .await
        .unwrap();
    let request = wait_for_question_request(&db).await;
    answer_supervisor_question(&db, &request, &json!({"kind":"escalate","reason":"Ask user"}));
    let image = QuestionAnswerImage {
        question: "Screenshot?".into(),
        mime_type: "image/png".into(),
        data: "aW1hZ2U=".into(),
    };
    let answers = json!({"Screenshot?":"[image 1]"});
    let stored = answer_question_as_user(
        &db,
        &"supervisor-session".into(),
        request.id,
        answers.as_object().unwrap(),
        std::slice::from_ref(&image),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        stored.response.unwrap()["answers"]["Screenshot?"]["images"],
        json!([image])
    );
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(result.details.unwrap()["answeredBy"], json!("user"));
    assert!(
        result
            .content
            .contains(&pi_ai::types::TextOrImageContent::Image(image.content()))
    );
}

#[tokio::test]
async fn queued_supervisor_answer_settles_before_an_earlier_panel() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().expect("utf-8 test path");
    let kb = dir.path().join("private-kb");
    std::fs::create_dir_all(&kb).unwrap();
    let _private_kb = PrivateKbEnv::set(&JsString::from(kb.to_str().expect("utf-8 test path"))).await;
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.path().as_os_str()));
    let session = JsString::from("main-session");
    register_supervisor_mailbox(&db, &session);
    let ui = Arc::new(PendingUi::default());
    let first_context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, &session))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .build()
        .await
        .1;
    let second_context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, &session))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let first_params = json!({"blocking":true,"questions":[{"question":"First?"}]});
    let first = tokio::spawn(AskQuestionsTool::new().execute(
        "first-panel".into(),
        first_params,
        None,
        None,
        Some(first_context),
        None,
    ));
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.entered.notified())
        .await
        .expect("earlier panel opened");

    let second_params = json!({"blocking":true,"questions":[{"question":"Queued?"}]});
    let second = tokio::spawn(AskQuestionsTool::new().execute(
        "queued-supervisor-answer".into(),
        second_params,
        None,
        None,
        Some(second_context),
        None,
    ));
    let request = wait_for_question_request(&db).await;
    answer_supervisor_question(
        &db,
        &request,
        &json!({"kind":"answer","answers":{"Queued?":{"answer":"blue","reason":"evidence"}}}),
    );
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), second)
        .await
        .expect("queued Supervisor answer must not wait for the earlier panel")
        .unwrap()
        .unwrap();
    assert_eq!(result.details.as_ref().unwrap()["answeredBy"], json!("supervisor"));
    assert_eq!(
        result.details.unwrap()["answers"]["Queued?"],
        json!("blue (Supervisor: evidence)")
    );
    assert_eq!(ui.panels.lock().unwrap().len(), 1);

    ui.settle();
    tokio::time::timeout(std::time::Duration::from_secs(5), first)
        .await
        .expect("earlier panel completed")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn local_answer_withdraws_the_supervisor_question_request() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().expect("utf-8 test path");
    let kb = dir.path().join("private-kb");
    std::fs::create_dir_all(&kb).unwrap();
    let _private_kb = PrivateKbEnv::set(&JsString::from(kb.to_str().expect("utf-8 test path"))).await;
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.path().as_os_str()));
    let ui = Ui::new(vec![keys(&["\r"])]);
    let context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, "main-session"))
        .mode(ExtensionMode::Tui)
        .ui(ui)
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let params = json!({
        "blocking":true,
        "questions":[{"question":"Question?","options":[{"label":"One","preview":"first preview"},{"label":"Two"}]}],
        "metadata":{"origin":"question-test"}
    });
    let result = AskQuestionsTool::new()
        .execute("local-answer".into(), params, None, None, Some(context), None)
        .await
        .unwrap();
    let details = result.details.unwrap();
    assert_eq!(details["answers"]["Question?"], json!("One"));
    assert_eq!(details["metadata"]["origin"], json!("question-test"));

    let request = read_supervisor_request(&db, 1)
        .unwrap()
        .expect("posted Supervisor question");
    assert_eq!(request.kind, SupervisorRequestKind::Question);
    assert_eq!(request.status, SupervisorRequestStatus::Cancelled);
    assert_eq!(request.deadline_at, "9999-12-31T23:59:59.999Z");
    assert_eq!(
        request.payload["questions"][0]["options"][0]["preview"],
        json!("first preview")
    );
    assert_eq!(request.payload["inbox"], json!(true));
    let response = request.response.expect("withdrawal response");
    assert_eq!(
        response,
        json!({
            "kind":"answer",
            "answers":{"Question?":{"answer":"One","reason":""}},
            "answeredBy":"local"
        })
    );
}

#[tokio::test]
async fn blocking_abort_withdraws_the_supervisor_request() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().expect("utf-8 test path");
    let kb = dir.path().join("private-kb");
    std::fs::create_dir_all(&kb).unwrap();
    let _private_kb = PrivateKbEnv::set(&JsString::from(kb.to_str().expect("utf-8 test path"))).await;
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.path().as_os_str()));
    let ui = Arc::new(PendingUi::default());
    let context = tool_context::TestContextBuilder::new(root, tool_context::in_memory_session(root, "main-session"))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let controller = AbortController::new();
    let signal = controller.signal();
    let params = json!({"blocking":true,"questions":[{"question":"Question?"}]});
    let task = tokio::spawn(async move {
        AskQuestionsTool::new()
            .execute(
                "aborted-question".into(),
                params,
                Some(signal),
                None,
                Some(context),
                None,
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.entered.notified())
        .await
        .expect("local panel opened");
    let request = wait_for_question_request(&db).await;
    controller.abort(None);
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.dismissed.notified())
        .await
        .expect("abort dismissed the panel");

    let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .expect("aborted question tool completed")
        .unwrap()
        .unwrap();
    let details = result.details.unwrap();
    assert_eq!(details["cancelled"], json!(true));
    assert_eq!(details["answers"], json!({}));
    let request = read_supervisor_request(&db, request.id).unwrap().unwrap();
    assert_eq!(request.status, SupervisorRequestStatus::Cancelled);
    assert_eq!(
        request.response.unwrap()["reason"],
        json!("The user answered the questions locally")
    );
}

#[tokio::test]
async fn nonblocking_supervisor_setup_failure_notifies_and_reaches_the_inbox() {
    const FAILURE: &str = "Questions failed (request bad-project): Expected double-quoted property name in JSON at position 14 (line 1 column 15)";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    let kb = dir.path().join("private-kb");
    let config = kb.join("memory/supervisor/projects.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config, r#"{"project":{},}"#).unwrap();
    let _private_kb = PrivateKbEnv::set(&JsString::from(kb.to_str().unwrap())).await;
    let db = get_control_db_path(root);
    let session = JsString::from("main-session");
    let ui = Arc::new(PendingUi::default());
    let context = tool_context::TestContextBuilder::new(root, tool_context::persisted_session(root, root, &session))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let result = AskQuestionsTool::new()
        .execute(
            "bad-project".into(),
            json!({"blocking":false,"questions":[{"question":"Which day?"}]}),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .expect("Supervisor setup failure must not reject the queued call");
    assert_eq!(
        js_json::to_value(&result.content).unwrap(),
        json!([{"type":"text","text":"Questions queued (request bad-project). Continue independent work; answers will arrive in your inbox."}])
    );
    let details = result.details.unwrap();
    assert_eq!(details["queued"], json!(true));
    assert_eq!(details["requestId"], json!("bad-project"));

    let message = wait_for_queued_reply(&db, "ask_questions:bad-project").await;
    assert_eq!(message.body, FAILURE);
    assert_eq!(
        read_queued_question_request_id(&message, &session),
        Some("bad-project".into())
    );
    assert_eq!(
        ui.notifications.lock().unwrap().as_slice(),
        &[(FAILURE.into(), Some(NotifyType::Error))]
    );
    assert!(
        ui.panels.lock().unwrap().is_empty(),
        "setup failed before opening the panel"
    );
}

#[tokio::test]
async fn nonblocking_supervisor_answer_uses_inbox_title_and_is_not_cancelled_by_turn_signal() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().expect("utf-8 test path");
    let kb = dir.path().join("private-kb");
    std::fs::create_dir_all(&kb).unwrap();
    let _private_kb = PrivateKbEnv::set(&JsString::from(kb.to_str().expect("utf-8 test path"))).await;
    let db = get_control_db_path(pi_js_compat::node_fs::decode_node_path(dir.path().as_os_str()));
    let session = JsString::from("main-session");
    register_supervisor_mailbox(&db, &session);
    let ui = Arc::new(PendingUi::default());
    let context = tool_context::TestContextBuilder::new(root, tool_context::persisted_session(root, root, &session))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let controller = AbortController::new();
    controller.abort(None);
    let result = AskQuestionsTool::new()
        .execute(
            "queued-supervisor".into(),
            json!({"blocking":false,"questions":[{"question":"Question?"}]}),
            Some(controller.signal()),
            None,
            Some(context),
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.details.unwrap()["queued"], json!(true));
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.entered.notified())
        .await
        .expect("queued local panel opened");

    let request = wait_for_question_request(&db).await;
    assert_eq!(request.payload["blocking"], json!(false));
    let response = json!({"kind":"answer","answers":{"Question?":{"answer":"blue","reason":"evidence"}}});
    answer_supervisor_question(&db, &request, &response);
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.dismissed.notified())
        .await
        .expect("Supervisor reply dismissed the panel");

    let message = wait_for_queued_reply(&db, "ask_questions:queued-supervisor").await;
    assert_eq!(
        message.body,
        "Supervisor answered questions (request queued-supervisor):\n- Question? → blue (Supervisor: evidence)"
    );
    assert_eq!(
        read_queued_question_request_id(&message, &session),
        Some("queued-supervisor".into())
    );
    assert_eq!(read_queued_question_answers(&message, &session), None);
    assert_eq!(
        read_supervisor_request(&db, request.id).unwrap().unwrap().status,
        SupervisorRequestStatus::Completed
    );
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

#[tokio::test]
async fn waiting_notification_session_uses_the_live_session_name() {
    let session = tool_context::in_memory_session("/repo", "session");
    let context = tool_context::TestContextBuilder::new("/repo", session.clone())
        .build()
        .await
        .1;
    let initial = desktop_notification_session(&context).unwrap();
    assert_eq!(initial.session_name, None);
    assert_eq!(initial.cwd, "/repo");
    assert_eq!(initial.session_id, "session");

    let renamed = JsString::from("Named SDK Session");
    session.lock().unwrap().set_session_name(Some(&renamed), None).unwrap();
    let notification_session = desktop_notification_session(&context).unwrap();
    assert_eq!(notification_session.session_name, Some(renamed));

    let notifier = CapturedNotification::default();
    assert!(notify_ask_questions_waiting(&notifier, 1).is_none());
    assert_eq!(*notifier.0.lock().unwrap(), Some("Pi question needs input".into()));
}

#[tokio::test]
async fn ask_questions_in_ui_returns_an_aborted_panel_result_without_opening_ui() {
    let ui = Ui::new(Vec::new());
    let context = ctx(ui).await;
    let controller = AbortController::new();
    controller.abort(None);
    let result = ask_questions_in_ui(
        context,
        vec![Question {
            question: "Question?".into(),
            header: None,
            options: None,
            multi_select: None,
        }],
        Some(controller.signal()),
    )
    .await
    .unwrap();
    assert!(result.cancelled);
    assert_eq!(result.answers, json!({}));
}

#[tokio::test]
async fn failed_panel_does_not_strand_later_requests() {
    let ui = Ui::new(vec![Err("panel failed".into()), keys(&["next", "\r"])]);
    let context = ctx(ui).await;
    let params = json!({"blocking":true,"questions":[{"question":"Free?"}]});
    let (first, second) = tokio::join!(
        AskQuestionsTool::new().execute(
            "one".into(),
            json!(params.clone()),
            None,
            None,
            Some(context.clone()),
            None
        ),
        AskQuestionsTool::new().execute("two".into(), json!(params), None, None, Some(context), None)
    );
    assert_eq!(first.unwrap_err().message, "panel failed");
    assert_eq!(second.unwrap().details.unwrap()["answers"]["Free?"], json!("next"));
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

#[tokio::test]
async fn queued_abort_settles_before_an_earlier_panel() {
    let ui = Arc::new(PendingUi::default());
    let context = tool_context::TestContextBuilder::new("/repo", tool_context::in_memory_session("/repo", "session"))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .build()
        .await
        .1;
    let params = json!({"blocking":true,"questions":[{"question":"Question?"}]});
    let first = tokio::spawn(AskQuestionsTool::new().execute(
        "first".into(),
        json!(params.clone()),
        None,
        None,
        Some(context.clone()),
        None,
    ));
    ui.entered.notified().await;

    let controller = AbortController::new();
    controller.abort(None);
    let queued = AskQuestionsTool::new().execute(
        "queued".into(),
        json!(params),
        Some(controller.signal()),
        None,
        Some(context),
        None,
    );
    let result = tokio::time::timeout(std::time::Duration::from_millis(100), queued)
        .await
        .expect("an aborted queued question must settle before the active panel")
        .unwrap();
    assert_eq!(result.details.unwrap()["cancelled"], json!(true));
    assert_eq!(ui.panels.lock().unwrap().len(), 1);

    ui.settle();
    tokio::time::timeout(std::time::Duration::from_secs(2), first)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn agent_abort_keeps_pending_panel_fifo_until_settlement() {
    use pi_agent_core::agent::{Agent, AgentInitialState, AgentOptions};
    use pi_ai::providers::faux::{
        FauxAssistantMessageOptions, create_faux_core, faux_assistant_message, faux_tool_call,
    };
    use pi_ai::types::{AssistantMessageEvent, DoneReason, StopReason};
    use pi_ai::utils::event_stream::create_assistant_message_event_stream;
    use pi_coding_agent::core::tools::{
        ask_questions::create_ask_questions_tool_definition, tool_definition_wrapper::wrap_definition,
    };
    let ui = Arc::new(PendingUi {
        // Hold the first dismissal until the UI owner drains its queued action.
        dismissal_gate: Some(tokio::sync::Semaphore::new(0)),
        ..Default::default()
    });
    let context = tool_context::TestContextBuilder::new("/repo", tool_context::in_memory_session("/repo", "session"))
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .build()
        .await
        .1;
    let params = json!({"blocking":true,"questions":[{"question":"Question?"}]});
    let model = create_faux_core(Default::default()).get_model(None).unwrap();
    let call_params = params.clone();
    let agent_context = context.clone();
    let agent = Agent::new(AgentOptions {
        initial_state: Some(AgentInitialState {
            model: Some(model),
            tools: Some(vec![wrap_definition(
                create_ask_questions_tool_definition(),
                Some(Arc::new(move || agent_context.clone())),
            )]),
            ..Default::default()
        }),
        stream_fn: Some(Arc::new(move |_, _, _| {
            let message = faux_assistant_message(
                faux_tool_call(
                    "ask_questions",
                    call_params.as_object().unwrap().clone(),
                    Some("first".into()),
                ),
                FauxAssistantMessageOptions {
                    stop_reason: Some(StopReason::ToolUse),
                    ..Default::default()
                },
            );
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(AssistantMessageEvent::Done {
                    reason: DoneReason::ToolUse,
                    message,
                });
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();
    let running = agent.clone();
    let first = tokio::spawn(async move { running.prompt("ask").await });
    ui.entered.notified().await;
    agent.abort();
    tokio::time::timeout(std::time::Duration::from_secs(2), first)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!agent.is_streaming());
    let mut second =
        tokio::spawn(AskQuestionsTool::new().execute("second".into(), json!(params), None, None, Some(context), None));
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        ui.panels.lock().unwrap().len(),
        1,
        "aborting the tool waiter must not start a simultaneous panel"
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut second)
            .await
            .is_err()
    );
    ui.dismissal_gate.as_ref().unwrap().add_permits(1);
    ui.dismissed.notified().await;
    ui.entered.notified().await;
    assert_eq!(ui.panels.lock().unwrap().len(), 1);
    ui.settle();
    assert_eq!(
        second.await.unwrap().unwrap().details.unwrap()["answers"]["Question?"],
        json!("settled")
    );
}

#[tokio::test]
async fn gap_ask_questions_single_line_fields_and_proto_answer() {
    let ui = Ui::new(vec![keys(&["\r", "custom", "\r", "\r"])]);
    let result = AskQuestionsTool::new().execute("fixture".into(),json!({"blocking":true,"questions":[{"question":"First?","options":[{"label":"One \t\r\n  option","description":"Some \n detail"},{"label":"Two"}]},{"question":"__proto__"}]}),None,None,Some(ctx(ui.clone()).await),None).await.unwrap();
    let seen = ui.seen.lock().unwrap();
    let frame = pi_coding_agent::utils::ansi::strip_ansi(&seen[0]);
    assert!(frame.contains("One option"), "{frame:?}");
    assert!(frame.contains("Some detail"), "{frame:?}");
    assert_eq!(
        result.details.unwrap()["answers"],
        json!({"First?":"One \t\r\n  option"})
    );
}

/// Model-written question text cannot emit terminal sequences: the panel shows control
/// characters (except line feed in the question body) as spaces, and the answer keeps the raw label.
#[test]
fn panel_blanks_control_characters_in_question_text() {
    use pi_coding_agent::core::tools::ask_questions_panel::QuestionPanel;

    let completions = Rc::new(std::cell::RefCell::new(Vec::new()));
    let output = completions.clone();
    let panel = QuestionPanel::new(
        js_json::from_value(
            &json!([{"question":"Pick\u{1b}]2;Q\u{7}one?\nsecond line","header":"H\u{1b}[2J","multiSelect":true,
            "options":[{"label":"L\u{1b}]0;X\u{7}","description":"D\u{9b}31m"}]}]),
        )
        .unwrap(),
        ExtensionUiFactoryContext {
            tui: ExtensionUiTui::new(Arc::new(Backend::default())),
            theme: Ui::new(Vec::new()).theme().unwrap().into(),
            keybindings: pi_coding_agent::core::keybindings::KeybindingsManager::new(Vec::new(), None),
        },
        ExtensionUiDone::new(Rc::new(move |value| output.borrow_mut().push(value.unwrap()))),
    );
    let frame = pi_coding_agent::utils::ansi::strip_ansi(&JsString::join(panel.render(80), "\n"));
    for visible in ["H [2J", "Pick ]2;Q one?", "second line", "L ]0;X ", "D 31m"] {
        assert!(frame.contains(visible), "{visible}: {frame:?}");
    }
    panel.handle_input(&"\r".into());
    panel.handle_input(&"\x1b[C".into());
    let summary = JsString::join(panel.render(80), "\n");
    assert!(!summary.contains("\u{1b}]"), "{summary:?}");
    assert!(
        pi_coding_agent::utils::ansi::strip_ansi(&summary).contains("→ L ]0;X "),
        "{summary:?}"
    );
    panel.handle_input(&"\r".into());
    assert_eq!(
        completions.borrow()[0]["answers"],
        json!({"Pick\u{1b}]2;Q\u{7}one?\nsecond line":"L\u{1b}]0;X\u{7}"})
    );
}

#[test]
fn gap_panel_history_preserves_raw_units_colors_focus_and_completion() {
    use pi_coding_agent::core::tools::ask_questions_panel::QuestionPanel;
    use std::sync::atomic::Ordering;

    let question = JsString::from("Pick 界 ") + JsString::from_utf16(vec![0xd800]);
    let header = JsString::from("Tab-") + JsString::from_utf16(vec![0xdc00]);
    let label = JsString::from("B-") + JsString::from_utf16(vec![0xdfff]);
    let description = JsString::from("description-") + JsString::from_utf16(vec![0xd801]);
    let backend = Arc::new(Backend::default());
    let completions = Rc::new(std::cell::RefCell::new(Vec::new()));
    let output = completions.clone();
    let panel = QuestionPanel::new(
        js_json::from_value(&json!([{"question":question,"header":header,"multiSelect":true,
            "options":[{"label":"A"},{"label":label,"description":description}]}]))
        .unwrap(),
        ExtensionUiFactoryContext {
            tui: ExtensionUiTui::new(backend.clone()),
            theme: Ui::new(Vec::new()).theme().unwrap().into(),
            keybindings: pi_coding_agent::core::keybindings::KeybindingsManager::new(Vec::new(), None),
        },
        ExtensionUiDone::new(Rc::new(move |value| output.borrow_mut().push(value.unwrap()))),
    );
    let count = || backend.0.load(Ordering::SeqCst);
    let render = || panel.render(80);
    let initial = render();
    assert_eq!(panel.focused(), Some(false));
    assert_eq!(count(), 0);
    assert_eq!(
        initial[0],
        JsString::from("\x1b[38;2;138;190;183m") + "─".repeat(80) + "\x1b[39m"
    );
    assert_eq!(
        initial[1],
        JsString::from(" \x1b[48;2;58;58;74m\x1b[38;2;212;212;212m □ ")
            + &header
            + " \x1b[39m\x1b[49m \x1b[38;2;181;189;104m ✓ Submit \x1b[39m"
    );
    assert_eq!(
        initial[3],
        JsString::from(" \x1b[38;2;212;212;212m") + &question + "\x1b[39m"
    );
    assert_eq!(
        initial[5],
        " \x1b[38;2;138;190;183m> \x1b[39m\x1b[38;2;138;190;183m[ ] 1. A\x1b[39m"
    );
    let row = JsString::from("[ ] 2. ") + &label + "\x1b[38;2;128;128;128m — " + &description + "\x1b[39m";
    assert_eq!(initial[6], JsString::from("   ") + &row);

    panel.set_focused(true);
    assert_eq!(panel.focused(), Some(true));
    assert_eq!(render(), initial);
    assert_eq!(count(), 0);
    panel.handle_input(&"\x1b[B".into());
    assert_eq!(count(), 1);
    assert_eq!(
        render()[6],
        JsString::from(" \x1b[38;2;138;190;183m> \x1b[39m\x1b[38;2;138;190;183m") + &row + "\x1b[39m"
    );
    panel.handle_input(&"\r".into());
    assert_eq!(count(), 2);
    assert_eq!(
        pi_coding_agent::utils::ansi::strip_ansi(&render()[6]),
        JsString::from(" > [x] 2. ") + &label + " — " + &description
    );
    assert!(completions.borrow().is_empty());
    panel.handle_input(&"\x1b[C".into());
    assert_eq!(count(), 3);
    let summary = render();
    assert_eq!(
        summary[3],
        JsString::from("   \x1b[38;2;128;128;128m") + &question + " \x1b[39m→ " + &label
    );
    assert_eq!(summary[5], "   \x1b[38;2;181;189;104mEnter to submit\x1b[39m");
    assert!(completions.borrow().is_empty());
    panel.handle_input(&"\r".into());
    assert_eq!(count(), 4);
    let expected = json!({"answers":{(question):label},"cancelled":false});
    assert_eq!(completions.borrow().as_slice(), std::slice::from_ref(&expected));

    panel.handle_input(&"\x1b".into());
    panel.handle_input(&"\r".into());
    panel.set_focused(false);
    panel.invalidate();
    assert_eq!(panel.focused(), Some(false));
    assert_eq!(count(), 6);
    assert_eq!(render(), summary);
    assert_eq!(*completions.borrow(), [expected]);
}

#[tokio::test]
async fn gap_ask_questions_editor_label_fits_narrow_panel() {
    let mut ui = Ui::new(vec![keys(&["reply", "\r"])]);
    Arc::get_mut(&mut ui).unwrap().width = 9;
    let result = AskQuestionsTool::new()
        .execute(
            "fixture".into(),
            json!({"blocking":true,"questions":[{"question":"Free?"}]}),
            None,
            None,
            Some(ctx(ui.clone()).await),
            None,
        )
        .await
        .unwrap();
    let frame = pi_coding_agent::utils::ansi::strip_ansi(&ui.seen.lock().unwrap()[0]);
    assert!(
        frame.to_utf8_lossy().lines().any(|line| line == " Your ..."),
        "{frame:?}"
    );
    assert_eq!(result.details.unwrap()["answers"], json!({"Free?":"reply"}));
}

#[test]
fn gap_ask_questions_result_updates_call_and_retains_result() {
    use pi_coding_agent::core::tools::ask_questions::{render_call, render_result};
    use pi_coding_agent::utils::ansi::strip_ansi;
    use pi_tui::{
        Text,
        tui::{Component, ComponentRef},
    };
    use std::{cell::RefCell, error::Error};
    struct Foreign;
    impl Component for Foreign {
        fn render(&mut self, _: usize) -> Vec<JsString> {
            vec!["foreign".into()]
        }
    }
    let theme = Ui::new(vec![]).theme().unwrap();
    let mut context = ToolRenderContext {
        args: json!({"questions":[{"question":"First?"},{"question":"Second?"}]}),
        tool_call_id: "fixture".into(),
        invalidate: Arc::new(|| {}),
        last_component: None,
        call_component: None,
        state: ToolRenderState::new(),
        cwd: "/repo".into(),
        execution_started: true,
        args_complete: true,
        is_partial: false,
        expanded: true,
        show_images: false,
        is_error: false,
    };
    let call = render_call(&context.args, &theme, &context).unwrap();
    let render = |component: &ComponentRef| {
        JsString::join(
            component
                .borrow_mut()
                .render(80)
                .iter()
                .map(|line| strip_ansi(line).trim_end()),
            "\n",
        )
    };
    assert_eq!(render(&call), "ask_questions 2 questions\n  First?\n  Second?");
    let retained: ComponentRef = Rc::new(RefCell::new(Text::new("retained", 0, 0)));
    context.last_component = Some(retained.clone());
    context.call_component = Some(call.clone());
    let result = js_json::from_value(
        &json!({"content":[],"details":{"answers":{"First?":"yes","Second?":""},"cancelled":false}}),
    )
    .unwrap();
    let options = ToolRenderResultOptions {
        expanded: true,
        is_partial: false,
    };
    let returned = render_result(&result, &options, &theme, &context).unwrap();
    assert!(Rc::ptr_eq(&returned, &retained));
    assert_eq!(render(&returned), "retained");
    assert_eq!(
        render(&call),
        "ask_questions 2 questions\n  First? → yes\n  Second? → (no selection)"
    );
    context.last_component = Some(Rc::new(RefCell::new(Foreign)));
    let error = render_call(&context.args, &theme, &context)
        .err()
        .expect("foreign call rejected");
    let native = error
        .source()
        .unwrap()
        .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
        .unwrap();
    assert_eq!(native.name, "TypeError");
    assert_eq!(native.message, "text.setText is not a function");
}
