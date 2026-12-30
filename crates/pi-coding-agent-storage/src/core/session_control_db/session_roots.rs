//! Session-tree identity stored with session metadata.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::{ControlDbError, with_control_db, with_immediate_transaction};
use pi_coding_agent_base::server_wire::server_host_id;
use pi_js_compat::js_json::{JsString, encode_node_utf8};

/// An agent on another host, written as `pi-host://<host>/<session>/<agent>`.
pub struct RemoteAgentRef<'a> {
    pub host: &'a str,
    pub session: &'a str,
    pub agent: &'a str,
}

pub fn parse_remote_agent_ref(reference: &str) -> Option<RemoteAgentRef<'_>> {
    let mut parts = reference.strip_prefix("pi-host://")?.split('/');
    let (host, session, agent) = (parts.next()?, parts.next()?, parts.next()?);
    let has_empty_part = host.is_empty() || session.is_empty() || agent.is_empty();
    if has_empty_part || parts.next().is_some() {
        return None;
    }
    Some(RemoteAgentRef { host, session, agent })
}

fn direct_remote_root(parent: &str) -> Option<String> {
    let parent = parse_remote_agent_ref(parent)?;
    Some(format!("{}/{}", parent.host, parent.session))
}

pub(super) fn resolve_metadata_root(db: &Connection, id: &str, parent: Option<&str>) -> Result<String, ControlDbError> {
    let host = encode_node_utf8(&server_host_id());
    let mut root = format!("{host}/{id}");
    let mut parent = parent.map(str::to_owned);
    let mut visited = HashSet::new();
    while let Some(path) = parent {
        if !visited.insert(path.clone()) {
            break;
        }
        if let Some(remote) = direct_remote_root(&path) {
            return Ok(remote);
        }
        let row: Option<(String, Option<String>, Option<String>, bool)> = db
            .query_row(
                "SELECT id, root_ref, parent_session_path, is_subagent FROM session_metadata WHERE session_path = ?",
                [&path],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((id, stored, next, is_subagent)) = row else {
            break;
        };
        if let Some(stored) = stored {
            return Ok(stored);
        }
        root = format!("{host}/{id}");
        parent = next.filter(|_| is_subagent);
    }
    Ok(root)
}

pub(super) fn migrate_session_roots(db: &Connection) -> Result<(), ControlDbError> {
    db.execute_batch("CREATE INDEX IF NOT EXISTS session_metadata_unset_root_idx ON session_metadata(session_path) WHERE root_ref IS NULL")?;
    let mut statement = db.prepare(
        "SELECT session_path, id, parent_session_path, is_subagent FROM session_metadata WHERE root_ref IS NULL",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, bool>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    with_immediate_transaction(db, |db| {
        for (path, id, parent, is_subagent) in rows {
            let root = resolve_metadata_root(db, &id, parent.as_deref().filter(|_| is_subagent))?;
            db.execute(
                "UPDATE session_metadata SET root_ref = ? WHERE session_path = ? AND root_ref IS NULL",
                params![root, path],
            )?;
        }
        Ok(())
    })
}

pub fn read_session_root_ref(db_path: &JsString, id: &JsString) -> Result<Option<String>, ControlDbError> {
    with_control_db(db_path, |db| {
        Ok(db
            .query_row(
                "SELECT root_ref FROM session_metadata WHERE id = ? ORDER BY modified_at DESC LIMIT 1",
                [encode_node_utf8(id)],
                |row| row.get(0),
            )
            .optional()?)
    })
}

/// Marks a session as owned by `pi server`; a tool session is also hidden from session listings.
/// A tool session also stores `tool_caller`, the `pi-host://` agent whose tool calls it runs;
/// that agent receives the notices of the session's detached jobs.
pub fn register_server_session(
    db_path: &JsString,
    path: &JsString,
    root: Option<&str>,
    tool_session: bool,
    tool_caller: Option<&str>,
) -> Result<(), ControlDbError> {
    with_control_db(db_path, |db| {
        let changed = db.execute(
            "UPDATE session_metadata SET root_ref = COALESCE(?, root_ref), server_managed = 1, tool_session = ?, tool_caller = ? WHERE session_path = ?",
            params![root, tool_session, tool_caller, encode_node_utf8(path)],
        )?;
        if changed != 1 && (root.is_some() || tool_session) {
            return Err(ControlDbError::new(
                "Session metadata is missing for root reference or tool session",
            ));
        }
        Ok(())
    })
}

pub fn tool_session_caller(db_path: &JsString, path: &JsString) -> Result<Option<String>, ControlDbError> {
    with_control_db(db_path, |db| read_tool_session_caller(db, &encode_node_utf8(path)))
}

/// The `pi-host://` caller stored for the tool session at `session_path`, if any.
pub(crate) fn read_tool_session_caller(db: &Connection, session_path: &str) -> Result<Option<String>, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT tool_caller FROM session_metadata WHERE session_path = ? AND tool_session = 1",
            [session_path],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionIdentity {
    pub session_id: String,
    pub root_ref: String,
    pub label: String,
    pub state: &'static str,
    #[serde(skip)]
    pub is_main: bool,
    #[serde(skip)]
    pub authsudo_generation: u64,
    #[serde(skip)]
    pub session_path: String,
}

pub fn read_session_identity(db_path: &JsString, id: &JsString) -> Result<Option<SessionIdentity>, ControlDbError> {
    with_control_db(db_path, |db| {
        Ok(db
            .query_row(
                "SELECT id, root_ref, COALESCE(NULLIF(name, ''), subagent_name, id), archived_at IS NOT NULL,
                    is_subagent = 0 AND tool_session = 0, COALESCE(generation, 0), session_path
             FROM session_metadata LEFT JOIN authsudo_root_generations USING(root_ref)
             WHERE id = ? ORDER BY modified_at DESC LIMIT 1",
                [encode_node_utf8(id)],
                |row| {
                    Ok(SessionIdentity {
                        session_id: row.get(0)?,
                        root_ref: row.get(1)?,
                        label: row.get(2)?,
                        state: if row.get::<_, bool>(3)? { "archived" } else { "active" },
                        is_main: row.get(4)?,
                        authsudo_generation: row.get(5)?,
                        session_path: row.get(6)?,
                    })
                },
            )
            .optional()?)
    })
}

pub fn read_authsudo_generation(db_path: &JsString, root_ref: &str) -> Result<u64, ControlDbError> {
    with_control_db(db_path, |db| {
        Ok(db
            .query_row(
                "SELECT generation FROM authsudo_root_generations WHERE root_ref = ?",
                [root_ref],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0))
    })
}

/// Ends the approvals of a root without a metadata row; the archive triggers do it for the others.
pub fn advance_authsudo_generation(db_path: &JsString, root_ref: &str) -> Result<(), ControlDbError> {
    with_control_db(db_path, |db| {
        db.execute(
            "INSERT INTO authsudo_root_generations(root_ref, generation) VALUES (?, 1)
             ON CONFLICT(root_ref) DO UPDATE SET generation = generation + 1",
            [root_ref],
        )?;
        Ok(())
    })
}

/// State and approval generation of a root session that lives on another host, as seen from its
/// local descendants: `active` while any local session of the tree is not archived, `archived`
/// when all are, and `deleted` when this host has no session of the tree.
pub fn read_foreign_root_state(db_path: &JsString, root_ref: &str) -> Result<(&'static str, u64), ControlDbError> {
    with_control_db(db_path, |db| {
        let (sessions, active, generation): (u64, u64, u64) = db.query_row(
            "SELECT COUNT(*), COUNT(*) FILTER (WHERE archived_at IS NULL),
                COALESCE((SELECT generation FROM authsudo_root_generations WHERE root_ref = ?1), 0)
             FROM session_metadata WHERE root_ref = ?1",
            [root_ref],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let state = match (sessions, active) {
            (0, _) => "deleted",
            (_, 0) => "archived",
            _ => "active",
        };
        Ok((state, generation))
    })
}

pub fn read_server_runner_identities(
    db_path: &JsString,
) -> Result<Vec<(crate::core::runtime_process::ProcessIdentity, JsString)>, ControlDbError> {
    // A managed project session has no metadata row in the host database (its state is launcher-owned);
    // its runners resolve through the owner session id recorded on the owner row.
    query_runner_identities(db_path, "(s.server_managed = 1 OR s.id IS NULL)")
}

/// The recorded runners of one session in the control DB of its own worker. A managed project's DB
/// has the session row, but only the host marks sessions as server-managed.
pub fn read_session_runner_identities(
    db_path: &JsString,
    session_id: &JsString,
) -> Result<Vec<crate::core::runtime_process::ProcessIdentity>, ControlDbError> {
    let runners = query_runner_identities(db_path, "1")?;
    Ok(runners
        .into_iter()
        .filter_map(|(identity, owner)| (owner == *session_id).then_some(identity))
        .collect())
}

fn query_runner_identities(
    db_path: &JsString,
    condition: &str,
) -> Result<Vec<(crate::core::runtime_process::ProcessIdentity, JsString)>, ControlDbError> {
    with_control_db(db_path, |db| {
        let mut statement = db.prepare(&format!("SELECT o.process_identity, COALESCE(s.id, o.owner_session_id) FROM multi_agent_runtime_owners o LEFT JOIN session_metadata s ON s.session_path = o.session_path JOIN multi_agent_agents a ON a.session_path = o.session_path AND a.agent_id = o.agent_id WHERE {condition} AND o.process_identity IS NOT NULL AND COALESCE(s.id, o.owner_session_id) IS NOT NULL AND json_valid(a.data) AND json_extract(a.data, '$.agentType') = 'background'"))?;
        let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        rows.map(|row| {
            let (identity, id) = row?;
            Ok((super::parse_process_identity(identity)?, id.into()))
        })
        .collect()
    })
}
