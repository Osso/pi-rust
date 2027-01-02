//! Persisted descendant reconciliation before child terminalization.

use std::sync::Arc;
use std::time::Duration;

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::JsString;

use crate::core::multi_agent_store::{AgentLifecycle, MultiAgentStore, is_active_lifecycle};
use crate::core::session_control_db::read_newer_descendant_agents;

const DESCENDANT_RECONCILIATION_POLL_INTERVAL: Duration = Duration::from_millis(250);

pub async fn wait_for_active_descendants(
    store: &MultiAgentStore,
    agent_id: &JsString,
    signal: Option<&AbortSignal>,
) -> Result<(), JsString> {
    if should_finish(store, agent_id, signal)? {
        return Ok(());
    }
    let notify = Arc::new(tokio::sync::Notify::new());
    let listener = Arc::clone(&notify);
    let _subscription = store.subscribe_agent_updates(move |_, _| {
        listener.notify_one();
        Ok(())
    });
    loop {
        if should_finish(store, agent_id, signal)? {
            return Ok(());
        }
        let cancelled = async {
            match signal {
                Some(signal) if !signal.aborted() => {
                    signal.wait().await;
                }
                _ => std::future::pending().await,
            }
        };
        tokio::select! {
            () = cancelled => {},
            () = notify.notified() => {},
            () = tokio::time::sleep(DESCENDANT_RECONCILIATION_POLL_INTERVAL) => {},
        }
    }
}

fn should_finish(store: &MultiAgentStore, agent_id: &JsString, signal: Option<&AbortSignal>) -> Result<bool, JsString> {
    refresh_persisted_descendant_snapshots(store, agent_id)?;
    let active = store
        .list_descendants(agent_id)
        .iter()
        .any(|agent| is_active_lifecycle(agent.lifecycle));
    let cancelling = store
        .get_agent(agent_id)
        .is_some_and(|agent| agent.lifecycle == AgentLifecycle::Cancelling);
    let can_stop_for_abort = signal.is_some_and(AbortSignal::aborted) && !cancelling;
    Ok(!active || can_stop_for_abort)
}

fn refresh_persisted_descendant_snapshots(store: &MultiAgentStore, agent_id: &JsString) -> Result<(), JsString> {
    let Some(persistence) = store.get_persistence_target() else {
        return Ok(());
    };
    let is_newer = |id: &JsString, revision| store.get_agent(id).is_none_or(|current| revision > current.revision);
    let newer = read_newer_descendant_agents(
        &persistence.control_db_path,
        &persistence.session_path,
        agent_id,
        is_newer,
    )
    .map_err(|error| error.message().to_owned())?;
    for descendant in &newer {
        store
            .publish_lifecycle_coordinator_snapshot(descendant)
            .map_err(|error| error.message)?;
    }
    Ok(())
}
