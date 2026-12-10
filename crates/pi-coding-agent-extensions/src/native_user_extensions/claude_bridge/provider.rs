//! Query actors park at Pi tool boundaries while the Claude process remains alive.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{AssistantMessageEvent, Context, Model, StopReason, Tool};
use pi_ai::utils::event_stream::{AssistantMessageEventStream, EventSender, create_assistant_message_event_stream};
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{self, JsString, JsValue};
use tokio::sync::mpsc;

use super::process::{ClaudeProcess, LaunchOptions, user_message};
use super::stream::{StreamDecoder, string};

mod attempts;
mod frames;
mod launch;
mod query_actor;
use attempts::{persist_query_session, record_sdk_message, run_with_quota_replay};
use frames::{control_response, mark_local_rebuild, recent_tool_result_ids, validate_tools};
use query_actor::QueryActor;

pub use frames::{executable_path, prompt_content};
pub(super) use frames::{mcp_response_frame, mcp_result, quota_rejection};

type Sender = EventSender<AssistantMessageEvent, pi_ai::types::AssistantMessage>;
type SharedUi = Arc<Mutex<Option<Arc<dyn crate::core::extensions::types::ExtensionUiContext>>>>;
type SharedAccounts = Arc<Mutex<Result<Option<super::account_state::AccountManager>, CallbackError>>>;

pub enum QueryCommand {
    Resume { sender: Sender, context: Context },
    EndTurn { context: Context },
    Shutdown { reason: JsString },
}

#[derive(Default)]
struct QueryObservations {
    session_id: Option<String>,
    active: bool,
    pending_tool_calls: usize,
    prompt_stream: bool,
}

#[derive(Clone)]
struct PendingToolFailure {
    tool_call_ids: HashSet<String>,
    error_message: JsString,
}

struct QueryHandle {
    sender: mpsc::UnboundedSender<QueryCommand>,
    stop: pi_js_compat::abort::AbortController,
    tool_ids: Arc<Mutex<HashSet<String>>>,
    session: JsString,
    cwd: PathBuf,
    settled: tokio::sync::watch::Receiver<bool>,
    observations: Arc<Mutex<QueryObservations>>,
    stale: bool,
}

#[derive(Default)]
struct QueryState {
    next_id: u64,
    primary_query: Option<u64>,
    queries: HashMap<u64, QueryHandle>,
    quota_retry: HashSet<JsString>,
    pending_tool_failures: HashMap<JsString, PendingToolFailure>,
}

fn record_query_completion(state: &mut QueryState, actor: &QueryActor, key: &JsString, stream_was_detached: bool) {
    if stream_was_detached && actor.decoder.output.stop_reason == StopReason::Error && !state.quota_retry.contains(key)
    {
        let tool_call_ids = actor
            .tool_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if !tool_call_ids.is_empty() {
            let error_message = actor
                .decoder
                .output
                .error_message
                .clone()
                .unwrap_or_else(|| "Claude query failed while a tool was running".into());
            state.pending_tool_failures.insert(
                key.clone(),
                PendingToolFailure {
                    tool_call_ids,
                    error_message,
                },
            );
        }
    }
    {
        let mut observation = actor
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        observation.active = false;
        observation.prompt_stream = false;
        observation.pending_tool_calls = 0;
    }
}

fn take_matching_tool_failure(
    state: &mut QueryState,
    session_key: &JsString,
    results: &HashSet<String>,
) -> Option<PendingToolFailure> {
    let failure = state
        .pending_tool_failures
        .get(session_key)
        .filter(|failure| results.iter().any(|id| failure.tool_call_ids.contains(id)))
        .cloned()?;
    state.pending_tool_failures.remove(session_key);
    Some(failure)
}

fn find_parked_query<'a>(
    state: &'a QueryState,
    session_key: &JsString,
    results: &HashSet<String>,
) -> Option<&'a QueryHandle> {
    state.queries.values().find(|query| {
        query.session == *session_key
            && query
                .tool_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|id| results.contains(id))
    })
}

fn emit_deferred_tool_failure(sender: Sender, model: &Model, error_message: JsString) {
    let mut decoder = StreamDecoder::new(model);
    decoder.output.stop_reason = StopReason::Error;
    decoder.output.error_message = Some(error_message);
    for event in decoder.finish_events() {
        sender.push(event);
    }
    sender.end(None);
}

/// The required, UTF-8 working directory of a Claude query.
fn stream_cwd(options: &SimpleStreamOptions) -> Result<PathBuf, CallbackError> {
    let cwd = options
        .stream
        .cwd
        .as_ref()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| CallbackError::new("claude-bridge: stream options.cwd is required"))?;
    cwd.to_utf8()
        .map(PathBuf::from)
        .map_err(|_| CallbackError::new("Invalid Claude working directory"))
}

fn request_aborted(options: &SimpleStreamOptions) -> bool {
    options
        .stream
        .request
        .signal
        .as_ref()
        .is_some_and(pi_js_compat::abort::AbortSignal::aborted)
}

#[cfg(test)]
#[derive(Clone)]
pub(super) enum SteerWriteFault {
    MissingStream,
    Rejected(JsString),
}

#[derive(Clone)]
pub struct BridgeProvider {
    state: Arc<Mutex<QueryState>>,
    pub(super) identity: Arc<()>,
    ownership: Arc<super::ownership::Ownership>,
    pub(super) ui: SharedUi,
    pub(super) mode: Arc<Mutex<Option<crate::core::extensions::types::ExtensionMode>>>,
    pub(super) logs: Result<super::logging::Logs, CallbackError>,
    #[cfg(test)]
    steer_write_fault: Arc<Mutex<Option<SteerWriteFault>>>,
    pub(super) startup_notice: Arc<Mutex<Option<super::startup_notice::StartupNotice>>>,
    pub sessions: Arc<Mutex<Result<super::sessions::SessionStore, CallbackError>>>,
    pub settings: JsValue,
    pub executable: Result<PathBuf, CallbackError>,
    pub(super) extension_path: Option<PathBuf>,
    pub captures: Arc<Mutex<super::prompt_capture::PromptCaptures>>,
    pub accounts: SharedAccounts,
    pub(super) usage_runtime: super::usage::UsageRuntime,
}

impl BridgeProvider {
    #[cfg(test)]
    pub fn new(settings: JsValue, executable: Result<PathBuf, CallbackError>) -> Self {
        Self::with_ownership(
            settings,
            executable,
            None,
            Arc::new(super::ownership::Ownership::default()),
        )
    }

    pub(super) fn with_ownership(
        settings: JsValue,
        executable: Result<PathBuf, CallbackError>,
        extension_path: Option<PathBuf>,
        ownership: Arc<super::ownership::Ownership>,
    ) -> Self {
        let accounts = (|| {
            let Some(names) = super::account_profiles::configured_names(&settings)? else {
                return Ok(None);
            };
            let home = pi_js_compat::node_os::homedir().map_err(|e| CallbackError::new(e.to_string()))?;
            let home = PathBuf::from(home.to_utf8().map_err(|e| CallbackError::new(e.to_string()))?);
            let names = names
                .iter()
                .map(|name| name.to_utf8().map_err(|e| CallbackError::new(e.to_string())))
                .collect::<Result<Vec<_>, _>>()?;
            super::account_state::AccountManager::new(home, names).map(Some)
        })();
        let logs = super::logging::Logs::new();
        let bridge = Self {
            state: Arc::new(Mutex::new(QueryState::default())),
            identity: Arc::new(()),
            ui: Arc::new(Mutex::new(None)),
            mode: Arc::new(Mutex::new(None)),
            startup_notice: Arc::new(Mutex::new(None)),
            logs: logs.clone(),
            #[cfg(test)]
            steer_write_fault: Arc::new(Mutex::new(None)),
            ownership,
            accounts: Arc::new(Mutex::new(accounts)),
            usage_runtime: super::usage::UsageRuntime::default(),
            settings,
            sessions: Arc::new(Mutex::new(super::sessions::SessionStore::from_environment())),
            executable,
            extension_path,
            captures: super::prompt_capture::shared_captures(logs),
        };
        let state = Arc::downgrade(&bridge.state);
        let sessions = Arc::downgrade(&bridge.sessions);
        let rewrite_logs = bridge.logs.clone();
        bridge.ownership.subscribe(
            &bridge.identity,
            Arc::new(move |session, rotate, event| {
                if let (Some(state), Some(sessions)) = (state.upgrade(), sessions.upgrade()) {
                    mark_local_rebuild(&state, &sessions, session, rotate, event, &rewrite_logs)?;
                }
                Ok(())
            }),
        );
        bridge
    }

    #[cfg(test)]
    pub(super) fn inject_steer_failure(&self, error: Option<JsString>) {
        *self.steer_write_fault.lock().unwrap() =
            Some(error.map_or(SteerWriteFault::MissingStream, SteerWriteFault::Rejected));
    }
    pub fn stream(
        &self,
        model: Model,
        context: Context,
        options: Option<SimpleStreamOptions>,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        self.show_startup_notice()?;
        if options
            .as_ref()
            .is_some_and(|options| options.stream.cache_retention == Some(pi_ai::types::CacheRetention::None))
        {
            self.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(format!(
                "provider: one-off summarizer call (cacheRetention none) routed to isolated summary, msgs={}",
                context.messages.len()
            ))?;
            return Ok(super::summaries::stream(
                self.clone(),
                model,
                context,
                options.unwrap_or_default(),
            ));
        }
        self.stream_conversation(model, context, options.unwrap_or_default())
    }

    fn stream_conversation(
        &self,
        model: Model,
        mut context: Context,
        options: SimpleStreamOptions,
    ) -> Result<AssistantMessageEventStream, CallbackError> {
        if let Some(tools) = &mut context.tools {
            tools.retain(|tool| tool.name != "web_search");
        }
        let (sender, stream) = create_assistant_message_event_stream();
        let results = recent_tool_result_ids(&context);
        self.log_stream_request(&context)?;
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let session_key = options.stream.session_id.clone().unwrap_or_else(|| "(none)".into());
        if let Some(failure) = take_matching_tool_failure(&mut state, &session_key, &results) {
            drop(state);
            emit_deferred_tool_failure(sender, &model, failure.error_message);
            return Ok(stream);
        }
        if !state.queries.is_empty() {
            self.logs
                .as_ref()
                .map_err(std::clone::Clone::clone)?
                .debug_extract_results(&context)?;
        }
        let rewritten = self.discard_rewritten_queries(&mut state, &session_key)?;
        let owner = find_parked_query(&state, &session_key, &results);
        if let Some(owner) = owner {
            self.resume_parked_query(owner, &session_key, sender, context)?;
            return Ok(stream);
        }
        let is_reentrant = self.prepare_fresh_query(&mut state, &session_key, &results, &mut context, rewritten)?;
        self.spawn_query(state, model, context, options, sender, is_reentrant)?;
        Ok(stream)
    }

    fn resume_parked_query(
        &self,
        owner: &QueryHandle,
        session_key: &JsString,
        sender: Sender,
        context: Context,
    ) -> Result<(), CallbackError> {
        let cursor = context.messages.len();
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
            .map_err(|error| error.clone())?
            .advance_cursor(session_key, cursor);
        owner
            .sender
            .send(QueryCommand::Resume { sender, context })
            .map_err(|_| CallbackError::new("Claude query ended before tool result delivery"))
    }

    fn log_stream_request(&self, context: &Context) -> Result<(), CallbackError> {
        let active_query = {
            let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            state.primary_query.is_some_and(|id| state.queries.contains_key(&id))
        };
        self.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(format!(
            "provider: streamClaudeAgentSdk called, activeQuery={}, lastMsgRole={}, isReentrant={}",
            active_query,
            context.messages.last().map_or("undefined", |m| match m {
                pi_ai::types::Message::User(_) => "user",
                pi_ai::types::Message::Assistant(_) => "assistant",
                pi_ai::types::Message::ToolResult(_) => "toolResult",
            }),
            active_query
        ))
    }

    fn show_startup_notice(&self) -> Result<(), CallbackError> {
        let ui = self
            .ui
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mode = *self.mode.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let (Some(ui), Some(mode), Some(notice)) = (
            ui,
            mode,
            self.startup_notice
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_mut(),
        ) {
            notice.show(mode, ui.as_ref())?;
        }
        Ok(())
    }

    fn discard_rewritten_queries(&self, state: &mut QueryState, session_key: &JsString) -> Result<bool, CallbackError> {
        let stale_ids = state
            .queries
            .iter()
            .filter_map(|(id, q)| (q.stale && q.session == *session_key).then_some(*id))
            .collect::<Vec<_>>();
        let rewritten = !stale_ids.is_empty();
        if rewritten {
            self.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(
                "provider: history rewritten under a parked query — discarded it, rebuilding from current history",
            )?;
        }
        for id in stale_ids {
            if let Some(query) = state.queries.remove(&id) {
                query.stop.abort(Some(
                    JsValue::String("Context was compacted; this query was discarded.".into()).into(),
                ));
                let _closed = query.sender.send(QueryCommand::Shutdown {
                    reason: "Context was compacted; this query was discarded.".into(),
                });
            }
        }
        Ok(rewritten)
    }

    fn prepare_fresh_query(
        &self,
        state: &mut QueryState,
        session_key: &JsString,
        results: &HashSet<String>,
        context: &mut Context,
        rewritten: bool,
    ) -> Result<bool, CallbackError> {
        state.pending_tool_failures.remove(session_key);
        let continuing_from_tool_results =
            matches!(context.messages.last(), Some(pi_ai::types::Message::ToolResult(_)));
        let is_reentrant = state.primary_query.is_some_and(|id| state.queries.contains_key(&id));
        if is_reentrant && results.is_empty() && matches!(context.messages.last(), Some(pi_ai::types::Message::User(_)))
        {
            let waiting = state
                .primary_query
                .and_then(|id| state.queries.get(&id))
                .map_or(0, |q| {
                    q.observations
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .pending_tool_calls
                });
            self.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(format!("provider: active query user-only call treated as reentrant fresh query, waitingHandlers={waiting}, ctx.msgs={}", context.messages.len()))?;
        }
        self.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(format!(
            "provider: fresh query setup, isReentrant={}, activeContexts={}",
            is_reentrant,
            state.queries.len()
        ))?;
        let quota_retry = state.quota_retry.remove(session_key);
        if !rewritten && !quota_retry && !continuing_from_tool_results {
            self.logs
                .as_ref()
                .map_err(std::clone::Clone::clone)?
                .diag_empty_prompt(
                    context,
                    is_reentrant,
                    state.queries.len(),
                    self.sessions
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .as_ref()
                        .map_err(std::clone::Clone::clone)?
                        .debug_shared_session(session_key),
                )?;
        }
        self.continue_after_rewrite(context, rewritten || quota_retry)?;
        Ok(is_reentrant)
    }

    fn continue_after_rewrite(&self, context: &mut Context, rewritten_or_retried: bool) -> Result<(), CallbackError> {
        let should_continue_after_rewrite = if rewritten_or_retried {
            super::prompt::extract(context)?.is_empty()
        } else {
            false
        };
        if should_continue_after_rewrite {
            self.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(format!(
                "provider: continuing the turn after a rewritten history, {} msgs rebuilt",
                context.messages.len()
            ))?;
            context
                .messages
                .push(pi_ai::types::Message::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text(super::prompt::CONTINUE_AFTER_REWRITE_PROMPT.into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: super::account_state::now_seconds()? * 1000.0,
                }));
        }
        Ok(())
    }

    fn spawn_query(
        &self,
        mut state: std::sync::MutexGuard<'_, QueryState>,
        model: Model,
        context: Context,
        options: SimpleStreamOptions,
        sender: Sender,
        is_reentrant: bool,
    ) -> Result<(), CallbackError> {
        let cwd = stream_cwd(&options)?;
        let session_key = options.stream.session_id.clone().unwrap_or_else(|| "(none)".into());
        state.next_id += 1;
        let id = state.next_id;
        if !is_reentrant {
            state.primary_query = Some(id);
        }
        let (commands, receive) = mpsc::unbounded_channel();
        let observations = Arc::new(Mutex::new(QueryObservations::default()));
        let (settled, completion) = tokio::sync::watch::channel(false);
        let tool_ids = Arc::new(Mutex::new(HashSet::new()));
        let stop = pi_js_compat::abort::AbortController::new();
        let stop_signal = stop.signal();
        state.queries.insert(
            id,
            QueryHandle {
                sender: commands,
                stop,
                tool_ids: tool_ids.clone(),
                session: session_key,
                cwd: cwd.clone(),
                settled: completion,
                observations: observations.clone(),
                stale: false,
            },
        );
        let bridge = self.clone();
        drop(state);
        tokio::spawn(async move {
            let mut actor = QueryActor::new(
                &model,
                &context,
                sender,
                (receive, stop_signal),
                tool_ids,
                &bridge,
                observations,
            );
            let key = options.stream.session_id.clone().unwrap_or_else(|| "(none)".into());
            actor.session_key = key.clone();
            actor.is_reentrant = is_reentrant;
            let launch = bridge.prepare_launch(&model, &context, &options, cwd.clone()).await;
            let (mut result, preserve_shared_session) =
                run_with_quota_replay(&bridge, &mut actor, &model, &context, &options, &cwd, launch).await;
            let mut state = bridge.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if actor.quota_failed {
                state.quota_retry.insert(key.clone());
            }
            let owned = state.queries.remove(&id).is_some();
            if let Err(error) = actor.log_completion(
                &result,
                owned,
                request_aborted(&options),
                &super::models::cli_model_id(&model.id, &bridge.settings),
            ) {
                result = Err(error);
            }
            let failed = result.is_err() || actor.decoder.output.stop_reason == StopReason::Aborted;
            let persist = if owned {
                persist_query_session(&bridge, &mut actor, &key, &cwd, preserve_shared_session, failed)
            } else {
                Ok(())
            };
            let result = result.and(persist);
            let stream_was_detached = actor.current.is_none();
            match result {
                Err(error) => actor.fail(error, request_aborted(&options)),
                Ok(()) => actor.finish(),
            };
            record_query_completion(&mut state, &actor, &key, stream_was_detached);
            settled.send_replace(true);
        });
        Ok(())
    }

    pub(super) fn report_leaks(&self, label: &str) -> Result<(), CallbackError> {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut contexts, mut calls, mut streams) = (0, 0, 0);
        for query in state.queries.values() {
            let observation = query
                .observations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if observation.active {
                contexts += 1;
                calls += observation.pending_tool_calls;
                streams += usize::from(observation.prompt_stream);
            }
        }
        if contexts == 0 && calls == 0 && streams == 0 {
            return Ok(());
        }
        self.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(format!(
            "WARNING: {label} left state behind — contexts={contexts} pendingToolCalls={calls} promptStreams={streams}"
        ))
    }
    pub fn clear_sessions(&self, event: &str) -> Result<(), CallbackError> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending_tool_failures
            .clear();
        let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let store = sessions.as_mut().map_err(|e| e.clone())?;
        let count = store.mirror_count();
        let logs = self.logs.as_ref().map_err(std::clone::Clone::clone)?;
        logs.debug(format!(
            "{event}: clearing {count} shared session{}",
            if count == 1 { "" } else { "s" }
        ))?;
        store.clear();
        if self.ownership.release(&self.identity) {
            logs.debug(format!("{event}: clearing ACTIVE_STREAM_SIMPLE_KEY"))?;
        }
        Ok(())
    }

    pub fn mark_rebuild(&self, session: &JsString, rotate: bool, event: &str) -> Result<(), CallbackError> {
        self.ownership.mark_rebuild(session, rotate, event)
    }

    pub async fn shutdown(&self, session: &JsString, reason: &JsString) -> Result<(), CallbackError> {
        let queries = {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let ids = state
                .queries
                .iter()
                .filter_map(|(id, q)| (&q.session == session).then_some(*id))
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| state.queries.remove(&id))
                .collect::<Vec<_>>()
        };
        for query in queries {
            query.stop.abort(Some(JsValue::String(reason.clone()).into()));
            let mut settled = query.settled;
            if query
                .sender
                .send(QueryCommand::Shutdown { reason: reason.clone() })
                .is_err()
                && !*settled.borrow()
            {
                return Err(CallbackError::new("Claude query ended before shutdown delivery"));
            }
            while !*settled.borrow_and_update() {
                settled
                    .changed()
                    .await
                    .map_err(|_| CallbackError::new("Claude query ended without settlement"))?;
            }
        }
        Ok(())
    }

    pub async fn end_turn(&self, session: &JsString, context: Context) -> Result<(), CallbackError> {
        let last_assistant = context.messages.iter().rev().find_map(|message| match message {
            pi_ai::types::Message::Assistant(message) => Some(message),
            _ => None,
        });
        if last_assistant.is_none_or(|m| m.stop_reason != StopReason::ToolUse) {
            return Ok(());
        }
        self.logs
            .as_ref()
            .map_err(std::clone::Clone::clone)?
            .debug_extract_results(&context)?;
        let results = recent_tool_result_ids(&context);
        let owner = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .queries
            .values()
            .find(|query| {
                &query.session == session
                    && query
                        .tool_ids
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .iter()
                        .any(|id| results.contains(id))
            })
            .map(|q| (q.sender.clone(), q.settled.clone()));
        if let Some((sender, mut settled)) = owner {
            self.logs.as_ref().map_err(std::clone::Clone::clone)?.debug(format!(
                "provider: pi run ended on {} tool result(s); closing the CC turn",
                results.len()
            ))?;
            if sender.send(QueryCommand::EndTurn { context }).is_err() && !*settled.borrow() {
                return Err(CallbackError::new(
                    "Claude query ended before terminating tool delivery",
                ));
            }
            while !*settled.borrow_and_update() {
                settled
                    .changed()
                    .await
                    .map_err(|_| CallbackError::new("Claude query ended without settlement"))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod teardown_tests;
