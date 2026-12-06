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

fn emit_deferred_tool_failure(sender: Sender, model: &Model, error_message: JsString) {
    let mut decoder = StreamDecoder::new(model);
    decoder.output.stop_reason = StopReason::Error;
    decoder.output.error_message = Some(error_message);
    for event in decoder.finish_events() {
        sender.push(event);
    }
    sender.end(None);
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
        mut context: Context,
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
        if let Some(tools) = &mut context.tools {
            tools.retain(|tool| tool.name != "web_search");
        }
        let options = options.unwrap_or_default();
        let (sender, stream) = create_assistant_message_event_stream();
        let results = recent_tool_result_ids(&context);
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
        ))?;
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let session_key = options.stream.session_id.clone().unwrap_or_else(|| "(none)".into());
        if let Some(failure) = state
            .pending_tool_failures
            .get(&session_key)
            .filter(|failure| results.iter().any(|id| failure.tool_call_ids.contains(id)))
            .cloned()
        {
            state.pending_tool_failures.remove(&session_key);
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
        let owner = state.queries.values().find(|query| {
            query.session == session_key
                && query
                    .tool_ids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|id| results.contains(id))
        });
        if let Some(owner) = owner {
            let cursor = context.messages.len();
            self.sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_mut()
                .map_err(|error| error.clone())?
                .advance_cursor(&session_key, cursor);
            owner
                .sender
                .send(QueryCommand::Resume { sender, context })
                .map_err(|_| CallbackError::new("Claude query ended before tool result delivery"))?;
            return Ok(stream);
        }
        let is_reentrant = self.prepare_fresh_query(&mut state, &session_key, &results, &mut context, rewritten)?;
        self.spawn_query(state, model, context, options, sender, is_reentrant)?;
        Ok(stream)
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
        let should_continue_after_rewrite = if rewritten || quota_retry {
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
        Ok(is_reentrant)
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
        let cwd = options
            .stream
            .cwd
            .as_ref()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| CallbackError::new("claude-bridge: stream options.cwd is required"))?;
        let cwd = PathBuf::from(
            cwd.to_utf8()
                .map_err(|_| CallbackError::new("Invalid Claude working directory"))?,
        );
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
                options
                    .stream
                    .request
                    .signal
                    .as_ref()
                    .is_some_and(pi_js_compat::abort::AbortSignal::aborted),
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
                Err(error) => actor.fail(
                    error,
                    options
                        .stream
                        .request
                        .signal
                        .as_ref()
                        .is_some_and(pi_js_compat::abort::AbortSignal::aborted),
                ),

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
mod teardown_tests {
    use super::*;

    #[test]
    fn claude_bridge_quota_rejection_classification_matches_source() {
        let disabled: JsString = "Your organization has disabled Claude subscription access for Claude Code · Use an Anthropic API key instead, or ask your admin to enable access".into();
        let rejection =
            js_json::parse_lossless(r#"{"rateLimitType":"five_hour","resetsAt":123,"errorCode":"quota"}"#).unwrap();
        assert_eq!(quota_rejection(&disabled, Some(&rejection)), None);
        for window in [
            "five_hour",
            "seven_day",
            "seven_day_opus",
            "seven_day_sonnet",
            "seven_day_overage_included",
        ] {
            let rejection =
                js_json::parse_lossless(format!(r#"{{"rateLimitType":"{window}","resetsAt":123}}"#)).unwrap();
            assert_eq!(quota_rejection(&"quota".into(), Some(&rejection)), Some(Some(123.0)));
        }
        let credits =
            js_json::parse_lossless(r#"{"rateLimitType":"five_hour","resetsAt":123,"errorCode":"credits_required"}"#)
                .unwrap();
        assert_eq!(quota_rejection(&"quota".into(), Some(&credits)), None);
        assert_eq!(quota_rejection(&"quota".into(), None), None);
    }

    #[test]
    fn claude_bridge_rewrite_events_fan_out_the_source_labels_and_mirror_branches() {
        let dir = tempfile::tempdir().unwrap();
        let owner = super::super::ownership::Ownership::default();
        let identity = Arc::new(());
        let state = Arc::new(Mutex::new(QueryState::default()));
        let sessions = Arc::new(Mutex::new(Ok(super::super::sessions::SessionStore::at(
            dir.path().join("cc"),
            dir.path().join("agent"),
        ))));
        let mut logs = super::super::logging::Logs::new().unwrap();
        logs.enabled = true;
        logs.debug("rewrite probe").unwrap();
        let hook_state = state;
        let hook_sessions = sessions.clone();
        let hook_logs = Ok(logs.clone());
        owner.subscribe(
            &identity,
            Arc::new(move |key, rotate, event| {
                mark_local_rebuild(&hook_state, &hook_sessions, key, rotate, event, &hook_logs)
            }),
        );
        let key = JsString::from("rewrite-log");
        owner.mark_rebuild(&key, false, "session_compact").unwrap();
        sessions
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .record(&key, "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(), 2, dir.path())
            .unwrap();
        owner.mark_rebuild(&key, false, "session_tree").unwrap();
        let text = std::fs::read_to_string(super::super::logging::debug_path().unwrap()).unwrap();
        let lines = text
            .lines()
            .filter_map(|line| {
                line.split_once(&format!("[{}] ", logs.module_id))
                    .map(|(_, message)| message)
            })
            .filter(|line| *line != "rewrite probe")
            .collect::<Vec<_>>();
        assert_eq!(
            lines,
            vec![
                "session_compact: history rewritten, no session to mark yet",
                "session_tree: marking needsRebuild on session aaaaaaaa"
            ]
        );
    }
    #[test]
    fn claude_bridge_teardown_resolves_all_mcp_calls_with_plain_reason_and_clears_queued_results() {
        let model = pi_ai::providers::models_data::builtin_model("anthropic", "claude-opus-5-5").unwrap();
        let context = Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        };
        let bridge = BridgeProvider::new(JsValue::Null, Err(CallbackError::new("unused")));
        let (sender, _) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
        let (_, commands) = mpsc::unbounded_channel();
        let stop = pi_js_compat::abort::AbortController::new();
        let mut actor = QueryActor::new(
            &model,
            &context,
            sender,
            (commands, stop.signal()),
            Arc::new(Mutex::new(HashSet::new())),
            &bridge,
            Arc::new(Mutex::new(QueryObservations::default())),
        );
        for (tool, id) in [("first", 1.0), ("second", 2.0)] {
            let frame = JsValue::object([
                ("request_id", JsValue::String(tool.into())),
                (
                    "request",
                    JsValue::object([("message", JsValue::object([("id", JsValue::Number(id))]))]),
                ),
            ]);
            actor.pending_calls.insert(tool.into(), frame);
            actor.pending_results.insert(tool.into(), JsValue::Null);
        }
        let frames = actor.drain_pending_calls(&"Operation aborted".into());
        assert_eq!(frames,js_json::parse_lossless(r#"[{"type":"control_response","response":{"subtype":"success","request_id":"first","response":{"mcp_response":{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"Operation aborted"}]}}}}},{"type":"control_response","response":{"subtype":"success","request_id":"second","response":{"mcp_response":{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"Operation aborted"}]}}}}}]"#).unwrap().as_array().unwrap().to_vec());
        assert!(actor.pending_calls.is_empty());
        assert!(actor.pending_results.is_empty());
    }
}
