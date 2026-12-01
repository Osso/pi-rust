use crate::shared_oracle as oracle;
use crate::shared_tool_context as tool_context;

use pi_ai::request::BoxFuture;
use pi_coding_agent::core::extensions::types::{
    ContextTool, ExtensionContext, ExtensionMode, ExtensionUiContext, ExtensionUiCustomFactory,
    ExtensionUiCustomOptions, ExtensionUiDialogOptions, ExtensionUiQuestion, ExtensionUiQuestionsResult, NotifyType,
};
use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, RuntimeMailboxMessage, RuntimeMailboxRegistrationOptions, SupervisorReplyRoute,
    SupervisorRequest, SupervisorRequestStatus, claim_next_supervisor_request, complete_supervisor_request,
    list_runtime_mailbox_messages, read_supervisor_request, register_runtime_mailbox_listener,
};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::core::tools::ask_questions::AskQuestionsTool;
use pi_coding_agent::supervisor::mail::send_supervisor_reply;
use pi_js_compat::abort::AbortController;
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_js_compat::{js_json as json, js_json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, oneshot};

type PanelSender = oneshot::Sender<Result<JsValue, JsString>>;
#[derive(Default)]
struct Ui {
    pending: Mutex<Vec<Option<PanelSender>>>,
    notifications: Mutex<Vec<JsValue>>,
    entered: Notify,
    notify_error: Option<pi_js_compat::callback_error::CallbackError>,
}
impl Ui {
    async fn wait_panels(&self, count: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.pending.lock().unwrap().len() < count {
                self.entered.notified().await;
            }
        })
        .await
        .expect("panel entry");
    }
    fn settle(&self, index: usize, answer: Result<JsValue, JsString>) {
        self.pending.lock().unwrap()[index]
            .take()
            .expect("pending panel")
            .send(answer)
            .expect("panel waiter");
    }
}
impl ExtensionUiContext for Ui {
    fn custom<'a>(
        &'a self,
        _: ExtensionUiCustomFactory,
        _: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<JsValue>, pi_js_compat::callback_error::CallbackError>> {
        Box::pin(async move {
            let (sender, receiver) = oneshot::channel();
            self.pending.lock().unwrap().push(Some(sender));
            self.entered.notify_one();
            receiver.await.expect("panel reply").map(Some).map_err(|reason| {
                pi_js_compat::callback_error::CallbackError::from_rejection(pi_js_compat::abort::AbortReason::Value(
                    JsValue::String(reason),
                ))
            })
        })
    }
    fn notify(
        &self,
        body: &JsString,
        kind: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        let kind = kind.map(|kind| match kind {
            NotifyType::Info => "info",
            NotifyType::Warning => "warning",
            NotifyType::Error => "error",
        });
        self.notifications
            .lock()
            .unwrap()
            .push(json!({"body":body,"kind":kind}));
        if let Some(error) = &self.notify_error {
            return Err(error.clone());
        }
        Ok(())
    }
}

struct PendingRpcQuestion {
    questions: Vec<ExtensionUiQuestion>,
    options: Option<ExtensionUiDialogOptions>,
    result: oneshot::Sender<ExtensionUiQuestionsResult>,
}

struct RpcQuestionUi {
    requests: mpsc::UnboundedSender<PendingRpcQuestion>,
    aborted_dialogs: AtomicUsize,
}

impl ExtensionUiContext for RpcQuestionUi {
    fn supports_questions(&self) -> bool {
        true
    }

    fn questions<'a>(
        &'a self,
        questions: &'a [ExtensionUiQuestion],
        options: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<ExtensionUiQuestionsResult, CallbackError>> {
        let (result, response) = oneshot::channel();
        let request = PendingRpcQuestion {
            questions: questions.to_vec(),
            options: options.cloned(),
            result,
        };
        let signal = options.and_then(|options| options.signal.clone());
        Box::pin(async move {
            self.requests
                .send(request)
                .map_err(|error| CallbackError::new(error.to_string()))?;
            let response = async { response.await.map_err(|error| CallbackError::new(error.to_string())) };
            let Some(signal) = signal else {
                return response.await;
            };
            let (abort_sender, abort_receiver) = oneshot::channel();
            let abort_sender = Arc::new(Mutex::new(Some(abort_sender)));
            let callback_sender = Arc::clone(&abort_sender);
            let subscription = signal.subscribe(move |_| {
                if let Some(sender) = callback_sender.lock().unwrap().take() {
                    let _ = sender.send(());
                }
            });
            let Ok(_subscription) = subscription else {
                return Ok(ExtensionUiQuestionsResult {
                    answers: JsObject::new(),
                    cancelled: true,
                });
            };
            tokio::select! {
                biased;
                _ = abort_receiver => {
                    self.aborted_dialogs.fetch_add(1, Ordering::SeqCst);
                    Ok(ExtensionUiQuestionsResult {
                        answers: JsObject::new(),
                        cancelled: true,
                    })
                }
                result = response => result,
            }
        })
    }
}

fn rpc_answers(question: &str, answer: &str) -> ExtensionUiQuestionsResult {
    let mut answers = JsObject::new();
    answers.insert(question.into(), JsValue::String(answer.into()));
    ExtensionUiQuestionsResult {
        answers,
        cancelled: false,
    }
}

async fn rpc_context(ui: Arc<RpcQuestionUi>, manager: Arc<Mutex<SessionManager>>) -> ExtensionContext {
    tool_context::TestContextBuilder::new("/repo", manager)
        .mode(ExtensionMode::Rpc)
        .ui(ui)
        .build()
        .await
        .1
}

fn supervisor_settings() -> Arc<Mutex<SettingsManager>> {
    let mut supervisor = JsObject::new();
    supervisor.insert("sessionId".into(), JsValue::String("supervisor-session".into()));
    let mut settings = JsObject::new();
    settings.insert("supervisor".into(), JsValue::Object(supervisor));
    Arc::new(Mutex::new(SettingsManager::in_memory(
        settings,
        SettingsManagerCreateOptions::default(),
    )))
}

fn write_queue_session(root: &std::path::Path, name: &str, id: &str) -> JsString {
    let path = root.join(name);
    let header = json!({"type":"session","version":3,"id":id,"timestamp":"2026-10-24T00:00:00.000Z","cwd":"/repo"});
    std::fs::write(&path, format!("{}\n", js_json::stringify_lossless(&header))).unwrap();
    pi_js_compat::node_fs::decode_node_path(path.as_os_str())
}

#[tokio::test]
async fn rpc_ask_questions_uses_questions_ui_with_tool_options_and_preserves_preview() {
    let root = tempfile::tempdir().unwrap();
    let session_path = write_queue_session(root.path(), "rpc.jsonl", "rpc-session");
    let manager = Arc::new(Mutex::new(
        SessionManager::open(&session_path, None, Some(&JsString::from("/repo"))).unwrap(),
    ));
    let (sender, mut requests) = mpsc::unbounded_channel();
    let ui = Arc::new(RpcQuestionUi {
        requests: sender,
        aborted_dialogs: AtomicUsize::new(0),
    });
    let context = tool_context::TestContextBuilder::new("/repo", manager)
        .mode(ExtensionMode::Rpc)
        .ui(ui)
        .build()
        .await
        .1;
    let params = json!({
        "blocking": true,
        "questions": [{
            "question":"Which build?",
            "header":"Build",
            "options":[
                {"label":"Debug","description":"Fast","preview":"-g"},
                {"label":"Release"}
            ],
            "multiSelect":false
        }],
        "metadata":{"origin":"fixture"}
    });
    let tool = tokio::spawn(async move {
        AskQuestionsTool::new()
            .execute("rpc-tool-42".into(), params, None, None, Some(context), None)
            .await
    });

    let request = tokio::time::timeout(Duration::from_secs(1), requests.recv())
        .await
        .expect("RPC question request")
        .expect("RPC UI channel remains open");
    let options = request.options.as_ref().expect("question options");
    assert_eq!(options.blocking, Some(true));
    assert_eq!(options.tool_call_id.as_ref(), Some(&JsString::from("rpc-tool-42")));
    assert_eq!(
        serde_json::to_value(&request.questions).unwrap(),
        serde_json::json!([{
            "question":"Which build?",
            "header":"Build",
            "options":[
                {"label":"Debug","description":"Fast","preview":"-g"},
                {"label":"Release"}
            ],
            "multiSelect":false
        }])
    );
    let answers = json!({"Which build?":"Debug"}).as_object().unwrap().clone();
    request
        .result
        .send(ExtensionUiQuestionsResult {
            answers,
            cancelled: false,
        })
        .unwrap();
    let result = tool.await.unwrap().unwrap();
    assert_eq!(result.is_error, None);
    assert_eq!(
        result.details.as_ref().unwrap()["answers"]["Which build?"]
            .as_string()
            .unwrap()
            .to_utf8()
            .unwrap(),
        "Debug"
    );
    assert_eq!(
        result.details.as_ref().unwrap()["metadata"]["origin"]
            .as_string()
            .unwrap()
            .to_utf8()
            .unwrap(),
        "fixture"
    );
}

#[tokio::test]
async fn rpc_ask_questions_keeps_dialog_requests_fifo_per_ui() {
    let root = tempfile::tempdir().unwrap();
    let session_path = write_queue_session(root.path(), "rpc-fifo.jsonl", "rpc-fifo-session");
    let manager = Arc::new(Mutex::new(
        SessionManager::open(&session_path, None, Some(&JsString::from("/repo"))).unwrap(),
    ));
    let (sender, mut requests) = mpsc::unbounded_channel();
    let ui = Arc::new(RpcQuestionUi {
        requests: sender,
        aborted_dialogs: AtomicUsize::new(0),
    });
    let context = rpc_context(ui.clone(), manager).await;
    let first = tokio::spawn({
        let context = context.clone();
        async move {
            AskQuestionsTool::new()
                .execute(
                    "rpc-first".into(),
                    json!({"blocking":true,"questions":[{"question":"First?"}]}),
                    None,
                    None,
                    Some(context),
                    None,
                )
                .await
        }
    });
    let second = tokio::spawn(async move {
        AskQuestionsTool::new()
            .execute(
                "rpc-second".into(),
                json!({"blocking":true,"questions":[{"question":"Second?"}]}),
                None,
                None,
                Some(context),
                None,
            )
            .await
    });

    let first_request = tokio::time::timeout(Duration::from_secs(1), requests.recv())
        .await
        .expect("first RPC question request")
        .expect("RPC UI channel remains open");
    assert_eq!(first_request.questions[0]["question"], json!("First?"));
    assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    first_request.result.send(rpc_answers("First?", "one")).unwrap();

    let second_request = tokio::time::timeout(Duration::from_secs(1), requests.recv())
        .await
        .expect("second RPC question request after first settlement")
        .expect("RPC UI channel remains open");
    assert_eq!(second_request.questions[0]["question"], json!("Second?"));
    assert_eq!(
        second_request
            .options
            .as_ref()
            .and_then(|options| options.tool_call_id.as_ref()),
        Some(&JsString::from("rpc-second"))
    );
    second_request.result.send(rpc_answers("Second?", "two")).unwrap();

    assert_eq!(first.await.unwrap().unwrap().is_error, None);
    assert_eq!(second.await.unwrap().unwrap().is_error, None);
}

#[tokio::test]
async fn rpc_ask_questions_tool_abort_dismisses_the_open_dialog() {
    let root = tempfile::tempdir().unwrap();
    let session_path = write_queue_session(root.path(), "rpc-abort.jsonl", "rpc-abort-session");
    let manager = Arc::new(Mutex::new(
        SessionManager::open(&session_path, None, Some(&JsString::from("/repo"))).unwrap(),
    ));
    let (sender, mut requests) = mpsc::unbounded_channel();
    let ui = Arc::new(RpcQuestionUi {
        requests: sender,
        aborted_dialogs: AtomicUsize::new(0),
    });
    let context = rpc_context(ui.clone(), manager).await;
    let controller = AbortController::new();
    let signal = controller.signal();
    let task = tokio::spawn(async move {
        AskQuestionsTool::new()
            .execute(
                "rpc-abort".into(),
                json!({"blocking":true,"questions":[{"question":"Continue?"}]}),
                Some(signal),
                None,
                Some(context),
                None,
            )
            .await
    });
    let request = tokio::time::timeout(Duration::from_secs(1), requests.recv())
        .await
        .expect("RPC question request")
        .expect("RPC UI channel remains open");
    assert!(
        request
            .options
            .as_ref()
            .and_then(|options| options.signal.as_ref())
            .is_some()
    );
    controller.abort(None);
    let result = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("aborted RPC question tool settles")
        .unwrap()
        .unwrap();
    assert_eq!(result.details.as_ref().unwrap()["cancelled"], json!(true));
    assert_eq!(ui.aborted_dialogs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn rpc_nonblocking_question_forwards_options_and_delivers_the_answer() {
    let root = tempfile::tempdir().unwrap();
    let session_path = write_queue_session(root.path(), "rpc-queued.jsonl", "rpc-queued-session");
    let db = pi_js_compat::node_fs::decode_node_path(root.path().join("rpc-control.sqlite").as_os_str());
    list_runtime_mailbox_messages(&db).unwrap();
    let manager = Arc::new(Mutex::new(
        SessionManager::open(&session_path, None, Some(&JsString::from("/repo"))).unwrap(),
    ));
    let (sender, mut requests) = mpsc::unbounded_channel();
    let ui = Arc::new(RpcQuestionUi {
        requests: sender,
        aborted_dialogs: AtomicUsize::new(0),
    });
    let context = tool_context::TestContextBuilder::new("/repo", manager)
        .mode(ExtensionMode::Rpc)
        .ui(ui)
        .control_db_path(db.clone())
        .build()
        .await
        .1;
    let result = AskQuestionsTool::new()
        .execute(
            "rpc-queued".into(),
            json!({"blocking":false,"questions":[{"question":"Color?"}]}),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.details.as_ref().unwrap()["queued"], json!(true));
    let request = tokio::time::timeout(Duration::from_secs(1), requests.recv())
        .await
        .expect("RPC question request")
        .expect("RPC UI channel remains open");
    assert_eq!(
        request.options.as_ref().and_then(|options| options.blocking),
        Some(false)
    );
    assert_eq!(
        request
            .options
            .as_ref()
            .and_then(|options| options.tool_call_id.as_ref()),
        Some(&JsString::from("rpc-queued"))
    );
    request.result.send(rpc_answers("Color?", "blue")).unwrap();
    let messages = wait_messages(&db, 1).await;
    assert!(
        messages[0]
            .body
            .starts_with("User answered questions (request rpc-queued):")
    );
    assert_eq!(messages[0].recipient.session_id, "rpc-queued-session");
}

#[tokio::test]
async fn rpc_supervisor_answer_wins_and_aborts_the_open_question_dialog() {
    let root = tempfile::tempdir().unwrap();
    let private_kb = root.path().join("private-kb");
    std::fs::create_dir(&private_kb).unwrap();
    let _private_kb = RpcPrivateKbEnv::set(&private_kb).await;
    let session_path = write_queue_session(root.path(), "rpc-supervisor.jsonl", "rpc-supervisor-session");
    let db = pi_js_compat::node_fs::decode_node_path(root.path().join("rpc-supervisor.sqlite").as_os_str());
    list_runtime_mailbox_messages(&db).unwrap();
    let session_id = JsString::from("rpc-supervisor-session");
    register_question_reply_listener(&db, &session_id);
    let manager = Arc::new(Mutex::new(
        SessionManager::open(
            &session_path,
            None,
            Some(&JsString::from(root.path().to_str().unwrap())),
        )
        .unwrap(),
    ));
    let (sender, mut requests) = mpsc::unbounded_channel();
    let ui = Arc::new(RpcQuestionUi {
        requests: sender,
        aborted_dialogs: AtomicUsize::new(0),
    });
    let context = tool_context::TestContextBuilder::new(root.path().to_str().expect("test root is Unicode"), manager)
        .mode(ExtensionMode::Rpc)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .settings_manager(supervisor_settings())
        .build()
        .await
        .1;
    let tool = tokio::spawn(async move {
        AskQuestionsTool::new()
            .execute(
                "rpc-supervisor-question".into(),
                json!({"blocking":true,"questions":[{"question":"Which build?"}]}),
                None,
                None,
                Some(context),
                None,
            )
            .await
    });
    let dialog = tokio::time::timeout(Duration::from_secs(1), requests.recv())
        .await
        .expect("RPC question dialog")
        .expect("RPC UI channel remains open");
    let supervisor_request = wait_for_supervisor_question(&db).await;
    assert_eq!(supervisor_request.status, SupervisorRequestStatus::Claimed);
    let response = json!({"kind":"answer","answers":{"Which build?":{"answer":"Release","reason":"artifact"}}});
    answer_supervisor_question(&db, &supervisor_request, &response);

    let result = tokio::time::timeout(Duration::from_secs(5), tool)
        .await
        .expect("Supervisor answer settles the RPC question")
        .unwrap()
        .unwrap();
    let details = result.details.unwrap();
    assert_eq!(
        details["answers"]["Which build?"],
        json!("Release (Supervisor: artifact)")
    );
    assert_eq!(details["answeredBy"], json!("supervisor"));
    assert_eq!(ui.aborted_dialogs.load(Ordering::SeqCst), 1);
    assert_eq!(
        read_supervisor_request(&db, supervisor_request.id)
            .unwrap()
            .unwrap()
            .status,
        SupervisorRequestStatus::Completed
    );
    drop(dialog);
}

#[test]
fn queued_notification_throw_reaches_the_outer_catch_without_enqueuing_its_failure_body() {
    let root = tempfile::tempdir().unwrap();
    let first = write_queue_session(root.path(), "first.jsonl", "initial-session");
    let second = write_queue_session(root.path(), "second.jsonl", "next-session");
    let raw = JsString::from_utf16(vec![0xd800]);
    let question = JsString::from("Question-") + &raw;
    let mut answers = pi_js_compat::js_json::JsObject::new();
    answers.insert(question.clone(), JsValue::String(JsString::from("answer-") + &raw));
    let mut request = json!({"id":1,"db":pi_js_compat::node_fs::decode_node_path(root.path().join("source.sqlite").as_os_str()),"sessionFile":first,"nextSessionFile":second,"question":question,"metadata":{"raw":raw},"reason":raw,"notifyError":JsString::from_utf16(vec![0xdfff]),"answer":{"answers":JsValue::Object(answers),"cancelled":false}});
    let mut oracle = oracle::TsOracle::spawn(
        "question-notify-throw-oracle.ts",
        "packages/coding-agent/src/core/tools/ask-questions.ts",
    );
    let expected = oracle.request(&request);
    assert_eq!(expected["ok"], json!(true), "{expected:?}");
    assert_eq!(expected["output"]["beforeSecondCount"], json!(0));
    request["db"] = json!(pi_js_compat::node_fs::decode_node_path(
        root.path().join("native.sqlite").as_os_str()
    ));
    let stderr = root.path().join("native.stderr");
    request["stderrPath"] = json!(pi_js_compat::node_fs::decode_node_path(stderr.as_os_str()));
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "queued_notify_throw_probe", "--ignored", "--nocapture"])
        .env("PI_NOTIFY_THROW_REQUEST", js_json::stringify_lossless(&request))
        .stderr(std::fs::File::create(&stderr).unwrap())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", std::fs::read_to_string(&stderr).unwrap());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let record = stdout
        .lines()
        .find_map(|line| line.strip_prefix("NATIVE_QUEUE_RESULT="))
        .expect("child queue result");
    let mut actual = js_json::parse_lossless(record).unwrap();
    actual["consoleLines"] = json!(std::fs::read_to_string(&stderr).unwrap().lines().collect::<Vec<_>>());
    assert_eq!(actual, expected["output"]);
}

#[tokio::test]
#[ignore = "explicit private child probe capturing the outer delivery catch stderr"]
async fn queued_notify_throw_probe() {
    use pi_js_compat::{abort::AbortReason, callback_error::CallbackError};
    let request =
        js_json::parse_lossless(std::env::var("PI_NOTIFY_THROW_REQUEST").expect("private probe request")).unwrap();
    let path = request["sessionFile"].as_string().unwrap();
    let manager = Arc::new(Mutex::new(
        SessionManager::open(path, None, Some(&JsString::from("/repo"))).unwrap(),
    ));
    let db = request["db"].as_string().unwrap();
    list_runtime_mailbox_messages(db).unwrap();
    let ui = Arc::new(Ui {
        notify_error: Some(CallbackError::from_rejection(AbortReason::Value(
            request["notifyError"].clone(),
        ))),
        ..Default::default()
    });
    let context = tool_context::TestContextBuilder::new("/repo", manager.clone())
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db.clone())
        .build()
        .await
        .1;
    let params =
        json!({"blocking":false,"questions":[{"question":request["question"]}],"metadata":request["metadata"]});
    let mut queued = Vec::new();
    for id in ["one", "two"] {
        queued.push(
            AskQuestionsTool::new()
                .execute(id.into(), params.clone(), None, None, Some(context.clone()), None)
                .await
                .unwrap(),
        );
    }
    ui.wait_panels(1).await;
    manager
        .lock()
        .unwrap()
        .set_session_file(request["nextSessionFile"].as_string().unwrap())
        .unwrap();
    ui.settle(0, Err(request["reason"].as_string().unwrap().clone()));
    ui.wait_panels(2).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if std::fs::read_to_string(request["stderrPath"].as_string().unwrap().to_utf8().unwrap())
                .unwrap()
                .contains("Failed question delivery handler (request one):")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("outer delivery catch log");
    let before = list_runtime_mailbox_messages(db).unwrap().len();
    ui.settle(1, Ok(request["answer"].clone()));
    let messages=wait_messages(db,1).await.into_iter().map(|message|json!({"id":message.id,"recipient":message.recipient,"sender":message.sender,"kind":message.kind,"body":message.body,"storeRef":message.store_ref,"status":message.status})).collect::<Vec<_>>();
    let actual = json!({"queued":queued,"notifications":ui.notifications.lock().unwrap().clone(),"entered":ui.pending.lock().unwrap().len(),"beforeSecondCount":before,"messages":messages});
    println!("NATIVE_QUEUE_RESULT={}", js_json::stringify_lossless(&actual));
}

async fn wait_notifications(ui: &Ui) -> Vec<JsValue> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let messages = ui.notifications.lock().unwrap().clone();
            if !messages.is_empty() {
                return messages;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("question error notification")
}

#[tokio::test]
async fn durable_enqueue_failure_keeps_the_queued_result_and_notifies_with_the_frozen_error() {
    let root = tempfile::tempdir().unwrap();
    let session = root.path().join("session.jsonl");
    std::fs::write(&session, "{\"type\":\"session\",\"version\":3,\"id\":\"initial-session\",\"timestamp\":\"2026-10-24T00:00:00.000Z\",\"cwd\":\"/repo\"}\n").unwrap();
    let session = pi_js_compat::node_fs::decode_node_path(session.as_os_str());
    let db_path = root.path().join("unopenable-database");
    std::fs::create_dir(&db_path).unwrap();
    let db = pi_js_compat::node_fs::decode_node_path(db_path.as_os_str());
    let answer = json!({"answers":{"Question?":"answer"},"cancelled":false});
    let mut oracle = oracle::TsOracle::spawn(
        "question-queue-oracle.ts",
        "packages/coding-agent/src/core/tools/ask-questions.ts",
    );
    let expected=oracle.request(&json!({"id":1,"operation":"delivery-error","db":db,"sessionFile":session,"nextSessionFile":session,"question":"Question?","answer":answer}));
    assert_eq!(expected["ok"], json!(true), "{expected:?}");
    let manager = Arc::new(Mutex::new(
        SessionManager::open(&session, None, Some(&JsString::from("/repo"))).unwrap(),
    ));
    let ui = Arc::new(Ui::default());
    let context = tool_context::TestContextBuilder::new("/repo", manager)
        .mode(ExtensionMode::Tui)
        .ui(ui.clone())
        .control_db_path(db)
        .build()
        .await
        .1;
    let result = AskQuestionsTool::new()
        .execute(
            "failure".into(),
            json!({"blocking":false,"questions":[{"question":"Question?"}]}),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .unwrap();
    ui.wait_panels(1).await;
    ui.settle(0, Ok(answer));
    let notifications = wait_notifications(&ui).await;
    let actual = json!({"queued":[result],"notifications":notifications,"entered":ui.pending.lock().unwrap().len()});
    assert_eq!(actual, expected["output"]);
}

static RPC_SUPERVISOR_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct RpcPrivateKbEnv {
    previous: Option<JsString>,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

impl RpcPrivateKbEnv {
    async fn set(path: &std::path::Path) -> Self {
        let lock = RPC_SUPERVISOR_ENV_LOCK.lock().await;
        let previous = pi_js_compat::process_env::get_native("PI_KB_DIR");
        let path = path.to_str().expect("test KB path is Unicode");
        pi_js_compat::process_env::set("PI_KB_DIR", path);
        Self { previous, _lock: lock }
    }
}

impl Drop for RpcPrivateKbEnv {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            pi_js_compat::process_env::set("PI_KB_DIR", &previous.to_utf8().expect("previous KB path is Unicode"));
        } else {
            pi_js_compat::process_env::remove("PI_KB_DIR");
        }
    }
}

fn register_question_reply_listener(db: &JsString, session_id: &JsString) {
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

async fn wait_for_supervisor_question(db: &JsString) -> SupervisorRequest {
    let claim_token = JsString::from("rpc-supervisor-worker");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(request) = claim_next_supervisor_request(db, &claim_token).unwrap() {
                return request;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Supervisor question request arrived")
}

fn answer_supervisor_question(db: &JsString, request: &SupervisorRequest, response: &JsValue) {
    let claim_token = request.claim_token.as_ref().expect("claimed Supervisor request");
    complete_supervisor_request(db, request.id, claim_token, response).unwrap();
    let route: SupervisorReplyRoute = js_json::from_value(request.reply_to.as_ref().expect("reply route")).unwrap();
    let mut reply = JsObject::new();
    reply.insert("requestKind".into(), JsValue::String("question".into()));
    reply.insert("response".into(), response.clone());
    send_supervisor_reply(db, &"supervisor-session".into(), &route, &reply).unwrap();
}

async fn wait_messages(db: &JsString, count: usize) -> Vec<RuntimeMailboxMessage> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let messages = list_runtime_mailbox_messages(db).unwrap();
            if messages.len() == count {
                return messages;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("durable question replies")
}

#[tokio::test]
async fn queued_failure_and_next_answer_keep_the_captured_session_after_a_live_switch() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first.jsonl");
    let second = root.path().join("second.jsonl");
    for (path, id) in [(&first, "initial-session"), (&second, "next-session")] {
        let header = json!({"type":"session","version":3,"id":id,"timestamp":"2026-10-24T00:00:00.000Z","cwd":"/repo"});
        std::fs::write(path, format!("{}\n", js_json::stringify_lossless(&header))).unwrap();
    }
    let first = pi_js_compat::node_fs::decode_node_path(first.as_os_str());
    let second = pi_js_compat::node_fs::decode_node_path(second.as_os_str());
    let directory = pi_js_compat::node_fs::decode_node_path(root.path().as_os_str());
    let raw = JsString::from_utf16(vec![0xd800]);
    let question = JsString::from("Question-") + &raw;
    let reason = JsString::from("failed-") + &raw;
    let metadata = json!({"raw":raw,"nested":[true,null]});
    let mut answers = pi_js_compat::js_json::JsObject::new();
    answers.insert(question.clone(), JsValue::String(JsString::from("answer-") + &raw));
    let answer = json!({"answers":JsValue::Object(answers),"cancelled":false});
    let params = json!({"blocking":false,"questions":[{"question":question}],"metadata":metadata});
    let mut oracle = oracle::TsOracle::spawn(
        "question-queue-oracle.ts",
        "packages/coding-agent/src/core/tools/ask-questions.ts",
    );
    for (index, agent) in [None, Some(JsString::default()), Some(JsString::from("child"))]
        .into_iter()
        .enumerate()
    {
        let source_db =
            pi_js_compat::node_fs::decode_node_path(root.path().join(format!("source-{index}.sqlite")).as_os_str());
        let db =
            pi_js_compat::node_fs::decode_node_path(root.path().join(format!("native-{index}.sqlite")).as_os_str());
        let expected=oracle.request(&json!({"id":1,"db":source_db,"sessionFile":first,"nextSessionFile":second,"agentId":agent,"question":question,"metadata":metadata,"reason":reason,"answer":answer}));
        assert_eq!(expected["ok"], json!(true), "{expected:?}");
        let manager = Arc::new(Mutex::new(
            SessionManager::open(&first, Some(&directory), Some(&JsString::from("/repo"))).unwrap(),
        ));
        let ui = Arc::new(Ui::default());
        let mut builder = tool_context::TestContextBuilder::new("/repo", manager.clone())
            .mode(ExtensionMode::Tui)
            .ui(ui.clone())
            .control_db_path(db.clone());
        if let Some(agent) = agent {
            builder = builder.agent_id(agent);
        }
        let context = builder.build().await.1;
        list_runtime_mailbox_messages(&db).unwrap();
        let mut queued = Vec::new();
        for id in ["one", "two"] {
            queued.push(
                js_json::to_value(
                    &AskQuestionsTool::new()
                        .execute(id.into(), params.clone(), None, None, Some(context.clone()), None)
                        .await
                        .unwrap(),
                )
                .unwrap(),
            );
        }
        ui.wait_panels(1).await;
        assert_eq!(
            ui.pending.lock().unwrap().len(),
            1,
            "second panel must wait for first settlement"
        );
        manager.lock().unwrap().set_session_file(&second).unwrap();
        assert_eq!(manager.lock().unwrap().get_session_id(), "next-session");
        ui.settle(0, Err(reason.clone()));
        ui.wait_panels(2).await;
        wait_messages(&db, 1).await;
        ui.settle(1, Ok(answer.clone()));
        let messages=wait_messages(&db,2).await.into_iter().map(|message|json!({"id":message.id,"recipient":message.recipient,"sender":message.sender,"kind":message.kind,"body":message.body,"storeRef":message.store_ref,"status":message.status})).collect::<Vec<_>>();
        let actual = json!({"queued":queued,"notifications":ui.notifications.lock().unwrap().clone(),"entered":ui.pending.lock().unwrap().len(),"messages":messages});
        assert_eq!(actual, expected["output"], "recipient case {index}");
    }
}

// Shared support is compiled once per integration target.
#[path = "support/oracle.rs"]
pub mod shared_oracle;
#[path = "support/tool_context.rs"]
pub mod shared_tool_context;
