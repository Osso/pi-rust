//! Runtime process identity, liveness and ownership: instance ids, identity (de)serialization, row comparisons and listener/ownership row reads.

use super::*;
use crate::core::runtime_process::{foreign_pid_namespace, is_superseded_runtime_identity};
use crate::core::session_health::{binding_heartbeat_is_fresh, now_millis};

/// `getRuntimeProcessInstanceId`: throws when the process identity cannot be read.
pub fn get_runtime_process_instance_id() -> Result<&'static str, ControlDbError> {
    static INSTANCE: OnceLock<Result<String, ControlDbError>> = OnceLock::new();
    INSTANCE
        .get_or_init(|| process_instance_id_from(read_process_identity(std::process::id())))
        .as_deref()
        .map_err(Clone::clone)
}

pub(super) fn process_instance_id_from(
    identity: Result<ProcessIdentity, crate::core::runtime_process::ProcessIdentityError>,
) -> Result<String, ControlDbError> {
    let mut identity = identity.map_err(|error| ControlDbError::new(error.message))?;
    identity.incarnation = Some(pi_ai::utils::random_uuid::random_uuid()?.into());
    Ok(serialize_process_identity(&identity))
}

/// `JSON.stringify` of a process identity. Lone surrogates in the incarnation are written as
/// `\uXXXX` escapes, so the JSON text itself is well-formed.
pub fn serialize_process_identity(identity: &ProcessIdentity) -> String {
    let mut object = JsObject::new();
    object.insert("pid".into(), JsValue::Number(f64::from(identity.pid)));
    object.insert(
        "startTimeTicks".into(),
        JsValue::Number(identity.start_time_ticks as f64),
    );
    if let Some(incarnation) = &identity.incarnation {
        object.insert("incarnation".into(), JsValue::String(incarnation.clone()));
    }
    if let Some(namespace) = identity.pid_namespace {
        object.insert("pidNamespace".into(), JsValue::Number(namespace as f64));
    }
    js_json::stringify_lossless(&JsValue::Object(object))
}

pub(crate) fn parse_process_identity(value: impl Into<JsString>) -> Result<ProcessIdentity, ControlDbError> {
    let parsed = js_json::parse_lossless(value).map_err(|error| ControlDbError::new(error.to_string()))?;
    let JsValueParts::Object(parsed) = parsed.into_parts() else {
        return Err(ControlDbError::new("Persisted process identity is invalid"));
    };
    let integer = |name: &str| match parsed.get(name) {
        Some(JsValue::Number(value)) if *value >= 0.0 && pi_js_compat::number::is_safe_integer(*value) => {
            Ok(*value as u64)
        }
        _ => Err(ControlDbError::new("Persisted process identity is invalid")),
    };
    let incarnation = match parsed.get("incarnation") {
        None => None,
        Some(JsValue::String(value)) => Some(value.clone()),
        Some(_) => {
            return Err(ControlDbError::new("Persisted process incarnation is invalid"));
        }
    };
    Ok(ProcessIdentity {
        pid: integer("pid")? as u32,
        start_time_ticks: integer("startTimeTicks")?,
        incarnation,
        pid_namespace: parsed
            .get("pidNamespace")
            .map(|_| integer("pidNamespace"))
            .transpose()?,
    })
}

pub(crate) fn trusted_runtime_mailbox_session_path(row: &RuntimeMailboxListenerRow) -> Option<String> {
    match (&row.session_path, &row.session_path_asserted_at) {
        (Some(path), Some(asserted_at)) if asserted_at == &row.updated_at => Some(path.clone()),
        _ => None,
    }
}

impl RuntimeMailboxListenerRow {
    pub(crate) fn probe_identity(&self, identity: &ProcessIdentity) -> bool {
        match foreign_pid_namespace(identity.pid_namespace) {
            Some(_) => binding_heartbeat_is_fresh(&self.updated_at, now_millis()),
            None => is_process_identity_alive(identity),
        }
    }
}

pub(crate) fn is_process_alive(pid: u32) -> bool {
    is_pi_runtime_process_alive(pid)
}

pub(crate) fn foreign_listener_namespace(instance: Option<&str>) -> Option<u64> {
    foreign_pid_namespace(parse_process_identity(instance?).ok()?.pid_namespace)
}

pub fn read_runtime_identity_liveness(path: &JsString, identity: &ProcessIdentity) -> Result<bool, ControlDbError> {
    if foreign_pid_namespace(identity.pid_namespace).is_none() {
        return Ok(is_process_identity_alive(identity));
    }
    with_control_db(path, |db| read_foreign_heartbeat(db, identity))
}

pub(crate) fn process_identity_is_alive(db: &Connection, identity: &ProcessIdentity) -> Result<bool, ControlDbError> {
    if foreign_pid_namespace(identity.pid_namespace).is_some() {
        return read_foreign_heartbeat(db, identity);
    }
    Ok(is_process_identity_alive(identity))
}

// Runtime owners and mailbox claims have no heartbeat of their own.
fn read_foreign_heartbeat(db: &Connection, identity: &ProcessIdentity) -> Result<bool, ControlDbError> {
    // All Pi runtimes of a managed project share one keeper PID namespace, so a project worker
    // sees another namespace only for runtimes of an earlier keeper, which its restart killed.
    #[cfg(target_os = "linux")]
    if crate::config::is_project_worker() {
        return Ok(false);
    }
    let mut statement = db.prepare(
        "SELECT runtime_instance_id, updated_at FROM runtime_mailbox_listeners WHERE pid = ? AND runtime_instance_id IS NOT NULL",
    )?;
    let mut rows = statement.query([identity.pid])?;
    while let Some(row) = rows.next()? {
        let instance: String = row.get(0)?;
        let Ok(listener) = parse_process_identity(instance) else {
            continue;
        };
        if identity.same_process(&listener)
            && !is_superseded_runtime_identity(identity, &listener)
            && binding_heartbeat_is_fresh(&row.get::<_, String>(1)?, now_millis())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn runtime_owner_matches(
    ownership: Option<&MultiAgentRuntimeOwnershipRow>,
    input: &MultiAgentRuntimeOwnershipIdentity,
) -> bool {
    let Some(ownership) = ownership else {
        return false;
    };
    input.session_path == ownership.session_path
        && ownership.agent_id == input.agent_id
        && ownership.process_identity.as_deref() == Some(serialize_process_identity(&input.process_identity).as_str())
        && ownership.owner_session_id.as_ref() == Some(&input.owner.session_id)
        && ownership.owner_agent_id == input.owner.agent_id
}

pub(crate) fn multi_agent_runtime_ownership_rows_equal(
    expected: Option<&MultiAgentRuntimeOwnershipRow>,
    current: Option<&MultiAgentRuntimeOwnershipRow>,
) -> bool {
    match (expected, current) {
        (None, None) => true,
        (Some(expected), Some(current)) => {
            expected.session_path == current.session_path
                && expected.agent_id == current.agent_id
                && expected.process_identity == current.process_identity
                && expected.owner_session_id == current.owner_session_id
                && expected.owner_agent_id == current.owner_agent_id
        }
        _ => false,
    }
}

pub(crate) fn runtime_mailbox_listener_rows_equal(
    expected: Option<&RuntimeMailboxListenerRow>,
    current: Option<&RuntimeMailboxListenerRow>,
) -> bool {
    match (expected, current) {
        (None, None) => true,
        (Some(expected), Some(current)) => {
            expected.pid == current.pid
                && expected.runtime_instance_id == current.runtime_instance_id
                && expected.session_path == current.session_path
                && expected.session_path_asserted_at == current.session_path_asserted_at
                && expected.updated_at == current.updated_at
        }
        _ => false,
    }
}

pub(crate) fn session_health_rows_equal(
    expected: Option<&SessionHealthRecord>,
    current: Option<&SessionHealthRecord>,
) -> bool {
    match (expected, current) {
        (None, None) => true,
        (Some(expected), Some(current)) => expected == current,
        _ => false,
    }
}

pub(crate) fn read_runtime_mailbox_listener_row(
    db: &Connection,
    recipient: &RuntimeMailboxAddress,
) -> Result<Option<RuntimeMailboxListenerRow>, ControlDbError> {
    optional_row(db.query_row(
        "
			SELECT pid, runtime_instance_id, session_path, session_path_asserted_at, updated_at
			FROM runtime_mailbox_listeners
			WHERE recipient_session_id = ? AND recipient_agent_id_key = ?
			",
        params![
            &recipient.session_id,
            runtime_mailbox_agent_id_key(recipient.agent_id.as_ref())
        ],
        |row| {
            Ok(RuntimeMailboxListenerRow {
                pid: row.get(0)?,
                runtime_instance_id: row.get(1)?,
                session_path: row.get(2)?,
                session_path_asserted_at: row.get(3)?,
                updated_at: row.get(4)?,
            })
        },
    ))
}

pub(crate) fn read_multi_agent_runtime_ownership_row(
    db: &Connection,
    session_path: impl Into<JsString>,
    agent_id: &JsString,
) -> Result<Option<MultiAgentRuntimeOwnershipRow>, ControlDbError> {
    let session_path: &JsString = &session_path.into();
    optional_row(db.query_row(
        "SELECT * FROM multi_agent_runtime_owners WHERE session_path = ? AND agent_id = ?",
        params![session_path, agent_id],
        |row| {
            Ok(MultiAgentRuntimeOwnershipRow {
                session_path: row.get("session_path")?,
                agent_id: row.get("agent_id")?,
                process_identity: row.get("process_identity")?,
                owner_session_id: row.get("owner_session_id")?,
                owner_agent_id: row.get("owner_agent_id")?,
            })
        },
    ))
}

pub(crate) fn multi_agent_runtime_ownership_from_row(
    row: &MultiAgentRuntimeOwnershipRow,
) -> Result<MultiAgentRuntimeOwnership, ControlDbError> {
    Ok(MultiAgentRuntimeOwnership {
        agent_id: row.agent_id.clone(),
        owner: MultiAgentRuntimeOwner {
            agent_id: row.owner_agent_id.clone(),
            session_id: row.owner_session_id.clone(),
        },
        process_identity: row
            .process_identity
            .as_deref()
            .map(parse_process_identity)
            .transpose()?,
        session_path: row.session_path.clone().into(),
    })
}
