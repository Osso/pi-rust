//! Session inventory (`core/session-directory.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pi_js_compat::collator::{locale_compare, locale_compare_utf16};
use pi_js_compat::js_json::JsString;

use crate::core::runtime_process::is_pi_runtime_process_alive;
use crate::core::session_control_db::{
    ControlDbError, RuntimeMailboxListener, SessionMetadata, list_active_main_session_metadata,
    list_active_session_metadata, list_main_runtime_mailbox_listeners, list_runtime_mailbox_listeners,
    list_runtime_mailbox_listeners_for_main_session, list_session_health_of, read_session_health,
    retire_listed_main_listener, write_listed_session_health,
};
use crate::core::session_health::{
    SESSION_CHECK_STALE_MS, SessionCheckStatus, SessionDirectoryEntry, SessionHealthRecord, SessionLiveStatus,
    binding_heartbeat_is_fresh, derive_live_status, empty_session_health, end_session_health,
    is_session_eligible_to_receive, now_millis, parse_goal_objective,
};
use crate::utils::iso_time::format_iso_millis;

/// Runtime process liveness probe, injected for deterministic tests.
pub type RuntimeProcessProbe = Arc<dyn Fn(u32) -> bool + Send + Sync>;

#[derive(Clone, Default)]
pub struct SessionDirectoryOptions {
    /// Fixed `Date.now()` milliseconds; defaults to the wall clock.
    pub now_ms: Option<i64>,
    pub include_ended: Option<bool>,
    pub include_subagents: Option<bool>,
    pub is_runtime_process_alive: Option<RuntimeProcessProbe>,
}

#[derive(Debug, Clone)]
struct CurrentMainSessionBinding {
    foreign_namespace: Option<u64>,
    pid: u32,
    updated_at: String,
    heartbeat_fresh: bool,
}

fn resolve_now_ms(options: &SessionDirectoryOptions) -> i64 {
    options.now_ms.unwrap_or_else(now_millis)
}

fn runtime_probe(options: &SessionDirectoryOptions) -> RuntimeProcessProbe {
    options
        .is_runtime_process_alive
        .clone()
        .unwrap_or_else(|| Arc::new(is_pi_runtime_process_alive))
}

fn health_by_session_id(
    control_db_path: &JsString,
    metadata: &[SessionMetadata],
) -> Result<HashMap<JsString, SessionHealthRecord>, ControlDbError> {
    let health = list_session_health_of(control_db_path, metadata.iter().map(|row| &row.id))?;
    Ok(health
        .into_iter()
        .map(|health| (health.session_id.clone(), health))
        .collect())
}

fn newest_metadata_by_session_id(metadata: Vec<SessionMetadata>) -> Vec<SessionMetadata> {
    let mut seen_session_ids = HashSet::new();
    metadata
        .into_iter()
        .filter(|row| seen_session_ids.insert(row.id.clone()))
        .collect()
}

/// `reconcileSessionRuntimeBindings`.
pub fn reconcile_session_runtime_bindings(
    control_db_path: &JsString,
    options: &SessionDirectoryOptions,
) -> Result<(), ControlDbError> {
    reconcile_current_main_session_bindings(control_db_path, options, None).map(|_| ())
}

/// Another live Pi process that writes `session_id`, after retiring dead main listeners. Rust-only:
/// an in-process child agent holds its transcript under its agent ID, so those listeners count too.
pub fn find_other_session_writer(
    control_db_path: &JsString,
    session_id: &JsString,
    options: &SessionDirectoryOptions,
) -> Result<Option<u32>, ControlDbError> {
    let probe = runtime_probe(options);
    let (bindings, _) = reconcile_current_main_session_bindings(control_db_path, options, Some(session_id))?;
    let own_pid = std::process::id();
    if let Some(pid) = bindings
        .get(session_id)
        .filter(|binding| binding.foreign_namespace.is_some() || binding.pid != own_pid)
        .map(|binding| binding.pid)
    {
        return Ok(Some(pid));
    }
    let listeners = list_runtime_mailbox_listeners(control_db_path)?;
    let now = resolve_now_ms(options);
    Ok(listeners
        .into_iter()
        .filter(|listener| &listener.session_id == session_id && listener.agent_id.is_some())
        .find(|listener| match listener.foreign_namespace {
            Some(_) => binding_heartbeat_is_fresh(&listener.updated_at, now),
            None => listener.pid != own_pid && probe(listener.pid),
        })
        .map(|listener| listener.pid))
}

/// Returns the live main-session bindings and the time they were judged at. The time is read
/// after the listener rows, so a heartbeat refreshed between the two
/// reads is never in the future and never marks a live session ended. Approved fix 2026-12-05.
fn reconcile_current_main_session_bindings(
    control_db_path: &JsString,
    options: &SessionDirectoryOptions,
    main_session_id: Option<&JsString>,
) -> Result<(HashMap<JsString, CurrentMainSessionBinding>, i64), ControlDbError> {
    let mut listeners = match main_session_id {
        Some(id) => list_runtime_mailbox_listeners_for_main_session(control_db_path, id)?,
        None => list_main_runtime_mailbox_listeners(control_db_path)?,
    };
    let now_ms = resolve_now_ms(options);
    let probe = runtime_probe(options);
    listeners.retain(|listener| listener.agent_id.is_none());
    listeners.sort_by(compare_listeners_newest_first);
    let mut seen_pids = HashSet::new();
    let mut bindings = HashMap::new();
    for listener in listeners {
        let key = (listener.foreign_namespace, listener.pid);
        let binding = probe_main_binding(&listener, now_ms, &probe);
        if let Some(binding) = binding
            && seen_pids.insert(key)
        {
            bindings.insert(listener.session_id, binding);
        } else {
            retire_listed_main_listener(control_db_path, &listener)?;
        }
    }
    Ok((bindings, now_ms))
}

fn probe_main_binding(
    listener: &RuntimeMailboxListener,
    now: i64,
    probe: &RuntimeProcessProbe,
) -> Option<CurrentMainSessionBinding> {
    let heartbeat_fresh = binding_heartbeat_is_fresh(&listener.updated_at, now);
    let alive = match listener.foreign_namespace {
        // All main workers of a managed project share one keeper PID namespace. A foreign
        // main listener belongs to an earlier keeper; retire it before registering the new writer.
        #[cfg(target_os = "linux")]
        Some(_) if crate::config::is_project_worker() => false,
        Some(_) => heartbeat_fresh,
        None => probe(listener.pid),
    };
    alive.then(|| CurrentMainSessionBinding {
        pid: listener.pid,
        foreign_namespace: listener.foreign_namespace,
        updated_at: listener.updated_at.clone(),
        heartbeat_fresh,
    })
}

/// Newest `updated_at` first; ties ordered by session ID.
fn compare_listeners_newest_first(
    left: &crate::core::session_control_db::RuntimeMailboxListener,
    right: &crate::core::session_control_db::RuntimeMailboxListener,
) -> std::cmp::Ordering {
    locale_compare(&right.updated_at, &left.updated_at)
        .then_with(|| locale_compare_utf16(left.session_id.units(), right.session_id.units()))
}

fn synchronized_bound_session_health(
    existing: &SessionHealthRecord,
    binding: &CurrentMainSessionBinding,
    now_iso: &str,
) -> Option<SessionHealthRecord> {
    let same_generation = existing.pid == Some(binding.pid) && existing.agent_generation > 0;
    let agent_generation = if same_generation {
        existing.agent_generation
    } else {
        existing.agent_generation + 1
    };
    let (check_status, last_checked_at) = if binding.heartbeat_fresh {
        (SessionCheckStatus::Ok, binding.updated_at.clone())
    } else {
        (SessionCheckStatus::Timeout, now_iso.to_owned())
    };
    let already_synced = existing.pid == Some(binding.pid)
        && existing.last_active_at.as_deref() == Some(binding.updated_at.as_str())
        && existing.last_checked_at.as_deref() == Some(last_checked_at.as_str())
        && existing.check_status == check_status
        && existing.checked_generation == Some(agent_generation);
    if already_synced {
        return None;
    }
    Some(SessionHealthRecord {
        pid: Some(binding.pid),
        agent_generation,
        last_active_at: Some(binding.updated_at.clone()),
        last_checked_at: Some(last_checked_at),
        check_status,
        checked_generation: Some(agent_generation),
        check_latency_ms: Some(0),
        updated_at: now_iso.to_owned(),
        ..existing.clone()
    })
}

fn sync_bound_session_health(
    control_db_path: &JsString,
    session_id: &JsString,
    binding: &CurrentMainSessionBinding,
    health_map: &mut HashMap<JsString, SessionHealthRecord>,
    now_iso: &str,
) -> Result<(), ControlDbError> {
    // The map holds only listed sessions; tool sessions and sub-agents can have a binding too.
    let existing = match health_map.get(session_id) {
        Some(health) => Some(health.clone()),
        None => read_session_health(control_db_path, session_id)?,
    };
    let existing = existing.unwrap_or_else(|| empty_session_health(session_id, now_iso));
    let Some(next) = synchronized_bound_session_health(&existing, binding, now_iso) else {
        return Ok(());
    };
    write_listed_session_health(control_db_path, &next)?;
    health_map.insert(session_id.clone(), next);
    Ok(())
}

fn retire_unbound_session_health_if_needed(
    control_db_path: &JsString,
    metadata: &SessionMetadata,
    health_map: &mut HashMap<JsString, SessionHealthRecord>,
    bindings: &HashMap<JsString, CurrentMainSessionBinding>,
    now_iso: &str,
) -> Result<(), ControlDbError> {
    let existing = health_map
        .get(&metadata.id)
        .cloned()
        .unwrap_or_else(|| empty_session_health(&metadata.id, now_iso));
    // Generation 0 is a creation claim whose runtime has not registered yet; it is not ended.
    if bindings.contains_key(&metadata.id) || existing.pid.is_none() || existing.agent_generation == 0 {
        health_map.insert(metadata.id.clone(), existing);
        return Ok(());
    }
    let retired = end_session_health(&existing, now_iso);
    write_listed_session_health(control_db_path, &retired)?;
    health_map.insert(metadata.id.clone(), retired);
    Ok(())
}

fn ensure_health_synced_from_listeners(
    control_db_path: &JsString,
    metadata: &[SessionMetadata],
    health_map: &mut HashMap<JsString, SessionHealthRecord>,
    bindings: &HashMap<JsString, CurrentMainSessionBinding>,
    now_ms: i64,
) -> Result<(), ControlDbError> {
    let now_iso = format_iso_millis(now_ms);
    for (session_id, binding) in bindings {
        sync_bound_session_health(control_db_path, session_id, binding, health_map, &now_iso)?;
    }
    for row in metadata {
        retire_unbound_session_health_if_needed(control_db_path, row, health_map, bindings, &now_iso)?;
    }
    Ok(())
}

fn to_directory_entry(metadata: &SessionMetadata, health: &SessionHealthRecord, now_ms: i64) -> SessionDirectoryEntry {
    let last_active_at = health
        .last_active_at
        .clone()
        .unwrap_or_else(|| metadata.modified_at.clone());
    SessionDirectoryEntry {
        session_id: metadata.id.clone(),
        session_path: metadata.session_path.clone(),
        pid: health.pid,
        status: derive_live_status(health, Some(&last_active_at), now_ms, SESSION_CHECK_STALE_MS),
        started_at: metadata.created_at.clone(),
        last_active_at: Some(last_active_at),
        name: metadata.name.clone(),
        goal: parse_goal_objective(metadata.goal_json.as_ref()),
        cwd: (!metadata.cwd.is_empty()).then(|| metadata.cwd.clone()),
        last_checked_at: health.last_checked_at.clone(),
        check_status: health.check_status,
        check_latency_ms: health.check_latency_ms,
        agent_generation: health.agent_generation,
        checked_generation: health.checked_generation,
        eligible_to_receive: is_session_eligible_to_receive(health),
        unloaded: None,
        start_error: None,
    }
}

/// `readSessionDirectoryEntry`: reconcile only the selected metadata row and its PID competitors.
pub fn read_session_directory_entry(
    control_db_path: &JsString,
    metadata: &SessionMetadata,
    options: &SessionDirectoryOptions,
) -> Result<SessionDirectoryEntry, ControlDbError> {
    let stored_health = read_session_health(control_db_path, &metadata.id)?;
    let (bindings, now_ms) = reconcile_current_main_session_bindings(control_db_path, options, Some(&metadata.id))?;
    let now_iso = format_iso_millis(now_ms);
    let health = stored_health.unwrap_or_else(|| empty_session_health(&metadata.id, &now_iso));
    let mut health_map = HashMap::from([(metadata.id.clone(), health.clone())]);
    if let Some(binding) = bindings.get(&metadata.id) {
        sync_bound_session_health(control_db_path, &metadata.id, binding, &mut health_map, &now_iso)?;
    } else {
        retire_unbound_session_health_if_needed(control_db_path, metadata, &mut health_map, &bindings, &now_iso)?;
    }
    Ok(to_directory_entry(
        metadata,
        health_map.get(&metadata.id).unwrap_or(&health),
        now_ms,
    ))
}

/// `listSessions`.
pub fn list_sessions(
    control_db_path: &JsString,
    options: &SessionDirectoryOptions,
) -> Result<Vec<SessionDirectoryEntry>, ControlDbError> {
    let metadata_rows = if options.include_subagents == Some(true) {
        list_active_session_metadata(control_db_path)?
    } else {
        list_active_main_session_metadata(control_db_path)?
    };
    let metadata = newest_metadata_by_session_id(metadata_rows);
    let mut health_map = health_by_session_id(control_db_path, &metadata)?;
    let (bindings, now_ms) = reconcile_current_main_session_bindings(control_db_path, options, None)?;
    let now_iso = format_iso_millis(now_ms);
    ensure_health_synced_from_listeners(control_db_path, &metadata, &mut health_map, &bindings, now_ms)?;
    Ok(metadata
        .iter()
        .map(|row| {
            let health = health_map
                .get(&row.id)
                .cloned()
                .unwrap_or_else(|| empty_session_health(&row.id, &now_iso));
            to_directory_entry(row, &health, now_ms)
        })
        .filter(|entry| options.include_ended != Some(false) || entry.status != SessionLiveStatus::Ended)
        .collect())
}
