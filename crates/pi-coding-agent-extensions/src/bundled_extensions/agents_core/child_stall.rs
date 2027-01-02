//! One inactivity timer per running child turn. A warning is ordinary parent mail.
use super::mailbox_runtime::{ContactParentParams, contact_parent};
use crate::core::extensions::*;
use crate::core::multi_agent_store::MultiAgentStore;
use crate::core::session_control_db::parse_remote_agent_ref;
use crate::core::tool_detach_registry::DEFAULT_AUTO_DETACH_AFTER_MS;
use pi_ai::types::AssistantMessageEvent;
use pi_js_compat::js_json::JsValue;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use tokio::time::{Duration, Instant, sleep_until};

const SILENCE: Duration = Duration::from_secs(10 * 60);
/// A command moves to the background after 10 minutes, which is progress. Warn only if that move does not happen.
const COMMAND_SILENCE: Duration = Duration::from_millis(DEFAULT_AUTO_DETACH_AFTER_MS + 60_000);

struct Progress {
    at: Instant,
    activity: String,
    // A missing deadline denotes an intentional wait, until that particular call ends.
    waits: HashMap<String, Option<Instant>>,
}

impl Progress {
    fn deadline(&self) -> Option<Instant> {
        self.waits
            .values()
            .try_fold(self.at + SILENCE, |due, wait| Some(due.max((*wait)?)))
    }

    fn warning(&self, name: &str) -> ContactParentParams {
        let minutes = self.at.elapsed().as_secs() / 60;
        let activity = &self.activity;
        let message = format!(
            "Possible stall: {name} made no progress for {minutes} minutes. \
            Last activity: {activity}. No model output or tool activity since then. The child is still running."
        );
        ContactParentParams {
            message: message.into(),
            file_refs: None,
            thread_id: None,
        }
    }

    fn tool_started(&mut self, event: ToolExecutionStartEvent) {
        let name = event.tool_name.as_str();
        if matches!(name, "wait_agent" | "ask_questions" | "ask_secret" | "ask_supervisor") {
            self.waits.insert(event.tool_call_id, None);
        } else if matches!(name, "bash" | "pyrun_eval") {
            let end = Instant::now().checked_add(command_silence(&event.args));
            self.waits.insert(event.tool_call_id, end);
        }
        self.activity = format!("started {name}");
    }
}

/// The explicit `timeout` of a Bash call, but at least the time until the move to the background.
fn command_silence(args: &JsValue) -> Duration {
    args.get("timeout")
        .and_then(|value| value.as_f64())
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .map_or(COMMAND_SILENCE, |timeout| timeout.max(COMMAND_SILENCE))
}

#[derive(Clone, Default)]
struct Monitor(Arc<Mutex<Option<watch::Sender<Progress>>>>);

impl Monitor {
    fn hook<E: Send + 'static>(
        &self,
        change: impl Fn(&mut Option<watch::Sender<Progress>>, E, ExtensionContext) -> Result<(), HandlerError>
        + Send
        + Sync
        + 'static,
    ) -> impl Handler<E, ()> + 'static {
        let monitor = self.clone();
        move |event, ctx| {
            let result = change(&mut monitor.0.lock().expect("child progress"), event, ctx);
            Box::pin(std::future::ready(result.map(|()| None))) as BoxFuture<'static, _>
        }
    }

    fn progress<E: Send + 'static>(&self, record: fn(&mut Progress, E) -> bool) -> impl Handler<E, ()> + 'static {
        self.hook(move |active, event, _| {
            if let Some(tx) = active {
                tx.send_if_modified(|state| {
                    if !record(state, event) {
                        return false;
                    }
                    state.at = Instant::now();
                    true
                });
            }
            Ok(())
        })
    }
}

fn child_name(ctx: &ExtensionContext, store: &MultiAgentStore) -> Result<Option<String>, HandlerError> {
    if let Some(id) = ctx.multi_agent_agent_id()? {
        return Ok(Some(store.get_agent(&id).map_or_else(
            || id.to_utf8_lossy(),
            |agent| format!("{} ({})", agent.display_name.to_utf8_lossy(), id.to_utf8_lossy()),
        )));
    }
    let parent = ctx
        .session_manager()?
        .get_header()
        .and_then(|header| header.parent_session().cloned());
    Ok(parent.and_then(|reference| parse_remote_agent_ref(&reference.to_utf8_lossy()).map(|r| r.agent.to_owned())))
}

pub(super) fn register(pi: &ExtensionApi, store: Arc<MultiAgentStore>) -> Result<(), HandlerError> {
    let monitor = Monitor::default();
    pi.on_agent_start(monitor.hook(move |active, _, ctx| {
        let Some(name) = child_name(&ctx, &store)? else {
            return Ok(());
        };
        let (tx, rx) = watch::channel(Progress {
            at: Instant::now(),
            activity: "turn started".into(),
            waits: HashMap::new(),
        });
        *active = Some(tx);
        tokio::spawn(watch_turn(rx, store.clone(), ctx, name));
        Ok(())
    }))?;
    pi.on_agent_end(monitor.hook(|active, _, _| {
        *active = None;
        Ok(())
    }))?;
    pi.on_session_shutdown(monitor.hook(|active, _, _| {
        *active = None;
        Ok(())
    }))?;
    pi.on_model_request_start(monitor.progress(|state, _| {
        state.activity = "model request started".into();
        true
    }))?;
    pi.on_message_update(
        monitor.progress(|state, event: MessageUpdateEvent| match event.assistant_message_event {
            AssistantMessageEvent::TextDelta { delta, .. }
            | AssistantMessageEvent::ThinkingDelta { delta, .. }
            | AssistantMessageEvent::ToolCallDelta { delta, .. }
                if !delta.is_empty() =>
            {
                state.activity = "model output".into();
                true
            }
            _ => false,
        }),
    )?;
    pi.on_tool_execution_start(monitor.progress(|state, event| {
        state.tool_started(event);
        true
    }))?;
    pi.on_tool_execution_update(monitor.progress(|state, event: ToolExecutionUpdateEvent| {
        state.activity = format!("{} update", event.tool_name);
        true
    }))?;
    pi.on_tool_execution_end(monitor.progress(|state, event: ToolExecutionEndEvent| {
        state.waits.remove(&event.tool_call_id);
        state.activity = format!("{} finished", event.tool_name);
        true
    }))?;
    Ok(())
}

fn send_warning(store: &Arc<MultiAgentStore>, ctx: &ExtensionContext, warning: ContactParentParams) {
    match contact_parent(store, &warning, Some(ctx)) {
        Ok(sent) if sent.is_error == Some(true) => eprintln!("Child stall warning failed: {:?}", sent.content),
        Err(error) => eprintln!("Child stall warning failed: {}", error.message.to_utf8_lossy()),
        Ok(_) => {}
    }
}

async fn watch_turn(
    mut rx: watch::Receiver<Progress>,
    store: Arc<MultiAgentStore>,
    ctx: ExtensionContext,
    name: String,
) {
    loop {
        let due = rx.borrow_and_update().deadline();
        if let Some(deadline) = due {
            tokio::select! {
                biased;
                result = rx.changed() => { if result.is_err() { return; } continue; }
                () = sleep_until(deadline) => {}
            }
            let warning = {
                let state = rx.borrow();
                if state.has_changed() {
                    continue;
                }
                state.warning(&name)
            };
            send_warning(&store, &ctx, warning);
        }
        // A blocked wait or an already reported episode needs a new event, not another timer.
        if rx.changed().await.is_err() {
            return;
        }
    }
}
