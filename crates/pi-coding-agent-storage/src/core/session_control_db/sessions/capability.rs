//! Per-session capability flags: a row in the capability's table means on. Computer use, local
//! network, browser use, WARP access and server control share every storage rule; only the table differs.

use super::metadata_writes::assert_session_metadata_identity;
use super::*;

/// A per-session capability whose on-row lives in its own control DB table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCapability {
    ComputerUse,
    LocalNetwork,
    BrowserUse,
    WarpAccess,
    ServerControl,
    KeepOpen,
}

impl SessionCapability {
    pub const ALL: [SessionCapability; 6] = [
        SessionCapability::ComputerUse,
        SessionCapability::LocalNetwork,
        SessionCapability::BrowserUse,
        SessionCapability::WarpAccess,
        SessionCapability::ServerControl,
        SessionCapability::KeepOpen,
    ];

    /// The flag's name in commands (`set_<name>`, `list_<name>`) and its table (`session_<name>`).
    pub fn name(self) -> &'static str {
        match self {
            SessionCapability::ComputerUse => "computer_use",
            SessionCapability::LocalNetwork => "local_network",
            SessionCapability::BrowserUse => "browser_use",
            SessionCapability::WarpAccess => "warp_access",
            SessionCapability::ServerControl => "server_control",
            SessionCapability::KeepOpen => "keep_open",
        }
    }

    /// The flag's field in session summaries and attestation replies.
    pub fn field(self) -> &'static str {
        match self {
            SessionCapability::ComputerUse => "computerUse",
            SessionCapability::LocalNetwork => "localNetwork",
            SessionCapability::BrowserUse => "browserUse",
            SessionCapability::WarpAccess => "warpAccess",
            SessionCapability::ServerControl => "serverControl",
            SessionCapability::KeepOpen => "keepOpen",
        }
    }

    pub fn from_name(name: &str) -> Option<SessionCapability> {
        SessionCapability::ALL.into_iter().find(|flag| flag.name() == name)
    }

    pub fn table(self) -> String {
        format!("session_{}", self.name())
    }
}

/// Supervisor session kept open by default on every host where it exists (user decision 2026-12-19).
pub const DEFAULT_KEEP_OPEN_SESSION_ID: &str = "b9cc7a05-681d-41e3-9db0-ec786f65be76";

/// Seeds the default keep-open row for `session_id` once on a host that has its metadata.
/// The marker table keeps a user's later disable from being overwritten on the next start.
pub fn seed_default_keep_open(control_db_path: impl Into<JsString>, session_id: &str) -> Result<(), ControlDbError> {
    let session_id = encode_node_utf8(&JsString::from(session_id));
    with_control_db(&control_db_path.into(), |db| {
        let seeded: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM session_keep_open_seeded WHERE session_id = ?)",
            params![session_id],
            |row| row.get(0),
        )?;
        if seeded {
            return Ok(());
        }
        let path: Option<String> = db
            .query_row(
                "SELECT session_path FROM session_metadata
                 WHERE id = ? AND archived_at IS NULL AND is_subagent = 0 AND tool_session = 0
                 ORDER BY modified_at DESC, updated_at DESC, session_path DESC LIMIT 1",
                params![session_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(path) = path else {
            return Ok(());
        };
        let now = crate::utils::iso_time::now_iso_string();
        with_immediate_transaction(db, |db| {
            db.execute(
                "INSERT OR IGNORE INTO session_keep_open_seeded (session_id, seeded_at) VALUES (?, ?)",
                params![session_id, now],
            )?;
            db.execute(
                "INSERT INTO session_keep_open (session_path, session_id, updated_at) VALUES (?, ?, ?)
                 ON CONFLICT(session_path) DO UPDATE SET
                    session_id = excluded.session_id,
                    updated_at = excluded.updated_at",
                params![path, session_id, now],
            )?;
            Ok(())
        })
    })
}

/// A session whose own capability flag is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCapabilityRow {
    pub session_id: JsString,
    pub session_path: JsString,
    pub updated_at: JsString,
}

/// Turns a session's own capability flag on or off.
pub fn write_session_capability(
    control_db_path: impl Into<JsString>,
    capability: SessionCapability,
    session_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
    enabled: bool,
) -> Result<(), ControlDbError> {
    let session_path = session_path.into();
    let session_id = session_id.into();
    with_control_db(&control_db_path.into(), |db| {
        assert_session_metadata_identity(db, &session_path, &session_id)?;
        store_flag(db, capability, &session_path, &session_id, enabled)
    })
}

/// Project metadata belongs to the worker. The daemon validates the pair against its directory.
pub fn write_project_capability(
    path: &JsString,
    capability: SessionCapability,
    file: &JsString,
    id: &JsString,
    enabled: bool,
) -> Result<(), ControlDbError> {
    with_control_db(path, |db| store_flag(db, capability, file, id, enabled))
}

/// Move an archived host flag only when reopening a daemon-owned project transfer.
pub fn move_project_capability(
    path: &JsString,
    capability: SessionCapability,
    file: &JsString,
    id: &JsString,
) -> Result<(), ControlDbError> {
    let table = capability.table();
    with_control_db(path, |db| {
        db.execute(
            &format!(
                "UPDATE {table} SET session_path = ?1 WHERE session_id = ?2
                 AND session_path IN (SELECT session_path FROM session_metadata
                     WHERE id = ?2 AND archived_at IS NOT NULL AND is_subagent = 0 AND tool_session = 0)"
            ),
            params![encode_node_utf8(file), encode_node_utf8(id)],
        )?;
        Ok(())
    })
}

fn store_flag(
    db: &Connection,
    capability: SessionCapability,
    session_path: &JsString,
    session_id: &JsString,
    enabled: bool,
) -> Result<(), ControlDbError> {
    let table = capability.table();
    if !enabled {
        db.execute(
            &format!("DELETE FROM {table} WHERE session_path = ? AND session_id = ?"),
            params![encode_node_utf8(session_path), encode_node_utf8(session_id)],
        )?;
        return Ok(());
    }
    db.execute(
        &format!(
            "INSERT INTO {table} (session_path, session_id, updated_at) VALUES (?, ?, ?)
			 ON CONFLICT(session_path) DO UPDATE SET
				session_id = excluded.session_id,
				updated_at = excluded.updated_at"
        ),
        params![
            encode_node_utf8(session_path),
            encode_node_utf8(session_id),
            crate::utils::iso_time::now_iso_string()
        ],
    )?;
    Ok(())
}

/// Whether a capability is on for a session: its own flag or the flag of a session it is a
/// sub-agent of, at any depth.
pub fn read_session_capability(
    control_db_path: impl Into<JsString>,
    capability: SessionCapability,
    session_path: impl Into<JsString>,
) -> Result<bool, ControlDbError> {
    let session_path = encode_node_utf8(&session_path.into());
    let table = capability.table();
    with_control_db(&control_db_path.into(), |db| {
        Ok(db.query_row(
            &format!(
                "WITH RECURSIVE lineage(session_path) AS (
				SELECT ?
				UNION
				SELECT metadata.parent_session_path FROM lineage
				JOIN session_metadata AS metadata ON metadata.session_path = lineage.session_path
				WHERE metadata.is_subagent = 1 AND metadata.parent_session_path IS NOT NULL
			)
			SELECT EXISTS (
				SELECT 1 FROM {table} WHERE session_path IN (SELECT session_path FROM lineage)
			)"
            ),
            params![session_path],
            |row| row.get(0),
        )?)
    })
}

/// Sessions whose own capability flag is on, oldest change first.
pub fn list_session_capability(
    control_db_path: impl Into<JsString>,
    capability: SessionCapability,
) -> Result<Vec<SessionCapabilityRow>, ControlDbError> {
    let table = capability.table();
    with_control_db(&control_db_path.into(), |db| {
        let mut statement = db.prepare(&format!(
            "SELECT session_id, session_path, updated_at FROM {table} ORDER BY updated_at, session_path"
        ))?;
        Ok(statement
            .query_map([], |row| {
                Ok(SessionCapabilityRow {
                    session_id: row.get::<_, String>(0)?.into(),
                    session_path: row.get::<_, String>(1)?.into(),
                    updated_at: row.get::<_, String>(2)?.into(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    })
}

pub fn write_session_computer_use(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
    session_id: impl Into<JsString>,
    enabled: bool,
) -> Result<(), ControlDbError> {
    write_session_capability(
        control_db_path,
        SessionCapability::ComputerUse,
        session_path,
        session_id,
        enabled,
    )
}

pub fn read_session_computer_use(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<bool, ControlDbError> {
    read_session_capability(control_db_path, SessionCapability::ComputerUse, session_path)
}
