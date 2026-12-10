//! The spawned half of a Claude query: drives its actor and records the outcome.

use super::*;

/// The query ends owned by the spawned task; the other ends live in its [`QueryHandle`].
pub(super) struct QueryTask {
    id: u64,
    cwd: PathBuf,
    is_reentrant: bool,
    settled: tokio::sync::watch::Sender<bool>,
    actor_channels: QueryActorChannels,
}

struct QueryActorChannels {
    commands: mpsc::UnboundedReceiver<QueryCommand>,
    stop_signal: pi_js_compat::abort::AbortSignal,
    tool_ids: Arc<Mutex<HashSet<String>>>,
    observations: Arc<Mutex<QueryObservations>>,
}

impl QueryTask {
    /// Creates the task and the registry handle of query `id`.
    pub(super) fn new(id: u64, session: JsString, cwd: PathBuf, is_reentrant: bool) -> (Self, QueryHandle) {
        let (sender, commands) = mpsc::unbounded_channel();
        let observations = Arc::new(Mutex::new(QueryObservations::default()));
        let (settled, completion) = tokio::sync::watch::channel(false);
        let tool_ids = Arc::new(Mutex::new(HashSet::new()));
        let stop = pi_js_compat::abort::AbortController::new();
        let stop_signal = stop.signal();
        let handle = QueryHandle {
            sender,
            stop,
            tool_ids: tool_ids.clone(),
            session,
            cwd: cwd.clone(),
            settled: completion,
            observations: observations.clone(),
            stale: false,
        };
        let actor_channels = QueryActorChannels {
            commands,
            stop_signal,
            tool_ids,
            observations,
        };
        let task = Self {
            id,
            cwd,
            is_reentrant,
            settled,
            actor_channels,
        };
        (task, handle)
    }

    pub(super) async fn run(
        self,
        bridge: &BridgeProvider,
        model: Model,
        context: Context,
        options: SimpleStreamOptions,
        sender: Sender,
    ) {
        let key = options.stream.session_id.clone().unwrap_or_else(|| "(none)".into());
        let mut actor = self.actor_channels.into_actor(&model, &context, sender, bridge);
        actor.session_key = key.clone();
        actor.is_reentrant = self.is_reentrant;
        let launch = bridge
            .prepare_launch(&model, &context, &options, self.cwd.clone())
            .await;
        let (mut result, preserve_shared_session) =
            run_with_quota_replay(bridge, &mut actor, &model, &context, &options, &self.cwd, launch).await;
        let mut state = bridge.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if actor.quota_failed {
            state.quota_retry.insert(key.clone());
        }
        let owned = state.queries.remove(&self.id).is_some();
        let model_id = super::super::models::cli_model_id(&model.id, &bridge.settings);
        if let Err(error) = actor.log_completion(&result, owned, request_aborted(&options), &model_id) {
            result = Err(error);
        }
        let failed = result.is_err() || actor.decoder.output.stop_reason == StopReason::Aborted;
        let persist = if owned {
            persist_query_session(bridge, &mut actor, &key, &self.cwd, preserve_shared_session, failed)
        } else {
            Ok(())
        };
        let stream_was_detached = finish_actor(&mut actor, result.and(persist), request_aborted(&options));
        record_query_completion(&mut state, &actor, &key, stream_was_detached);
        self.settled.send_replace(true);
    }
}

impl QueryActorChannels {
    fn into_actor(self, model: &Model, context: &Context, sender: Sender, bridge: &BridgeProvider) -> QueryActor {
        QueryActor::new(
            model,
            context,
            sender,
            (self.commands, self.stop_signal),
            self.tool_ids,
            bridge,
            self.observations,
        )
    }
}

/// Ends the actor's stream with `result`; returns whether the stream was already detached.
fn finish_actor(actor: &mut QueryActor, result: Result<(), CallbackError>, aborted: bool) -> bool {
    let stream_was_detached = actor.current.is_none();
    match result {
        Err(error) => actor.fail(error, aborted),
        Ok(()) => actor.finish(),
    }
    stream_was_detached
}
