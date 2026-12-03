//! Native port of the local `.pi/extensions/tps.ts`.

mod stats;
#[cfg(test)]
mod tests;

use crate::core::extensions::*;
use pi_ai::types::AssistantMessageEvent;
use stats::{Loop, Request, Span, Totals, token_count};
use std::sync::{Arc, Mutex, MutexGuard};

type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn extension(api: &ExtensionApi) -> Result<(), HandlerError> {
    install(api, Arc::new(|| jiff::Timestamp::now().as_millisecond()))
}

fn install(api: &ExtensionApi, now: Clock) -> Result<(), HandlerError> {
    let observer = Observer {
        state: Arc::default(),
        now,
    };
    api.on_agent_start(observer.record(|state, _, now| {
        *state = Loop {
            start: Some(now()),
            ..Loop::default()
        };
    }))?;
    api.on_model_request_start(observer.record(|state, _, now| {
        state.pending = Some(Request {
            start: now(),
            ..Request::default()
        });
    }))?;
    api.on_message_update(observer.record(record_first_token))?;
    api.on_message_end(observer.record(record_output))?;
    api.on_model_request_end(observer.record(|state, _, now| state.finish_request(now)))?;
    api.on_tool_execution_start(observer.record(|state, event: ToolExecutionStartEvent, now| {
        state.tool_starts.insert(event.tool_call_id, now());
    }))?;
    api.on_tool_execution_end(observer.record(|state, event: ToolExecutionEndEvent, now| {
        if let Some(start) = state.tool_starts.remove(&event.tool_call_id) {
            state.tools.push(Span { start, end: now() });
        }
    }))?;
    api.on_agent_end(move |event: AgentEndEvent, ctx: ExtensionContext| {
        Box::pin(std::future::ready(observer.notify(&event, &ctx))) as BoxFuture<'static, _>
    })?;
    Ok(())
}

fn record_first_token(state: &mut Loop, event: MessageUpdateEvent, now: &Clock) {
    let Some(request) = &mut state.pending else { return };
    if matches!(
        event.assistant_message_event,
        AssistantMessageEvent::TextDelta { .. }
            | AssistantMessageEvent::ThinkingDelta { .. }
            | AssistantMessageEvent::ToolCallDelta { .. }
    ) {
        request.first_token.get_or_insert_with(|| now());
    }
}

fn record_output(state: &mut Loop, event: MessageEndEvent, _: &Clock) {
    if let (Some(request), Some(message)) = (&mut state.pending, event.message.as_assistant()) {
        request.tokens = token_count(message.usage.output);
    }
}

#[derive(Clone)]
struct Observer {
    state: Arc<Mutex<Loop>>,
    now: Clock,
}

impl Observer {
    fn lock_loop(&self) -> Result<MutexGuard<'_, Loop>, HandlerError> {
        self.state
            .lock()
            .map_err(|_| HandlerError::new("TPS loop state lock poisoned"))
    }

    fn record<E: Send + 'static, R: Send + 'static>(
        &self,
        update: fn(&mut Loop, E, &Clock),
    ) -> impl Handler<E, R> + 'static {
        let observer = self.clone();
        move |event, _ctx| {
            let result = observer.lock_loop().map(|mut state| {
                update(&mut state, event, &observer.now);
                None
            });
            Box::pin(std::future::ready(result)) as BoxFuture<'static, _>
        }
    }

    fn notify(&self, event: &AgentEndEvent, ctx: &ExtensionContext) -> Result<Option<()>, HandlerError> {
        if !ctx.has_ui()? {
            return Ok(None);
        }
        let mut state = self.lock_loop()?;
        let Some(start) = state.start.take() else {
            return Ok(None);
        };
        let elapsed = (self.now)() - start;
        if elapsed <= 0 {
            return Ok(None);
        }
        let usage = Totals::from_messages(&event.messages);
        if usage.output > 0.0 {
            let text = state.format_stats(elapsed, usage);
            drop(state);
            ctx.ui()?.notify(&text.into(), Some(NotifyType::Info))?;
        }
        Ok(None)
    }
}
