use super::*;

/// Run an action on its own local task, signalling when its first poll finishes.
/// Async callbacks start before the next key; pending work must not block input.
pub(super) fn spawn_mode_action(action: impl Future<Output = ()> + 'static) -> tokio::sync::oneshot::Receiver<()> {
    let (started, receiver) = tokio::sync::oneshot::channel();
    let mut action = Box::pin(action);
    tokio::task::spawn_local(async move {
        let mut started = Some(started);
        std::future::poll_fn(|context| {
            let poll = action.as_mut().poll(context);
            if let Some(started) = started.take() {
                let _ = started.send(());
            }
            poll
        })
        .await;
    });
    receiver
}
pub(super) fn register_mode(mode: &Rc<InteractiveMode>) -> usize {
    NEXT_MODE_ID.with(|next| {
        let id = next.get();
        next.set(id + 1);
        MODE_REGISTRY.with(|registry| {
            registry.borrow_mut().insert(id, Rc::downgrade(mode));
        });
        id
    })
}
pub(super) fn with_mode<R>(id: usize, f: impl FnOnce(Rc<InteractiveMode>) -> R) -> Option<R> {
    MODE_REGISTRY.with(|registry| {
        let mode = registry.borrow().get(&id).and_then(std::rc::Weak::upgrade)?;
        Some(f(mode))
    })
}

pub(super) fn create_compaction_queue_delivery_error_handler(
    mode_id: usize,
) -> Rc<dyn Fn(crate::core::agent_session::AgentSessionError)> {
    Rc::new(move |error| {
        if let Some(mode) = with_mode(mode_id, |mode| mode) {
            mode.show_compaction_queue_delivery_error(&error);
        }
    })
}

pub(super) fn create_compaction_queue_prompt_error_handler(
    mode_id: usize,
    restore_queue: Vec<CompactionQueuedMessage>,
) -> Rc<dyn Fn(crate::core::agent_session::AgentSessionError, bool)> {
    Rc::new(move |error, accepted| {
        if let Some(mode) = with_mode(mode_id, |mode| mode) {
            if accepted {
                mode.restore_compaction_queue(restore_queue.clone(), error.message());
            } else {
                mode.show_compaction_queue_delivery_error(&error);
            }
        }
    })
}

pub(super) fn prompt_compaction_queue_message(
    session: AgentSession,
    message: CompactionQueuedMessage,
    preflight_result: PromptPreflightCallback,
) -> PromptFuture<crate::core::agent_session::AgentSessionError> {
    let streaming_behavior = if message.mode == "steer" {
        StreamingBehavior::Steer
    } else {
        StreamingBehavior::FollowUp
    };
    Box::pin(async move {
        session
            .prompt(
                &message.text,
                PromptOptions {
                    streaming_behavior: Some(streaming_behavior),
                    preflight_result: Some(preflight_result),
                    ..follow_up_queue::typed_prompt_options()
                },
            )
            .await
    })
}

/// Completes an extension UI request with the value the mode sends back.
pub(super) async fn await_ui_response<T, E: Into<HandlerError>>(
    receiver: tokio::sync::oneshot::Receiver<Result<T, E>>,
) -> Result<T, HandlerError> {
    receiver
        .await
        .map_err(|error| HandlerError::new(error.to_string()))?
        .map_err(Into::into)
}

/// Sends a pending UI response once, then drops the shared slot.
pub(super) fn respond_once<T>(responder: &RefCell<Option<tokio::sync::oneshot::Sender<T>>>, value: T) {
    if let Some(respond) = responder.borrow_mut().take() {
        let _ = respond.send(value);
    }
}

/// Cancels a selector, restoring the editor and repainting.
pub(super) fn cancel_restores_editor(mode_id: usize) -> Rc<dyn Fn()> {
    Rc::new(move || {
        with_mode(mode_id, |mode| {
            mode.restore_editor();
            mode.ui.request_render();
        });
    })
}

thread_local! {
    /// The mode currently driving this thread's UI. `onUserMessagePrepared`
    /// must be `Send + Sync` because `PromptOptions` is shared with the core
    /// session, but the callback runs on the UI thread; this lets the
    /// no-capture callback reach the active mode without changing that API.
    pub(super) static ACTIVE_INTERACTIVE_MODE: RefCell<Option<std::rc::Weak<InteractiveMode>>> = const { RefCell::new(None) };
}

/// `onUserMessagePrepared` callback: renders the submitted user bubble before
/// the turn starts. The callback captures nothing, so it satisfies the
/// `Send + Sync` callback type while reaching the thread-local mode.
pub(super) fn prepared_user_message_callback() -> crate::core::agent_session::UserMessagePreparedCallback {
    Arc::new(|message: &AgentMessage| {
        ACTIVE_INTERACTIVE_MODE.with(|slot| {
            if let Some(mode) = slot.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                mode.render_prepared_user_message(message);
            }
        });
    })
}
pub(super) fn hidden_loader_indicator() -> pi_tui::LoaderIndicatorOptions {
    pi_tui::LoaderIndicatorOptions {
        frames: Some(Vec::new()),
        interval_ms: None,
    }
}

/// Sets the text of a mounted `Loader` component.
pub(super) fn set_loader_message(loader: &ComponentRef, message: impl Into<JsString>) {
    with_loader(loader, |loader| loader.set_message(message));
}

pub(super) fn stop_loader(loader: &ComponentRef) {
    with_loader(loader, Loader::stop);
}

fn with_loader(loader: &ComponentRef, update: impl FnOnce(&mut Loader)) {
    if let Some(loader) = loader
        .borrow_mut()
        .as_any_mut()
        .and_then(|any| any.downcast_mut::<Loader>())
    {
        update(loader);
    }
}
pub(super) fn runtime_auth_status_callback(
    runtime: crate::core::model_registry::ModelRegistry,
) -> super::super::components::oauth_selector::GetAuthStatus {
    Rc::new(move |id| runtime.get_provider_auth_status(id))
}

/// `customFooter?.dispose?.()`: extension components expose an optional
/// `dispose`; the adapter forwards it to `ExtensionUiComponent::dispose`.
pub(super) fn dispose_extension_component(component_ref: &ComponentRef) {
    let Ok(mut component) = component_ref.try_borrow_mut() else {
        return;
    };
    if let Some(any) = component.as_any_mut()
        && let Some(adapter) = any.downcast_mut::<ExtensionComponentAdapter>()
    {
        adapter.inner.dispose();
    }
}

/// Component adapter for the shared footer component.
pub struct FooterHandle(pub Rc<RefCell<FooterComponent>>);

impl Component for FooterHandle {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0.borrow_mut().render(width)
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {
        self.0.borrow_mut().invalidate();
    }
}
