//! Runtime mailbox listener registration, replacement, retirement and lookup.

use super::super::runtime_identity::foreign_listener_namespace;
use super::*;
use crate::core::session_control_db::connection::skip_while_locked;
use crate::core::session_health::{binding_heartbeat_is_fresh, now_millis};

struct RuntimeMailboxRegistration {
    options: RuntimeMailboxRegistrationOptions,
    pid: u32,
    recipient: RuntimeMailboxAddress,
    runtime_instance_id: String,
    session_path: Option<JsString>,
}

struct RuntimeMailboxRegistrationSnapshot {
    health: Option<SessionHealthRecord>,
    listener: Option<RuntimeMailboxListenerRow>,
}

struct RuntimeMailboxRegistrationPlan {
    now_iso: String,
    should_reconcile_replacement: bool,
    snapshot: RuntimeMailboxRegistrationSnapshot,
}

/// `registerRuntimeMailboxListener`.
pub fn register_runtime_mailbox_listener(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
    pid: u32,
    session_path: Option<&JsString>,
    options: RuntimeMailboxRegistrationOptions,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    let runtime_instance_id = match options.runtime_instance_id.clone() {
        Some(runtime_instance_id) => runtime_instance_id,
        None => get_runtime_process_instance_id()?.to_owned(),
    };
    let registration = RuntimeMailboxRegistration {
        runtime_instance_id,
        options,
        pid,
        recipient: recipient.clone(),
        session_path: session_path.cloned(),
    };
    with_control_db(&control_db_path, |db| {
        for _ in 0..RUNTIME_MAILBOX_REGISTRATION_MAX_ATTEMPTS {
            let plan = prepare_runtime_mailbox_registration(db, &registration)?;
            if commit_runtime_mailbox_registration(db, &registration, &plan)? {
                return Ok(());
            }
        }
        Err(ControlDbError::new(js_format!(
            "Runtime mailbox listener changed repeatedly while registering session {}",
            registration.recipient.session_id
        )))
    })?;
    if pid != std::process::id() || registration.runtime_instance_id != get_runtime_process_instance_id()? {
        return Ok(());
    }
    let Some(is_accepted) = registration.options.is_mailbox_store_ref_accepted.as_ref() else {
        return Ok(());
    };
    recover_dead_runtime_mailbox_claims(control_db_path, recipient, is_accepted.as_ref())?;
    Ok(())
}

/// Register a temporary agent-scoped route and return its identity-checked cleanup action.
pub fn register_temporary_runtime_mailbox_waiter(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
) -> Result<impl FnOnce() -> Result<(), ControlDbError>, ControlDbError> {
    let Some(agent_id) = recipient.agent_id.as_ref() else {
        return Err(ControlDbError::new("Temporary mailbox route requires an agent ID"));
    };
    let control_db_path = control_db_path.into();
    let pid = std::process::id();
    let runtime_instance_id = get_runtime_process_instance_id()?.to_owned();
    let registration = RuntimeMailboxRegistration {
        options: RuntimeMailboxRegistrationOptions::default(),
        pid,
        recipient: recipient.clone(),
        runtime_instance_id: runtime_instance_id.clone(),
        session_path: None,
    };
    insert_temporary_runtime_mailbox_listener(
        &control_db_path,
        &registration,
        &crate::utils::iso_time::now_iso_string(),
    )?;

    let session_id = recipient.session_id.clone();
    let agent_id_key = runtime_mailbox_agent_id_key(Some(agent_id));
    Ok(move || {
        with_control_db(&control_db_path, |db| {
            db.execute(
                DELETE_TEMPORARY_RUNTIME_MAILBOX_LISTENER_SQL,
                params![session_id, agent_id_key, pid, runtime_instance_id],
            )?;
            Ok(())
        })
    })
}

fn insert_temporary_runtime_mailbox_listener(
    control_db_path: &JsString,
    registration: &RuntimeMailboxRegistration,
    now_iso: &str,
) -> Result<(), ControlDbError> {
    let recipient = &registration.recipient;
    with_control_db(control_db_path, |db| {
        if read_runtime_mailbox_listener_row(db, recipient)?.is_some() {
            return Err(ControlDbError::new(js_format!(
                "Temporary mailbox route already exists for {}",
                recipient.session_id
            )));
        }
        db.execute(
            UPSERT_RUNTIME_MAILBOX_LISTENER_SQL,
            params![
                recipient.session_id,
                runtime_mailbox_agent_id_key(recipient.agent_id.as_ref()),
                registration.pid,
                registration.runtime_instance_id,
                Option::<String>::None,
                Option::<String>::None,
                Option::<String>::None,
                now_iso
            ],
        )?;
        Ok(())
    })
}

fn prepare_runtime_mailbox_registration(
    db: &Connection,
    registration: &RuntimeMailboxRegistration,
) -> Result<RuntimeMailboxRegistrationPlan, ControlDbError> {
    let snapshot = read_runtime_mailbox_registration_snapshot(db, &registration.recipient)?;
    let runtime_owner_changed = snapshot.listener.as_ref().is_none_or(|listener| {
        listener.pid != registration.pid
            || listener.runtime_instance_id.as_deref() != Some(registration.runtime_instance_id.as_str())
    });
    let should_reconcile_replacement = registration.recipient.agent_id.is_none()
        && registration.options.reconcile_runtime_replacement != Some(false)
        && runtime_owner_changed;
    if should_reconcile_replacement {
        assert_runtime_replacement_allowed(db, registration, &snapshot)?;
    }
    Ok(RuntimeMailboxRegistrationPlan {
        now_iso: crate::utils::iso_time::now_iso_string(),
        should_reconcile_replacement,
        snapshot,
    })
}

fn commit_runtime_mailbox_registration(
    db: &Connection,
    registration: &RuntimeMailboxRegistration,
    plan: &RuntimeMailboxRegistrationPlan,
) -> Result<bool, ControlDbError> {
    with_immediate_transaction(db, |db| {
        let current = read_runtime_mailbox_registration_snapshot(db, &registration.recipient)?;
        if !runtime_mailbox_registration_snapshots_equal(&plan.snapshot, &current) {
            return Ok(false);
        }
        register_runtime_mailbox_listener_in_transaction(
            db,
            registration,
            &plan.now_iso,
            plan.should_reconcile_replacement,
        )?;
        Ok(true)
    })
}

fn read_runtime_mailbox_registration_snapshot(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
) -> Result<RuntimeMailboxRegistrationSnapshot, ControlDbError> {
    Ok(RuntimeMailboxRegistrationSnapshot {
        health: match recipient.agent_id {
            None => read_session_health_row(db, &recipient.session_id)?,
            Some(_) => None,
        },
        listener: read_runtime_mailbox_listener_row(db, recipient)?,
    })
}

fn runtime_mailbox_registration_snapshots_equal(
    expected: &RuntimeMailboxRegistrationSnapshot,
    current: &RuntimeMailboxRegistrationSnapshot,
) -> bool {
    runtime_mailbox_listener_rows_equal(expected.listener.as_ref(), current.listener.as_ref())
        && session_health_rows_equal(expected.health.as_ref(), current.health.as_ref())
}

fn register_runtime_mailbox_listener_in_transaction(
    db: &Connection,
    registration: &RuntimeMailboxRegistration,
    now_iso: &str,
    should_reconcile_replacement: bool,
) -> Result<(), ControlDbError> {
    let RuntimeMailboxRegistration {
        pid,
        recipient,
        runtime_instance_id,
        session_path,
        ..
    } = registration;
    if recipient.agent_id.is_none() {
        retire_superseded_main_runtime_mailbox_listeners(db, registration, now_iso)?;
    }
    let question_relay_instance_id = registration
        .options
        .remote_child_questions
        .then_some(runtime_instance_id);
    db.execute(
        UPSERT_RUNTIME_MAILBOX_LISTENER_SQL,
        params![
            recipient.session_id,
            runtime_mailbox_agent_id_key(recipient.agent_id.as_ref()),
            pid,
            runtime_instance_id,
            session_path,
            session_path.as_ref().filter(|path| !path.is_empty()).map(|_| now_iso),
            question_relay_instance_id,
            now_iso
        ],
    )?;
    if should_reconcile_replacement {
        super::super::stop_reason::clear_ended_by_on_runtime_start(db, &recipient.session_id)?;
    }
    if recipient.agent_id.is_none() {
        upsert_session_health_for_listener(db, &recipient.session_id, *pid, now_iso, should_reconcile_replacement)?;
    }
    Ok(())
}

fn assert_runtime_replacement_allowed(
    db: &Connection,
    registration: &RuntimeMailboxRegistration,
    snapshot: &RuntimeMailboxRegistrationSnapshot,
) -> Result<(), ControlDbError> {
    let existing_listener = snapshot.listener.as_ref();
    // Without a listener, the health PID is the owner; when it is this PID, it is this process's
    // own creation claim (`write_claimed_session_metadata`).
    let existing_owner_pid = existing_listener.map(|listener| listener.pid).or_else(|| {
        snapshot
            .health
            .as_ref()
            .and_then(|health| health.pid)
            .filter(|pid| *pid != registration.pid)
    });
    let Some(existing_owner_pid) = existing_owner_pid else {
        return Ok(());
    };
    if existing_listener.and_then(|listener| listener.runtime_instance_id.as_deref())
        == Some(registration.runtime_instance_id.as_str())
    {
        return Ok(());
    }
    if !probe_existing_owner(registration, existing_listener, existing_owner_pid)? {
        return Ok(());
    }
    Err(session_open_elsewhere_error(
        db,
        &registration.recipient.session_id,
        existing_listener,
        existing_owner_pid,
    )?)
}

fn session_open_elsewhere_error(
    db: &Connection,
    session_id: &JsString,
    existing_listener: Option<&RuntimeMailboxListenerRow>,
    existing_owner_pid: u32,
) -> Result<ControlDbError, ControlDbError> {
    let cwd = match existing_listener {
        Some(listener) => read_verified_session_cwd(db, session_id, listener)?,
        None => None,
    };
    let process_context = match cwd {
        Some(cwd) => format!("PID {existing_owner_pid}, cwd {cwd}"),
        None => format!("PID {existing_owner_pid}"),
    };
    Ok(ControlDbError::session_open_elsewhere(js_format!(
        "Cannot continue session {} because it is open in another Pi process ({}). Close that Pi session, run pi to start a new session, or use pi -r to choose another.",
        session_id,
        process_context
    )))
}

fn probe_existing_owner(
    registration: &RuntimeMailboxRegistration,
    listener: Option<&RuntimeMailboxListenerRow>,
    pid: u32,
) -> Result<bool, ControlDbError> {
    if let Some(listener) = listener
        && let Some(instance) = listener.runtime_instance_id.as_deref()
    {
        match parse_process_identity(instance) {
            Ok(identity) if crate::core::runtime_process::foreign_pid_namespace(identity.pid_namespace).is_some() => {
                return Ok(binding_heartbeat_is_fresh(&listener.updated_at, now_millis()));
            }
            Ok(identity) if !crate::core::runtime_process::is_process_identity_alive(&identity) => return Ok(false),
            Err(_) if pid == registration.pid => return Ok(false),
            _ => {}
        }
    }
    match &registration.options.is_runtime_process_alive {
        Some(probe) => Ok(probe(pid)?),
        None => Ok(super::super::is_process_alive(pid)),
    }
}

fn read_verified_session_cwd(
    db: &Connection,
    session_id: &JsString,
    listener: &RuntimeMailboxListenerRow,
) -> Result<Option<String>, ControlDbError> {
    let Some(session_path) = trusted_runtime_mailbox_session_path(listener) else {
        return Ok(None);
    };
    Ok(db
        .query_row(
            "SELECT cwd FROM session_metadata WHERE session_path = ? AND id = ?",
            params![session_path, session_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// `retireRuntimeMailboxListener`.
pub fn retire_runtime_mailbox_listener(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
    pid: u32,
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    let now_iso = crate::utils::iso_time::now_iso_string();
    with_control_db(&control_db_path, |db| {
        with_immediate_transaction(db, |db| {
            let row = read_runtime_mailbox_listener_row(db, recipient)?;
            if foreign_listener_namespace(row.as_ref().and_then(|row| row.runtime_instance_id.as_deref())).is_some() {
                return Ok(false);
            }
            retire_runtime_mailbox_listener_row(db, recipient, pid, &now_iso)
        })
    })
}

/// Retires a listener that a listing found dead. The next listing repeats it when another connection writes.
pub(crate) fn retire_listed_main_listener(
    path: &JsString,
    listener: &RuntimeMailboxListener,
) -> Result<(), ControlDbError> {
    let recipient = RuntimeMailboxAddress {
        session_id: listener.session_id.clone(),
        agent_id: None,
    };
    with_control_db(path, |db| {
        skip_while_locked(db, |db| {
            with_immediate_transaction(db, |db| {
                let Some(current) = read_runtime_mailbox_listener_row(db, &recipient)? else {
                    return Ok(());
                };
                let namespace = foreign_listener_namespace(current.runtime_instance_id.as_deref());
                if namespace == listener.foreign_namespace && current.updated_at == listener.updated_at {
                    let now = crate::utils::iso_time::now_iso_string();
                    retire_runtime_mailbox_listener_row(db, &recipient, listener.pid, &now)?;
                }
                Ok(())
            })
        })
    })
}

fn retire_runtime_mailbox_listener_row(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
    pid: u32,
    now_iso: &str,
) -> Result<bool, ControlDbError> {
    let retired = db.execute(
        "
			DELETE FROM runtime_mailbox_listeners
			WHERE recipient_session_id = ?
				AND recipient_agent_id_key = ?
				AND pid = ?
			",
        params![
            recipient.session_id,
            runtime_mailbox_agent_id_key(recipient.agent_id.as_ref()),
            pid
        ],
    )? > 0;
    if retired && recipient.agent_id.is_none() {
        retire_session_health_for_listener(db, &recipient.session_id, pid, now_iso)?;
    }
    Ok(retired)
}

fn retire_superseded_main_runtime_mailbox_listeners(
    db: &Connection,
    registration: &RuntimeMailboxRegistration,
    now_iso: &str,
) -> Result<(), ControlDbError> {
    let namespace = foreign_listener_namespace(Some(&registration.runtime_instance_id));
    let mut statement = db.prepare(
        "SELECT recipient_session_id, runtime_instance_id FROM runtime_mailbox_listeners
         WHERE recipient_agent_id_key = '' AND pid = ? AND recipient_session_id <> ?",
    )?;
    let candidates = statement
        .query_map(params![registration.pid, registration.recipient.session_id], |row| {
            Ok((row.get::<_, JsString>(0)?, row.get::<_, Option<String>>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (session_id, instance) in candidates {
        if foreign_listener_namespace(instance.as_deref()) == namespace {
            let recipient = RuntimeMailboxAddress {
                session_id,
                agent_id: None,
            };
            retire_runtime_mailbox_listener_row(db, &recipient, registration.pid, now_iso)?;
        }
    }
    Ok(())
}

fn retire_session_health_for_listener(
    db: &Connection,
    session_id: &JsString,
    pid: u32,
    now_iso: &str,
) -> Result<(), ControlDbError> {
    let Some(existing) = read_session_health_row(db, session_id)? else {
        return Ok(());
    };
    if existing.pid != Some(pid) {
        return Ok(());
    }
    write_session_health_row(db, &end_session_health(&existing, now_iso))
}

/// `readRuntimeMailboxListener`.
pub fn read_runtime_mailbox_listener(
    control_db_path: impl Into<JsString>,
    recipient: &RuntimeMailboxAddress,
) -> Result<Option<RuntimeMailboxListenerRecord>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let Some(row) = read_runtime_mailbox_listener_row(db, recipient)? else {
            return Ok(None);
        };
        Ok(Some(RuntimeMailboxListenerRecord {
            foreign_namespace: foreign_listener_namespace(row.runtime_instance_id.as_deref()),
            pid: row.pid,
            session_path: trusted_runtime_mailbox_session_path(&row),
            updated_at: row.updated_at,
        }))
    })
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMailboxListenerRecord {
    #[serde(skip)]
    pub foreign_namespace: Option<u64>,
    pub pid: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_path: Option<String>,
    pub updated_at: String,
}

/// The parent runtime, not only its daemon, must know how to answer relayed questions.
pub fn supports_remote_child_questions(db: &JsString, session_id: &JsString) -> Result<bool, ControlDbError> {
    with_control_db(db, |db| {
        let instance: Option<JsString> = db
            .query_row(
                "SELECT runtime_instance_id FROM runtime_mailbox_listeners
             WHERE recipient_session_id = ? AND recipient_agent_id_key = ''
               AND question_relay_instance_id = runtime_instance_id",
                [session_id],
                |row| row.get(0),
            )
            .optional()?;
        match instance {
            Some(instance) => runtime_mailbox_claimant_is_live(db, &instance),
            None => Ok(false),
        }
    })
}

/// `readLiveRuntimeMailboxSessionAgentIds`.
pub fn read_live_runtime_mailbox_session_agent_ids(
    control_db_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
) -> Result<Vec<Option<String>>, ControlDbError> {
    let control_db_path = control_db_path.into();
    let session_id = encode_node_utf8(&session_id.into());
    with_control_db(&control_db_path, |db| {
        let mut statement = db.prepare(
            "SELECT recipient_agent_id_key, runtime_instance_id, updated_at FROM runtime_mailbox_listeners
             WHERE recipient_session_id = ? AND runtime_instance_id <> ''",
        )?;
        let mut rows = statement.query([session_id])?;
        let mut agents = Vec::new();
        while let Some(row) = rows.next()? {
            let instance: String = row.get(1)?;
            let live = match foreign_listener_namespace(Some(&instance)) {
                Some(_) => binding_heartbeat_is_fresh(&row.get::<_, String>(2)?, now_millis()),
                None => runtime_mailbox_claimant_is_live(db, &JsString::from(instance))?,
            };
            if live {
                let key: String = row.get(0)?;
                agents.push((!key.is_empty()).then_some(key));
            }
        }
        Ok(agents)
    })
}

/// `assertMainSessionRuntimeAvailable`.
pub fn assert_main_session_runtime_available(
    control_db_path: impl Into<JsString>,
    session_id: &JsString,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let registration = RuntimeMailboxRegistration {
            options: RuntimeMailboxRegistrationOptions::default(),
            pid: std::process::id(),
            recipient: RuntimeMailboxAddress {
                agent_id: None,
                session_id: session_id.clone(),
            },
            runtime_instance_id: get_runtime_process_instance_id()?.to_owned(),
            session_path: None,
        };
        let snapshot = read_runtime_mailbox_registration_snapshot(db, &registration.recipient)?;
        assert_runtime_replacement_allowed(db, &registration, &snapshot)
    })
}

/// `resolveOwnMainRuntimeCoordinationRecipient`.
pub fn resolve_own_main_runtime_coordination_recipient(
    control_db_path: impl Into<JsString>,
) -> Result<Option<RuntimeMailboxAddress>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let mut statement = db.prepare(
            "
				SELECT recipient_session_id
				FROM runtime_mailbox_listeners
				WHERE recipient_agent_id_key = ''
					AND pid = ?
					AND runtime_instance_id = ?
					AND session_path IS NOT NULL
					AND session_path_asserted_at = updated_at
				",
        )?;
        let rows = statement
            .query_map(params![std::process::id(), get_runtime_process_instance_id()?], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if rows.len() != 1 {
            return Ok(None);
        }
        Ok(Some(RuntimeMailboxAddress {
            agent_id: None,
            session_id: rows[0].clone().into(),
        }))
    })
}

/// `listRuntimeMailboxListeners`.
pub fn list_runtime_mailbox_listeners(
    control_db_path: impl Into<JsString>,
) -> Result<Vec<RuntimeMailboxListener>, ControlDbError> {
    list_runtime_mailbox_listeners_matching(&control_db_path.into(), "", None)
}

/// Listeners of main sessions, without those of sub-agents.
pub fn list_main_runtime_mailbox_listeners(
    control_db_path: &JsString,
) -> Result<Vec<RuntimeMailboxListener>, ControlDbError> {
    list_runtime_mailbox_listeners_matching(control_db_path, "WHERE recipient_agent_id_key = ''", None)
}

/// Main listeners competing for the selected session's PID, including the session itself.
pub fn list_runtime_mailbox_listeners_for_main_session(
    control_db_path: &JsString,
    main_session_id: &JsString,
) -> Result<Vec<RuntimeMailboxListener>, ControlDbError> {
    list_runtime_mailbox_listeners_matching(
        control_db_path,
        "WHERE recipient_agent_id_key = '' AND pid = (
            SELECT pid FROM runtime_mailbox_listeners WHERE recipient_session_id = ? AND recipient_agent_id_key = ''
        )",
        Some(main_session_id),
    )
}

fn list_runtime_mailbox_listeners_matching(
    control_db_path: &JsString,
    predicate: &str,
    main_session_id: Option<&JsString>,
) -> Result<Vec<RuntimeMailboxListener>, ControlDbError> {
    with_control_db(control_db_path, |db| {
        let mut statement = db.prepare(&format!(
            "SELECT recipient_session_id, recipient_agent_id_key, pid, runtime_instance_id,
                    session_path, session_path_asserted_at, updated_at
             FROM runtime_mailbox_listeners {predicate}"
        ))?;
        let rows = statement
            .query_map(
                rusqlite::params_from_iter(main_session_id.map(encode_node_utf8)),
                decode_listed_runtime_mailbox_listener,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(project_runtime_mailbox_listener).collect())
    })
}

fn decode_listed_runtime_mailbox_listener(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(JsString, JsString, RuntimeMailboxListenerRow)> {
    let session_id = row.get(0)?;
    let agent_id_key = row.get(1)?;
    let pid = row.get(2)?;
    let listener_row = RuntimeMailboxListenerRow {
        pid,
        runtime_instance_id: row.get(3)?,
        session_path: row.get(4)?,
        session_path_asserted_at: row.get(5)?,
        updated_at: row.get(6)?,
    };
    Ok((session_id, agent_id_key, listener_row))
}

fn project_runtime_mailbox_listener(
    (session_id, agent_id_key, listener_row): (JsString, JsString, RuntimeMailboxListenerRow),
) -> RuntimeMailboxListener {
    RuntimeMailboxListener {
        agent_id: if agent_id_key.is_empty() {
            None
        } else {
            Some(agent_id_key)
        },
        session_id,
        pid: listener_row.pid,
        foreign_namespace: foreign_listener_namespace(listener_row.runtime_instance_id.as_deref()),
        session_path: trusted_runtime_mailbox_session_path(&listener_row),
        updated_at: listener_row.updated_at,
    }
}

pub(super) fn notify_local_runtime_mailbox_listener(
    recipient_host: Option<&JsString>,
    listener: Option<&RuntimeMailboxListenerRow>,
) {
    if recipient_host.is_none_or(|host| host.is_empty() || host == &super::super::read_local_hostname()) {
        notify_runtime_mailbox_listener(listener);
    }
}

pub(in crate::core::session_control_db) fn notify_runtime_mailbox_listener(
    listener: Option<&RuntimeMailboxListenerRow>,
) {
    let Some(listener) = listener else {
        return;
    };
    if foreign_listener_namespace(listener.runtime_instance_id.as_deref()).is_some()
        || !is_verified_pi_runtime_process(listener.pid)
    {
        return;
    }
    signal_runtime_mailbox_listener(listener.pid);
}

/// SIGUSR2 wakes the listener early; without signals (Windows) its polling delivers the message.
#[cfg(unix)]
fn signal_runtime_mailbox_listener(listener_pid: u32) {
    if listener_pid == std::process::id() && !runtime_mailbox_signal_keepalive_installed() {
        // Signalling ourselves before a SIGUSR2 handler exists would terminate the
        // process (OS default action). Polling delivers the message instead.
        return;
    }
    let Some(pid) = i32::try_from(listener_pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return;
    };
    let _ = rustix::process::kill_process(pid, rustix::process::Signal::USR2);
}

#[cfg(not(unix))]
fn signal_runtime_mailbox_listener(_listener_pid: u32) {}
