//! Per-UI FIFO question queue: inline and RPC dialogs, the queue worker, the answer race with abort, and Supervisor answer handling.

use super::*;

pub(super) enum QuestionDialog {
    Inline(Vec<Question>),
    Rpc {
        questions: Vec<ExtensionUiQuestion>,
        options: ExtensionUiDialogOptions,
    },
}

impl QuestionDialog {
    fn question_count(&self) -> usize {
        match self {
            Self::Inline(questions) => questions.len(),
            Self::Rpc { questions, .. } => questions.len(),
        }
    }
}

struct QuestionJob {
    // A pending panel owns its serialization boundary even if its caller is aborted.
    _queue: Arc<QuestionQueue>,
    dialog: QuestionDialog,
    notification_session_manager: Result<ReadonlySessionManager, CallbackError>,
    race: Arc<QuestionRace>,
    supervisor: Option<super::super::ask_questions_supervisor::SupervisorQuestionHandle>,
    _abort_subscription: Option<AbortSubscription>,
    result: oneshot::Sender<Result<PanelResult, CallbackError>>,
}
impl QuestionJob {
    async fn run(mut self, ui: &dyn ExtensionUiContext) {
        let result = self.show_questions(ui).await;
        let result = finish_supervisor_question(self.supervisor.take(), result).await;
        let _ = self.result.send(result);
    }

    async fn show_questions(&self, ui: &dyn ExtensionUiContext) -> Result<PanelResult, CallbackError> {
        if let Some(result) = self.race.current() {
            return Ok(result);
        }
        let notification = self.notify_waiting();
        let result = self.open_panel(ui).await;
        close_ask_questions_notification(notification);
        let result = result?;
        self.race.settle(&result);
        Ok(self.race.current().unwrap_or(result))
    }

    fn notify_waiting(&self) -> Option<Box<dyn DesktopNotificationHandle>> {
        match &self.notification_session_manager {
            Ok(session_manager) => {
                let notifier = SystemDesktopNotifier {
                    session: desktop_notification_session_from_manager(session_manager),
                };
                notify_ask_questions_waiting(&notifier, self.dialog.question_count())
            }
            Err(error) => {
                crate::core::desktop_notification::report_callback_error(
                    "Failed to send ask_questions desktop notification:",
                    error,
                );
                None
            }
        }
    }

    async fn open_panel(&self, ui: &dyn ExtensionUiContext) -> Result<PanelResult, CallbackError> {
        let result = match &self.dialog {
            QuestionDialog::Inline(questions) => return self.open_custom_panel(ui, questions).await,
            QuestionDialog::Rpc { questions, options } => ui.questions(questions, Some(options)).await?,
        };
        Ok(PanelResult {
            answers: Value::Object(result.answers),
            cancelled: result.cancelled,
            answered_by: None,
            images: result.images,
        })
    }

    async fn open_custom_panel(
        &self,
        ui: &dyn ExtensionUiContext,
        questions: &[Question],
    ) -> Result<PanelResult, CallbackError> {
        let questions = questions.to_vec();
        let race = Arc::clone(&self.race);
        let value = ui
            .custom(
                Arc::new(move |context, done| {
                    crate::core::extensions::types::ready_custom_component(Box::new(
                        super::super::ask_questions_panel::QuestionPanel::with_race(
                            questions.clone(),
                            context,
                            done,
                            Arc::clone(&race),
                        ),
                    ))
                }),
                Some(ExtensionUiCustomOptions {
                    inline_dismissal: Some(self.race.dismissal.signal()),
                    ..Default::default()
                }),
            )
            .await?;
        if let Some(result) = self.race.current() {
            return Ok(result);
        }
        pi_js_compat::js_json::from_value(&value.unwrap_or(Value::Null))
            .map_err(|error| CallbackError::new(error.to_string()))
    }
}

pub(super) struct QuestionQueue {
    sender: mpsc::UnboundedSender<QuestionJob>,
}

fn spawn_question_queue(ui: Arc<dyn ExtensionUiContext>) -> Arc<QuestionQueue> {
    let (sender, mut receiver) = mpsc::unbounded_channel::<QuestionJob>();
    tokio::spawn(async move {
        while let Some(job) = receiver.recv().await {
            job.run(ui.as_ref()).await;
        }
    });
    Arc::new(QuestionQueue { sender })
}

type Queues = Mutex<HashMap<usize, Weak<QuestionQueue>>>;
pub(super) fn queue_questions(
    ui: Arc<dyn ExtensionUiContext>,
    notification_session_manager: Result<ReadonlySessionManager, CallbackError>,
    dialog: QuestionDialog,
    race: Arc<QuestionRace>,
    supervisor: Option<super::super::ask_questions_supervisor::SupervisorQuestionHandle>,
    abort_subscription: Option<AbortSubscription>,
) -> (
    Arc<QuestionQueue>,
    oneshot::Receiver<Result<PanelResult, CallbackError>>,
) {
    static QUEUES: OnceLock<Queues> = OnceLock::new();
    let mut queues = QUEUES.get_or_init(Mutex::default).lock().expect("question queues");
    queues.retain(|_, queue| queue.strong_count() > 0);
    let key = Arc::as_ptr(&ui) as *const () as usize;
    let queue = queues.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
        let queue = spawn_question_queue(ui);
        queues.insert(key, Arc::downgrade(&queue));
        queue
    });
    let (sender, receiver) = oneshot::channel();
    queue
        .sender
        .send(QuestionJob {
            _queue: Arc::clone(&queue),
            dialog,
            notification_session_manager,
            race,
            supervisor,
            _abort_subscription: abort_subscription,
            result: sender,
        })
        .expect("question worker active");
    (queue, receiver)
}

pub(super) async fn wait_for_question_result(
    pending: oneshot::Receiver<Result<PanelResult, CallbackError>>,
    race: &QuestionRace,
) -> Result<PanelResult, CallbackError> {
    let settled = race.subscribe_settlement();
    tokio::select! {
        biased;
        result = settled => result.map_err(|error| CallbackError::new(error.to_string())),
        result = pending => result.map_err(|error| CallbackError::new(error.to_string()))?,
    }
}

pub(super) async fn finish_supervisor_question(
    supervisor: Option<super::super::ask_questions_supervisor::SupervisorQuestionHandle>,
    result: Result<PanelResult, CallbackError>,
) -> Result<PanelResult, CallbackError> {
    let Some(supervisor) = supervisor else {
        return result;
    };
    match supervisor.finish(result.as_ref().ok()).await {
        Ok(()) => result,
        Err(error) => Err(error),
    }
}

pub(super) fn subscribe_question_abort(
    signal: Option<&AbortSignal>,
    race: &Arc<QuestionRace>,
) -> Option<AbortSubscription> {
    let signal = signal?;
    let cancelled = PanelResult {
        answers: json!({}),
        cancelled: true,
        answered_by: None,
        images: Vec::new(),
    };
    let callback_cancelled = cancelled.clone();
    let callback_race = Arc::clone(race);
    if let Ok(subscription) = signal.subscribe(move |_| {
        callback_race.settle(&callback_cancelled);
    }) {
        Some(subscription)
    } else {
        race.settle(&cancelled);
        None
    }
}
