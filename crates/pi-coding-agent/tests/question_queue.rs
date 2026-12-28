use crate::shared_tool_context as tool_context;

use pi_ai::request::BoxFuture;
use pi_coding_agent::core::extensions::types::{
    ContextTool, ExtensionContext, ExtensionMode, ExtensionUiContext, ExtensionUiDialogOptions, ExtensionUiQuestion,
    ExtensionUiQuestionsResult,
};
use pi_coding_agent::core::session_control_db::{
    QuestionAnswerImage, RuntimeMailboxAddress, RuntimeMailboxMessage, RuntimeMailboxRegistrationOptions,
    SupervisorReplyRoute, SupervisorRequest, SupervisorRequestStatus, claim_next_supervisor_request,
    complete_supervisor_request, list_runtime_mailbox_messages, read_supervisor_request,
    register_runtime_mailbox_listener,
};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::core::tools::ask_questions::{AskQuestionsTool, create_manage_questions_tool_definition};
use pi_coding_agent::supervisor::mail::send_supervisor_reply;
use pi_js_compat::abort::AbortController;
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_js_compat::{js_json as json, js_json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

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
                    images: Vec::new(),
                });
            };
            // Like the RPC dialog broker: a response that arrived before the dismissal wins.
            tokio::select! {
                biased;
                result = response => result,
                _ = abort_receiver => {
                    self.aborted_dialogs.fetch_add(1, Ordering::SeqCst);
                    Ok(ExtensionUiQuestionsResult {
                        answers: JsObject::new(),
                        cancelled: true,
                        images: Vec::new(),
                    })
                }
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
        images: Vec::new(),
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
            images: Vec::new(),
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

struct QueuedQuestions {
    _root: tempfile::TempDir,
    db: JsString,
    ui: Arc<RpcQuestionUi>,
    requests: mpsc::UnboundedReceiver<PendingRpcQuestion>,
    context: ExtensionContext,
}

impl QueuedQuestions {
    /// Queues one nonblocking question per request ID in a new session named `session_id`.
    async fn new(session_id: &str, request_ids: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let session_path = write_queue_session(root.path(), "session.jsonl", session_id);
        let db = pi_js_compat::node_fs::decode_node_path(root.path().join("control.sqlite").as_os_str());
        list_runtime_mailbox_messages(&db).unwrap();
        let manager = SessionManager::open(&session_path, None, Some(&JsString::from("/repo"))).unwrap();
        let (sender, requests) = mpsc::unbounded_channel();
        let ui = Arc::new(RpcQuestionUi {
            requests: sender,
            aborted_dialogs: AtomicUsize::new(0),
        });
        let context = tool_context::TestContextBuilder::new("/repo", Arc::new(Mutex::new(manager)))
            .mode(ExtensionMode::Rpc)
            .ui(ui.clone())
            .control_db_path(db.clone())
            .build()
            .await
            .1;
        for request_id in request_ids {
            let params = json!({"blocking":false,"questions":[{"question":"Color?"}]});
            AskQuestionsTool::new()
                .execute((*request_id).into(), params, None, None, Some(context.clone()), None)
                .await
                .unwrap();
        }
        Self {
            _root: root,
            db,
            ui,
            requests,
            context,
        }
    }

    async fn next_dialog(&mut self) -> PendingRpcQuestion {
        tokio::time::timeout(Duration::from_secs(1), self.requests.recv())
            .await
            .expect("RPC question request")
            .expect("RPC UI channel remains open")
    }

    async fn manage(&self, params: JsValue) -> Result<JsValue, String> {
        let execute = create_manage_questions_tool_definition().execute;
        let call = execute("manage".into(), params, None, None, Some(self.context.clone()));
        tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .expect("manage_questions settles")
            .map(|result| result.details.unwrap())
            .map_err(|error| error.to_string())
    }

    async fn withdraw(&self, request_id: &str) -> Result<JsValue, String> {
        self.manage(json!({"action":"withdraw","requestId":request_id})).await
    }

    async fn open_ids(&self) -> Vec<String> {
        let details = self.manage(json!({"action":"list"})).await.unwrap();
        let open = details["openQuestions"].as_array().unwrap();
        open.iter()
            .map(|question| question["requestId"].as_string().unwrap().to_utf8().unwrap())
            .collect()
    }
}

#[tokio::test]
async fn an_agent_withdraws_a_shown_and_a_waiting_question_without_inbox_mail() {
    let mut queued = QueuedQuestions::new("withdraw-session", &["shown", "waiting", "kept"]).await;
    let shown = queued.next_dialog().await;
    assert_eq!(queued.open_ids().await, ["shown", "waiting", "kept"]);

    let waiting = queued.withdraw("waiting").await.unwrap();
    assert_eq!(waiting, json!({"withdrawn":true,"requestId":"waiting"}));
    assert_eq!(queued.ui.aborted_dialogs.load(Ordering::SeqCst), 0);
    queued.withdraw("shown").await.unwrap();
    assert_eq!(queued.ui.aborted_dialogs.load(Ordering::SeqCst), 1);
    assert_eq!(queued.open_ids().await, ["kept"]);
    drop(shown);

    let kept = queued.next_dialog().await;
    let tool_call_id = kept.options.as_ref().and_then(|options| options.tool_call_id.clone());
    assert_eq!(tool_call_id, Some("kept".into()), "a withdrawn question is never shown");
    kept.result.send(rpc_answers("Color?", "blue")).unwrap();
    let messages = wait_messages(&queued.db, 1).await;
    assert!(messages[0].body.starts_with("User answered questions (request kept):"));
    let repeated = queued.withdraw("shown").await.unwrap_err();
    assert!(
        repeated.contains("no open question with request ID shown"),
        "{repeated}"
    );
}

#[tokio::test]
async fn withdrawal_after_the_user_answered_fails_and_the_answer_still_arrives() {
    let mut queued = QueuedQuestions::new("answered-session", &["answered"]).await;
    let dialog = queued.next_dialog().await;
    dialog.result.send(rpc_answers("Color?", "blue")).unwrap();
    // The dialog accepted the answer, but the question task has not run yet.
    let error = queued.withdraw("answered").await.unwrap_err();
    assert!(error.contains("already answered"), "{error}");
    let messages = wait_messages(&queued.db, 1).await;
    assert!(messages[0].body.contains("blue"), "{:?}", messages[0].body);
}

#[tokio::test]
async fn an_agent_cannot_list_or_withdraw_a_question_of_another_session() {
    let mut owner = QueuedQuestions::new("owner-session", &["owned"]).await;
    let _dialog = owner.next_dialog().await;
    let other = QueuedQuestions::new("other-session", &[]).await;
    assert!(other.open_ids().await.is_empty());
    let error = other.withdraw("owned").await.unwrap_err();
    assert!(error.contains("no open question with request ID owned"), "{error}");
    assert_eq!(owner.open_ids().await, ["owned"]);
    assert_eq!(owner.ui.aborted_dialogs.load(Ordering::SeqCst), 0);
}

struct RejectingQueuedUi {
    calls: AtomicUsize,
    notifications: mpsc::UnboundedSender<(JsString, Option<pi_coding_agent::core::extensions::types::NotifyType>)>,
}

impl ExtensionUiContext for RejectingQueuedUi {
    fn supports_questions(&self) -> bool {
        true
    }
    fn questions<'a>(
        &'a self,
        _: &'a [ExtensionUiQuestion],
        _: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<ExtensionUiQuestionsResult, CallbackError>> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if call == 0 {
                Err(CallbackError::new("dialog rejected"))
            } else {
                Ok(rpc_answers("Color?", "blue"))
            }
        })
    }
    fn notify(
        &self,
        body: &JsString,
        kind: Option<pi_coding_agent::core::extensions::types::NotifyType>,
    ) -> Result<(), CallbackError> {
        self.notifications.send((body.clone(), kind)).unwrap();
        Err(CallbackError::from_rejection(pi_js_compat::abort::AbortReason::Value(
            json!({"notice":"raw rejection","code":42}),
        )))
    }
}

#[test]
fn queued_notification_rejection_logs_raw_error_without_failure_mailbox() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "queued_notification_rejection_probe",
            "--ignored",
            "--nocapture",
        ])
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        output.status.success(),
        "{stderr}\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        stderr
            .lines()
            .any(|line| line
                == "Failed question delivery handler (request rejected): { notice: 'raw rejection', code: 42 }"),
        "{stderr}"
    );
}

#[tokio::test]
#[ignore = "private subprocess captures outer delivery catch"]
async fn queued_notification_rejection_probe() {
    use pi_coding_agent::core::extensions::types::NotifyType;
    let root = tempfile::tempdir().unwrap();
    let session_path = write_queue_session(root.path(), "queued.jsonl", "queued-session");
    let db = pi_js_compat::node_fs::decode_node_path(root.path().join("control.sqlite").as_os_str());
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
    let manager = Arc::new(Mutex::new(
        SessionManager::open(&session_path, None, Some(&"/repo".into())).unwrap(),
    ));
    let (notifications, mut notices) = mpsc::unbounded_channel();
    let context = tool_context::TestContextBuilder::new("/repo", manager)
        .mode(ExtensionMode::Rpc)
        .ui(Arc::new(RejectingQueuedUi {
            calls: AtomicUsize::new(0),
            notifications,
        }))
        .control_db_path(db.clone())
        .build()
        .await
        .1;
    let params = json!({"blocking":false,"questions":[{"question":"Color?"}]});
    let first = AskQuestionsTool::new()
        .execute(
            "rejected".into(),
            params.clone(),
            None,
            None,
            Some(context.clone()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(first.details.unwrap()["queued"], json!(true));
    let (body, kind) = tokio::time::timeout(Duration::from_secs(5), notices.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(body, "Questions failed (request rejected): dialog rejected");
    assert!(matches!(kind, Some(NotifyType::Error)));
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
    let second = AskQuestionsTool::new()
        .execute("successful".into(), params, None, None, Some(context), None)
        .await
        .unwrap();
    assert_eq!(second.details.unwrap()["queued"], json!(true));
    let messages = wait_messages(&db, 1).await;
    assert_eq!(messages[0].recipient.session_id, "queued-session");
    assert_eq!(
        messages[0].body,
        "User answered questions (request successful):\n- Color? → blue"
    );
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

#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/tool_context.rs"]
pub mod shared_tool_context;

#[tokio::test]
async fn rpc_other_answer_image_reaches_tool_result() {
    let root = tempfile::tempdir().unwrap();
    let session_path = write_queue_session(root.path(), "rpc-image.jsonl", "rpc-image-session");
    let manager = Arc::new(Mutex::new(
        SessionManager::open(&session_path, None, Some(&JsString::from("/repo"))).unwrap(),
    ));
    let (sender, mut requests) = mpsc::unbounded_channel();
    let ui = Arc::new(RpcQuestionUi {
        requests: sender,
        aborted_dialogs: AtomicUsize::new(0),
    });
    let context = rpc_context(ui.clone(), manager).await;
    let tool = tokio::spawn(async move {
        AskQuestionsTool::new()
            .execute(
                "rpc-other-image".into(),
                json!({"blocking":true,"questions":[{"question":"Describe the issue?","options":[{"label":"Crash"},{"label":"Slow"}]}]}),
                None,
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
    // Desktop answers with Other plus a pasted screenshot.
    let mut answers = JsObject::new();
    answers.insert("Describe the issue?".into(), JsValue::String("crash [image 1]".into()));
    let image = QuestionAnswerImage {
        question: "Describe the issue?".into(),
        mime_type: "image/png".into(),
        data: "iVBORw==".into(),
    };
    let expected = image.content();
    request
        .result
        .send(ExtensionUiQuestionsResult {
            answers,
            cancelled: false,
            images: vec![image],
        })
        .unwrap();
    let result = tool.await.unwrap().unwrap();
    assert_eq!(result.is_error, None);
    // Blocking results carry images as content blocks; details keep answers/cancelled
    // (panel_result_to_value shape) and must not gain an images field.
    assert!(
        result.details.as_ref().unwrap().get("images").is_none(),
        "blocking details must not carry images: {result:?}"
    );
    assert!(
        result
            .content
            .contains(&pi_ai::types::TextOrImageContent::Image(expected)),
        "image must be forwarded as image content: {result:?}"
    );
}

#[tokio::test]
async fn questions_carry_checked_pictures_as_absolute_paths() {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    let root = tempfile::tempdir().unwrap();
    let cwd = JsString::from(root.path().to_str().unwrap());
    std::fs::write(root.path().join("page.png"), PNG).unwrap();
    std::fs::write(root.path().join("dark.gif"), b"GIF89a").unwrap();
    std::fs::write(root.path().join("notes.png"), b"text").unwrap();
    let large = std::fs::File::create(root.path().join("large.png")).unwrap();
    large.set_len(20 * 1024 * 1024 + 1).unwrap();
    let (sender, mut requests) = mpsc::unbounded_channel();
    let ui = Arc::new(RpcQuestionUi {
        requests: sender,
        aborted_dialogs: AtomicUsize::new(0),
    });
    let context = tool_context::TestContextBuilder::new(cwd.clone(), tool_context::in_memory_session(cwd, "pictures"))
        .mode(ExtensionMode::Rpc)
        .ui(ui)
        .build()
        .await
        .1;
    let ask = |question_image: &str, option_image: &str| {
        let params = json!({"blocking":true,"questions":[{"question":"Which page?","image":question_image,
            "options":[{"label":"Dark","image":option_image},{"label":"Light"}]}]});
        AskQuestionsTool::new().execute("pictures".into(), params, None, None, Some(context.clone()), None)
    };

    for (path, cause) in [
        ("missing.png", "No such file"),
        ("notes.png", "not a PNG, JPEG, GIF or WebP file"),
        ("large.png", "the limit is 20971520 bytes"),
        (".", "not a regular file"),
    ] {
        let error = ask("page.png", path).await.unwrap_err().to_string();
        assert!(
            error.contains("Cannot show the picture") && error.contains(cause),
            "{error}"
        );
    }
    assert!(requests.try_recv().is_err(), "a wrong picture asks nothing");

    let dark = root.path().join("dark.gif");
    let tool = tokio::spawn(ask("page.png", dark.to_str().unwrap()));
    let request = requests.recv().await.unwrap();
    let shown = js_json::to_value(&request.questions).unwrap();
    assert_eq!(shown[0]["image"], json!(root.path().join("page.png").to_str().unwrap()));
    assert_eq!(shown[0]["options"][0]["image"], json!(dark.to_str().unwrap()));
    assert!(shown[0]["options"][1].get("image").is_none());
    assert!(request.result.send(rpc_answers("Which page?", "Dark")).is_ok());
    let details = tool.await.unwrap().unwrap().details.unwrap();
    assert_eq!(details["questions"], shown);
}
