//! Mirrors agent lifecycle notifications into the bound session's runtime mailbox, including pending notifications at bind time.

use super::*;

struct MirrorState {
    bound_ctx: Option<ExtensionContext>,
    bound_session_id: Option<JsString>,
    unsubscribe: Option<crate::core::multi_agent_store::AgentSubscription>,
}

/// `createRuntimeLifecycleMirror`.
#[derive(Clone)]
pub struct RuntimeLifecycleMirror {
    store: Arc<MultiAgentStore>,
    state: Arc<Mutex<MirrorState>>,
}

impl RuntimeLifecycleMirror {
    pub fn new(store: Arc<MultiAgentStore>) -> Self {
        Self {
            store,
            state: Arc::new(Mutex::new(MirrorState {
                bound_ctx: None,
                bound_session_id: None,
                unsubscribe: None,
            })),
        }
    }

    pub fn bind(&self, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        let session_id = ctx.session_manager()?.get_session_id();
        let mut state = self.state.lock().expect("mirror state");
        state.bound_ctx = Some(ctx.clone());
        if state.bound_session_id.as_ref() == Some(&session_id) && state.unsubscribe.is_some() {
            return Ok(());
        }
        state.unsubscribe = None;
        state.bound_session_id = Some(session_id);
        let store = Arc::clone(&self.store);
        let listener_store = Arc::clone(&store);
        let bound = Arc::clone(&self.state);
        let subscription = store.subscribe_lifecycle_notifications(move |message| {
            let ctx = bound.lock().expect("mirror state").bound_ctx.clone();
            let Some(ctx) = ctx else {
                return Ok(());
            };
            // An invalidated context retires the subscription instead of failing every later notice.
            if let Err(error) = ctx.control_db_path() {
                if !mentions_stale(&pi_js_compat::js_json::encode_node_utf8(&error.message)) {
                    return Err(error.into());
                }
                dispose_mirror_state(&mut bound.lock().expect("mirror state"));
                return Ok(());
            }
            enqueue_lifecycle_runtime_mailbox_message(&listener_store, message, &ctx).map_err(Into::into)
        });
        state.unsubscribe = Some(subscription);
        drop(state);
        mirror_pending_lifecycle_runtime_mailbox_messages(&self.store, ctx)
    }

    pub fn dispose(&self) {
        dispose_mirror_state(&mut self.state.lock().expect("mirror state"));
    }
}

fn dispose_mirror_state(state: &mut MirrorState) {
    state.unsubscribe = None;
    state.bound_ctx = None;
    state.bound_session_id = None;
}

/// `/\bstale\b/i` over ASCII word characters.
fn mentions_stale(message: &str) -> bool {
    message
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|word| word.eq_ignore_ascii_case("stale"))
}

pub fn mirror_pending_lifecycle_runtime_mailbox_messages(
    store: &MultiAgentStore,
    ctx: &ExtensionContext,
) -> Result<(), HandlerError> {
    for notification in store
        .list_pending_lifecycle_notifications()
        .map_err(|error| HandlerError::new(error.message))?
    {
        let current_lifecycle = store
            .get_agent(&notification.agent_id)
            .and_then(|agent| match agent.lifecycle {
                AgentLifecycle::Completed => Some(LifecycleNotificationLifecycle::Completed),
                AgentLifecycle::Failed | AgentLifecycle::Aborted => Some(LifecycleNotificationLifecycle::Failed),
                AgentLifecycle::WaitingForInput => Some(LifecycleNotificationLifecycle::WaitingForInput),
                _ => None,
            });
        if current_lifecycle != Some(notification.lifecycle) {
            continue;
        }
        enqueue_lifecycle_runtime_mailbox_message(store, &notification.message, ctx)?;
    }
    Ok(())
}
