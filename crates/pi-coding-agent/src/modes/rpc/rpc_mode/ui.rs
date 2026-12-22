use super::*;

type PendingSender = oneshot::Sender<Option<JsValue>>;

/// Shown to the user whose answer came too late.
const CLOSED_DIALOG_ERROR: &str = "This question is no longer open: it was withdrawn or answered elsewhere";

/// Pending extension UI requests awaiting a client response line.
#[derive(Clone, Default)]
pub(super) struct DialogBroker {
    input_closed: Arc<AtomicBool>,
    pending: Arc<Mutex<HashMap<String, PendingSender>>>,
}

impl DialogBroker {
    pub(super) fn mark_input_closed(&self) -> bool {
        self.input_closed.swap(true, Ordering::SeqCst)
    }

    pub(super) fn input_closed(&self) -> bool {
        self.input_closed.load(Ordering::SeqCst)
    }

    fn is_pending(&self, id: &str) -> bool {
        lock(&self.pending).contains_key(id)
    }

    fn register(&self, id: String, sender: PendingSender) {
        lock(&self.pending).insert(id, sender);
    }

    /// Routes a response line to its request; unknown or already-settled ids are ignored.
    pub(super) fn resolve(&self, response: JsValue) -> bool {
        let Some(id) = response
            .get("id")
            .and_then(JsValue::as_string)
            .and_then(|id| id.to_utf8().ok())
        else {
            return false;
        };
        self.settle(&id, Some(response))
    }

    /// Routes a response from the daemon and reports whether an open dialog took it.
    /// Returns false for any other line.
    pub(super) fn answer(&self, command: &JsValue) -> bool {
        if command.get("type").and_then(JsValue::as_string) != Some(&"answer_dialog".into()) {
            return false;
        }
        let id = command.get("id").and_then(JsValue::as_string).cloned();
        let accepted = command
            .get("response")
            .is_some_and(|response| self.resolve(response.clone()));
        let reply = if accepted {
            RpcResponse::success(id, "extension_ui_response")
        } else {
            RpcResponse::error(id, "extension_ui_response", CLOSED_DIALOG_ERROR)
        };
        RpcState::output_response(&reply);
        true
    }

    fn settle(&self, id: &str, response: Option<JsValue>) -> bool {
        let sender = lock(&self.pending).remove(id);
        match sender {
            Some(sender) => {
                if response.is_none() {
                    let dismiss = RpcExtensionUiDismiss {
                        kind: "extension_ui_dismiss",
                        id: id.into(),
                    };
                    let value = js_json::to_value(&dismiss).expect("extension UI dismissal must serialize");
                    write_json_line(&value);
                }
                sender.send(response).is_ok()
            }
            None => false,
        }
    }

    pub(super) fn cancel_all(&self) {
        let pending = std::mem::take(&mut *lock(&self.pending));
        for (id, sender) in pending {
            let response = pi_js_compat::js_json!({"type":"extension_ui_response","id":id,"cancelled":true});
            let _ = sender.send(Some(response));
        }
    }
}

/// RPC-backed extension UI context.
pub(super) struct RpcUiContext {
    pub(super) state: Weak<RpcState>,
}

impl RpcUiContext {
    fn state(&self) -> Option<Arc<RpcState>> {
        self.state.upgrade()
    }
}

impl ExtensionUiContext for RpcUiContext {
    // RPC sandbox selection reports this error after saving the profile.
    fn theme(&self) -> Result<Arc<crate::modes::interactive::theme::Theme>, CallbackError> {
        crate::modes::interactive::theme::try_current_theme().map_err(CallbackError::from)
    }

    fn select<'a>(
        &'a self,
        title: &JsString,
        options: &[JsString],
        opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        let state = self.state();
        let request = RpcExtensionUiRequestPayload::Select {
            title: title.clone(),
            options: options.to_vec(),
            timeout: opts.and_then(|opts| opts.timeout),
        };
        let opts = opts.cloned();
        Box::pin(async move {
            let Some(state) = state else {
                return Ok(None);
            };
            create_dialog_promise(&state.dialogs, write_json_line, opts, Ok(None), request, |response| {
                parse_dialog_value(response, "select")
            })
            .await?
            .map_err(CallbackError::from)
        })
    }

    fn confirm<'a>(
        &'a self,
        title: &JsString,
        message: &JsString,
        opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<bool, CallbackError>> {
        let state = self.state();
        let request = RpcExtensionUiRequestPayload::Confirm {
            title: title.clone(),
            message: message.clone(),
            timeout: opts.and_then(|opts| opts.timeout),
        };
        let opts = opts.cloned();
        Box::pin(async move {
            let Some(state) = state else {
                return Ok(false);
            };
            create_dialog_promise(
                &state.dialogs,
                write_json_line,
                opts,
                Ok(false),
                request,
                parse_dialog_confirm,
            )
            .await?
            .map_err(CallbackError::from)
        })
    }

    fn input<'a>(
        &'a self,
        title: &JsString,
        placeholder: Option<&JsString>,
        opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        let state = self.state();
        let request = RpcExtensionUiRequestPayload::Input {
            title: title.clone(),
            placeholder: placeholder.cloned(),
            timeout: opts.and_then(|opts| opts.timeout),
            secret: opts.and_then(|opts| opts.secret).filter(|secret| *secret),
        };
        let opts = opts.cloned();
        Box::pin(async move {
            let Some(state) = state else {
                return Ok(None);
            };
            create_dialog_promise(&state.dialogs, write_json_line, opts, Ok(None), request, |response| {
                parse_dialog_value(response, "input")
            })
            .await?
            .map_err(CallbackError::from)
        })
    }

    fn notify(
        &self,
        message: &JsString,
        notify_type: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        let Some(_state) = self.state() else {
            return Ok(());
        };
        output_ui_request(RpcExtensionUiRequestPayload::Notify {
            message: message.clone(),
            notify_type,
        })
    }

    fn set_status(&self, key: &JsString, text: Option<ExtensionStatus>) -> Result<(), CallbackError> {
        let Some(state) = self.state() else {
            return Ok(());
        };
        let text = text.map(|status| status.evaluate(None)).transpose()?.flatten();
        let mut statuses = lock(&state.extension_statuses);
        if let Some(text) = &text {
            statuses.insert(key.clone(), JsValue::String(text.clone()));
        } else {
            statuses.shift_remove(key);
        }
        drop(statuses);
        output_ui_request(RpcExtensionUiRequestPayload::SetStatus {
            status_key: key.clone(),
            status_text: text,
        })
    }

    fn set_widget(
        &self,
        key: &JsString,
        content: Option<&[JsString]>,
        options: Option<&ExtensionWidgetOptions>,
    ) -> Result<(), CallbackError> {
        let Some(_state) = self.state() else {
            return Ok(());
        };
        output_ui_request(RpcExtensionUiRequestPayload::SetWidget {
            widget_key: key.clone(),
            widget_lines: content.map(<[JsString]>::to_vec),
            widget_placement: options.and_then(|options| options.placement),
        })
    }

    fn set_title(&self, title: &JsString) -> Result<(), CallbackError> {
        let Some(_state) = self.state() else {
            return Ok(());
        };
        output_ui_request(RpcExtensionUiRequestPayload::SetTitle { title: title.clone() })
    }

    fn paste_to_editor(&self, text: &JsString) -> Result<(), CallbackError> {
        self.set_editor_text(text)
    }

    fn set_editor_text(&self, text: &JsString) -> Result<(), CallbackError> {
        let Some(_state) = self.state() else {
            return Ok(());
        };
        output_ui_request(RpcExtensionUiRequestPayload::SetEditorText { text: text.clone() })
    }

    fn editor<'a>(
        &'a self,
        title: &JsString,
        prefill: Option<&JsString>,
    ) -> BoxFuture<'a, Result<Option<JsString>, CallbackError>> {
        let state = self.state();
        let request = RpcExtensionUiRequestPayload::Editor {
            title: title.clone(),
            prefill: prefill.cloned(),
        };
        Box::pin(async move {
            let Some(state) = state else {
                return Ok(None);
            };
            create_dialog_promise(&state.dialogs, write_json_line, None, Ok(None), request, |response| {
                parse_dialog_value(response, "editor")
            })
            .await?
            .map_err(CallbackError::from)
        })
    }

    fn questions<'a>(
        &'a self,
        questions: &'a [ExtensionUiQuestion],
        opts: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<ExtensionUiQuestionsResult, CallbackError>> {
        let state = self.state();
        let request = RpcExtensionUiRequestPayload::Questions {
            questions: questions.to_vec(),
            blocking: opts.and_then(|opts| opts.blocking),
            tool_call_id: opts.and_then(|opts| opts.tool_call_id.clone()),
            review: opts.and_then(|opts| opts.review),
        };
        let opts = opts.cloned();
        let default = ExtensionUiQuestionsResult {
            answers: JsObject::new(),
            cancelled: true,
            images: Vec::new(),
        };
        Box::pin(async move {
            let Some(state) = state else {
                return Ok(default);
            };
            create_dialog_promise(
                &state.dialogs,
                write_json_line,
                opts,
                Ok(default),
                request,
                parse_dialog_questions,
            )
            .await?
            .map_err(CallbackError::from)
        })
    }

    fn supports_questions(&self) -> bool {
        true
    }

    fn set_theme(&self, _theme: &JsString) -> ThemeSetResult {
        reject_rpc_theme_switch()
    }

    fn set_theme_object(&self, _theme: Arc<crate::modes::interactive::theme::Theme>) -> ThemeSetResult {
        reject_rpc_theme_switch()
    }

    fn set_working_message(&self, message: Option<&JsString>) {
        let Some(_state) = self.state() else {
            return;
        };
        output_working_status(message).unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
    }

    fn set_working_visible(&self, _visible: bool) {}

    fn set_working_indicator(&self, _options: Option<&WorkingIndicatorOptions>) {}

    fn set_hidden_thinking_label(&self, _label: Option<&JsString>) {}

    fn request_render(&self) {}
}

fn reject_rpc_theme_switch() -> ThemeSetResult {
    ThemeSetResult {
        success: false,
        error: Some("Theme switching not supported in RPC mode".into()),
    }
}

pub(super) fn output_ui_request(payload: RpcExtensionUiRequestPayload) -> Result<(), CallbackError> {
    let request = RpcExtensionUiRequest {
        kind: ExtensionUiRequestTag::ExtensionUiRequest,
        id: random_uuid()?.into(),
        payload,
    };
    write_json_line(&js_json::to_value(&request).expect("extension UI request must serialize"));
    Ok(())
}

pub(super) fn parse_dialog_value(response: &JsValue, method: &str) -> Result<Option<JsString>, JsString> {
    if response.get("cancelled").is_some_and(js_json::is_truthy) {
        return Ok(None);
    }
    match response.get("value") {
        None => Ok(None),
        Some(JsValue::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!(
            "RPC field {method}.extension_ui_response.value requires a string at the typed core boundary"
        )
        .into()),
    }
}

pub(super) fn parse_dialog_confirm(response: &JsValue) -> Result<bool, JsString> {
    if response.get("cancelled").is_some_and(js_json::is_truthy) {
        return Ok(false);
    }
    match response.get("confirmed") {
        None => Ok(false),
        Some(JsValue::Bool(confirmed)) => Ok(*confirmed),
        Some(_) => Err(
            "RPC field confirm.extension_ui_response.confirmed requires a boolean at the typed core boundary".into(),
        ),
    }
}

pub(super) fn parse_dialog_questions(response: &JsValue) -> Result<ExtensionUiQuestionsResult, JsString> {
    match response.get("answers").and_then(JsValue::as_object) {
        Some(answers) => {
            let images: Vec<crate::core::session_control_db::QuestionAnswerImage> = match response.get("images") {
                None | Some(JsValue::Null) => Vec::new(),
                Some(raw) => {
                    pi_js_compat::js_json::from_value(raw).map_err(|error| JsString::from(error.to_string()))?
                }
            };
            crate::core::session_control_db::validate_question_answer_images(&images)?;
            Ok(ExtensionUiQuestionsResult {
                answers: answers.clone(),
                cancelled: false,
                images,
            })
        }
        None => Ok(ExtensionUiQuestionsResult {
            answers: JsObject::new(),
            cancelled: true,
            images: Vec::new(),
        }),
    }
}

fn output_working_status(message: Option<&JsString>) -> Result<(), CallbackError> {
    let event = RpcWorkingStatusEvent {
        kind: "working_status",
        message: message.cloned(),
    };
    let value = js_json::to_value(&event).map_err(|error| CallbackError::from(error.to_string()))?;
    write_json_line(&value);
    Ok(())
}

pub(super) async fn create_dialog_promise<T, P, F>(
    dialogs: &DialogBroker,
    emit: F,
    opts: Option<ExtensionUiDialogOptions>,
    default: T,
    request: RpcExtensionUiRequestPayload,
    parse: P,
) -> Result<T, CallbackError>
where
    P: FnOnce(&JsValue) -> T,
    F: Fn(&JsValue),
{
    let (signal, timeout, escalated) = match opts {
        Some(opts) => (opts.signal, opts.timeout, opts.escalated),
        None => (None, None, None),
    };
    if signal.as_ref().is_some_and(AbortSignal::aborted) || dialogs.input_closed() {
        return Ok(default);
    }

    let id = random_uuid()?;
    let (sender, mut receiver) = oneshot::channel();
    dialogs.register(id.clone(), sender);
    let abort_subscription = subscribe_dialog_abort(dialogs, &id, signal.as_ref());
    let timer = schedule_dialog_timeout(dialogs, &id, timeout);
    let request = RpcExtensionUiRequest {
        kind: ExtensionUiRequestTag::ExtensionUiRequest,
        id: id.clone().into(),
        payload: request,
    };
    emit(&js_json::to_value(&request).expect("extension UI request must serialize"));

    let response = if let Some(escalated) = escalated {
        let notified = escalated.notified();
        tokio::pin!(notified);
        tokio::select! {
            response = &mut receiver => response,
            _ = &mut notified => {
                if dialogs.is_pending(&id) {
                    let update = RpcExtensionUiUpdate {
                        kind: "extension_ui_update",
                        id: id.clone().into(),
                        review: "escalated",
                    };
                    let update = js_json::to_value(&update)
                        .map_err(|error| CallbackError::new(error.to_string()))?;
                    emit(&update);
                }
                receiver.await
            }
        }
    } else {
        receiver.await
    }
    .expect("pending dialog retains its sender until settlement");
    drop(abort_subscription);
    if let Some(timer) = timer {
        timer.abort();
    }
    Ok(match response {
        Some(response) => parse(&response),
        None => default,
    })
}

fn subscribe_dialog_abort(
    dialogs: &DialogBroker,
    id: &str,
    signal: Option<&AbortSignal>,
) -> Option<pi_js_compat::abort::AbortSubscription> {
    let signal = signal?;
    let broker = dialogs.clone();
    let request_id = id.to_owned();
    if let Ok(subscription) = signal.subscribe(move |_| {
        broker.settle(&request_id, None);
    }) {
        Some(subscription)
    } else {
        dialogs.settle(id, None);
        None
    }
}

fn schedule_dialog_timeout(dialogs: &DialogBroker, id: &str, timeout: Option<f64>) -> Option<JoinHandle<()>> {
    let timeout = timeout.filter(|timeout| *timeout != 0.0 && !timeout.is_nan())?;
    let delay = Duration::from_millis(pi_js_compat::node_timers::normalize_timeout_delay(timeout) as u64);
    let broker = dialogs.clone();
    let request_id = id.to_owned();
    Some(tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        broker.settle(&request_id, None);
    }))
}
