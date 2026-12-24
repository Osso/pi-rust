//! Session-path keyed rows: path aliases, descendant listing, removal and relocation.

use super::super::deployment_permissions::delete_release_permissions_at_path;
use super::*;

/// The plain and `.zst` aliases of a session path, as bind values.
fn session_path_aliases(session_path: &JsString) -> (String, String) {
    let plain = session_path
        .strip_suffix(".zst")
        .unwrap_or_else(|| session_path.clone());
    let archived = plain.clone() + ".zst";
    (encode_node_utf8(&plain), encode_node_utf8(&archived))
}

/// `listSubagentSessionPaths`: both archive aliases address the same parent.
pub fn list_subagent_session_paths(
    control_db_path: impl Into<JsString>,
    parent_session_path: impl Into<JsString>,
) -> Result<Vec<JsString>, ControlDbError> {
    let (plain, archived) = session_path_aliases(&parent_session_path.into());
    with_control_db(&control_db_path.into(), |db| {
        let mut statement = db.prepare(
            "SELECT session_path FROM session_metadata WHERE is_subagent = 1 AND parent_session_path IN (?, ?)",
        )?;
        Ok(statement
            .query_map(params![plain, archived], |row| {
                row.get::<_, String>(0).map(JsString::from)
            })?
            .collect::<Result<Vec<_>, _>>()?)
    })
}

/// `listDescendantSessionPaths`: recursive UNION also terminates parent cycles.
pub fn list_descendant_session_paths(
    control_db_path: impl Into<JsString>,
    parent_path: impl Into<JsString>,
) -> Result<Vec<JsString>, ControlDbError> {
    let (plain, archived) = session_path_aliases(&parent_path.into());
    with_control_db(&control_db_path.into(), |db| {
        let mut statement=db.prepare("WITH RECURSIVE descendants(session_path) AS (
            SELECT session_path FROM session_metadata WHERE is_subagent = 1 AND parent_session_path IN (?, ?)
            UNION
            SELECT child.session_path FROM descendants AS parent JOIN session_metadata AS child
            ON child.parent_session_path IN (
                CASE WHEN substr(parent.session_path,-4) = '.zst' THEN substr(parent.session_path,1,length(parent.session_path)-4) ELSE parent.session_path END,
                CASE WHEN substr(parent.session_path,-4) = '.zst' THEN parent.session_path ELSE parent.session_path || '.zst' END)
            WHERE child.is_subagent = 1)
            SELECT session_path FROM descendants WHERE session_path NOT IN (?, ?)")?;
        Ok(statement
            .query_map(params![plain, archived, plain, archived], |row| {
                row.get::<_, String>(0).map(JsString::from)
            })?
            .collect::<Result<Vec<_>, _>>()?)
    })
}

/// `removeSessionMetadata`.
pub fn remove_session_metadata(
    control_db_path: impl Into<JsString>,
    session_path: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    remove_sessions_metadata(control_db_path, &[session_path.into()])
}

/// `removeSessionsMetadata`.
pub fn remove_sessions_metadata(
    control_db_path: impl Into<JsString>,
    paths: &[JsString],
) -> Result<(), ControlDbError> {
    remove_session_path_rows(
        control_db_path,
        paths,
        &[
            "DELETE FROM session_sandbox_profiles WHERE session_path = ?",
            "DELETE FROM session_network_access WHERE session_path = ?",
            "DELETE FROM session_stop_reasons WHERE session_path = ?",
            "DELETE FROM session_history_walks WHERE session_path = ?",
            "DELETE FROM session_metadata WHERE session_path = ?",
        ],
    )
}

const DELETED_SESSION_PATH_ROWS: &[&str] = &[
    "DELETE FROM session_sandbox_profiles WHERE session_path = ?",
    "DELETE FROM session_network_access WHERE session_path = ?",
    "DELETE FROM session_stop_reasons WHERE session_path = ?",
    "DELETE FROM session_history_walks WHERE session_path = ?",
    "DELETE FROM session_metadata WHERE session_path = ?",
    "DELETE FROM multi_agent_agents WHERE session_path = ?",
    "DELETE FROM multi_agent_runtime_owners WHERE session_path = ?",
    "DELETE FROM multi_agent_terminal_outbox WHERE session_path = ?",
    "DELETE FROM multi_agent_mailbox_messages WHERE session_path = ?",
    "DELETE FROM multi_agent_counters_v2 WHERE session_path = ?",
    "DELETE FROM multi_agent_open_questions WHERE session_path = ?",
];

/// `removeDeletedSessionsControlData`.
pub fn remove_deleted_sessions_control_data(
    control_db_path: impl Into<JsString>,
    paths: &[JsString],
) -> Result<(), ControlDbError> {
    remove_session_path_rows(control_db_path, paths, DELETED_SESSION_PATH_ROWS)
}

/// The rows [`remove_deleted_sessions_control_data`] removes, plus the session-ID keyed health and
/// channel cursor rows. Only for sessions that end here: a moved session keeps its ID.
pub fn remove_empty_sessions_control_data(
    control_db_path: impl Into<JsString>,
    sessions: &[EmptyMainSessionCandidate],
) -> Result<(), ControlDbError> {
    if sessions.is_empty() {
        return Ok(());
    }
    with_control_db(&control_db_path.into(), |db| {
        with_immediate_transaction(db, |db| {
            for session in sessions {
                delete_session_path_rows(db, &encode_node_utf8(&session.session_path), DELETED_SESSION_PATH_ROWS)?;
                let id = encode_node_utf8(&session.id);
                db.execute("DELETE FROM session_health WHERE session_id = ?", params![&id])?;
                db.execute("DELETE FROM shared_channel_cursors WHERE session_id = ?", params![&id])?;
            }
            Ok(())
        })
    })
}

fn remove_session_path_rows(
    control_db_path: impl Into<JsString>,
    paths: &[JsString],
    statements: &[&str],
) -> Result<(), ControlDbError> {
    if paths.is_empty() {
        return Ok(());
    }
    with_control_db(&control_db_path.into(), |db| {
        with_immediate_transaction(db, |db| {
            for path in paths.iter().map(encode_node_utf8) {
                delete_session_path_rows(db, &path, statements)?;
            }
            Ok(())
        })
    })
}

/// Runs `statements` for one session path and removes its capability flags.
fn delete_session_path_rows(db: &Connection, path: &str, statements: &[&str]) -> Result<(), ControlDbError> {
    for statement in statements {
        db.execute(statement, params![path])?;
    }
    for capability in SessionCapability::ALL {
        let table = capability.table();
        db.execute(&format!("DELETE FROM {table} WHERE session_path = ?"), params![path])?;
    }
    cancel_scheduled_resume_rows(db, Some(path), None)?;
    delete_release_permissions_at_path(db, path)
}

/// `relocateSessionControlData`.
pub fn relocate_session_control_data(
    control_db_path: impl Into<JsString>,
    old_session_path: impl Into<JsString>,
    new_session_path: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    let old_session_path = old_session_path.into();
    let new_session_path = new_session_path.into();
    if old_session_path == new_session_path {
        return Ok(());
    }
    with_control_db(&control_db_path.into(), |db| {
        let now = crate::utils::iso_time::now_iso_string();
        with_immediate_transaction(db, |db| {
            relocate_session_control_data_in_transaction(db, &old_session_path, &new_session_path, &now)
        })
    })
}

/// Tables whose rows move with their `session_path` and stamp `updated_at`.
const RELOCATED_SESSION_PATH_TABLES: &[&str] = &[
    "session_metadata",
    "session_sandbox_profiles",
    "session_network_access",
    "session_stop_reasons",
    "session_history_walks",
    "multi_agent_agents",
    "multi_agent_terminal_outbox",
    "multi_agent_mailbox_messages",
    "multi_agent_open_questions",
];

/// Relocates session-keyed rows but clears release permissions at both paths.
fn relocate_session_control_data_in_transaction(
    db: &Connection,
    old_session_path: &JsString,
    new_session_path: &JsString,
    now: &str,
) -> Result<(), ControlDbError> {
    if old_session_path == new_session_path {
        return Ok(());
    }
    let old_session_path = &encode_node_utf8(old_session_path);
    let new_session_path = &encode_node_utf8(new_session_path);
    delete_release_permissions_at_path(db, old_session_path)?;
    delete_release_permissions_at_path(db, new_session_path)?;
    for table in RELOCATED_SESSION_PATH_TABLES {
        relocate_rows_by_session_path(db, table, old_session_path, new_session_path, now)?;
    }
    for capability in SessionCapability::ALL {
        relocate_rows_by_session_path(db, &capability.table(), old_session_path, new_session_path, now)?;
    }
    cancel_scheduled_resume_rows(db, Some(new_session_path), None)?;
    db.execute(
        "UPDATE scheduled_resumes SET session_path = ? WHERE session_path = ?",
        params![new_session_path, old_session_path],
    )?;
    relocate_multi_agent_runtime_owners(db, old_session_path, new_session_path)?;
    relocate_multi_agent_counters(db, old_session_path, new_session_path, now)?;
    db.execute(
        "UPDATE runtime_mailbox_listeners SET session_path = ? WHERE session_path = ?",
        params![new_session_path, old_session_path],
    )?;
    Ok(())
}

/// `relocateAndArchiveSession`.
pub fn relocate_and_archive_session(
    control_db_path: impl Into<JsString>,
    old_session_path: impl Into<JsString>,
    new_session_path: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    relocate_and_set_archive_state(control_db_path, old_session_path, new_session_path, true)
}
/// `relocateAndUnarchiveSession`.
pub fn relocate_and_unarchive_session(
    control_db_path: impl Into<JsString>,
    old_session_path: impl Into<JsString>,
    new_session_path: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    relocate_and_set_archive_state(control_db_path, old_session_path, new_session_path, false)
}
fn relocate_and_set_archive_state(
    control_db_path: impl Into<JsString>,
    old_session_path: impl Into<JsString>,
    new_session_path: impl Into<JsString>,
    archived: bool,
) -> Result<(), ControlDbError> {
    let old_session_path = &old_session_path.into();
    let new_session_path = &new_session_path.into();
    with_control_db(&control_db_path.into(), |db| {
        with_immediate_transaction(db, |db| {
            let now = crate::utils::iso_time::now_iso_string();
            relocate_session_control_data_in_transaction(db, old_session_path, new_session_path, &now)?;
            let destination = encode_node_utf8(new_session_path);
            db.execute(
                "UPDATE session_metadata SET archived_at = ?, updated_at = ? WHERE session_path = ?",
                params![archived.then_some(&now), now, destination],
            )?;
            if archived {
                cancel_scheduled_resume_rows(db, Some(&destination), None)?;
            }
            Ok(())
        })
    })
}

fn relocate_rows_by_session_path(
    db: &Connection,
    table: &str,
    old_session_path: &str,
    new_session_path: &str,
    now: &str,
) -> Result<(), ControlDbError> {
    db.execute(
        &format!("DELETE FROM {table} WHERE session_path = ?"),
        params![new_session_path],
    )?;
    db.execute(
        &format!("UPDATE {table} SET session_path = ?, updated_at = ? WHERE session_path = ?"),
        params![new_session_path, now, old_session_path],
    )?;
    Ok(())
}

/// `(next_agent_number, next_message_number)` of a session, when it has counters.
fn read_multi_agent_counters(db: &Connection, session_path: &str) -> Result<Option<(i64, i64)>, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT next_agent_number, next_message_number FROM multi_agent_counters_v2 WHERE session_path = ?",
            params![session_path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

fn relocate_multi_agent_counters(
    db: &Connection,
    old_session_path: &str,
    new_session_path: &str,
    now: &str,
) -> Result<(), ControlDbError> {
    let Some((old_agent, old_message)) = read_multi_agent_counters(db, old_session_path)? else {
        return Ok(());
    };
    let (new_agent, new_message) = read_multi_agent_counters(db, new_session_path)?.unwrap_or((1, 1));
    db.execute(
        "DELETE FROM multi_agent_counters_v2 WHERE session_path = ?",
        params![new_session_path],
    )?;
    db.execute(
        "UPDATE multi_agent_counters_v2
		 SET session_path = ?, next_agent_number = ?, next_message_number = ?, updated_at = ?
		 WHERE session_path = ?",
        params![
            new_session_path,
            old_agent.max(new_agent),
            old_message.max(new_message),
            now,
            old_session_path
        ],
    )?;
    Ok(())
}

fn relocate_multi_agent_runtime_owners(
    db: &Connection,
    old_session_path: &str,
    new_session_path: &str,
) -> Result<(), ControlDbError> {
    db.execute(
        "DELETE FROM multi_agent_runtime_owners WHERE session_path = ?",
        params![new_session_path],
    )?;
    db.execute(
        "UPDATE multi_agent_runtime_owners SET session_path = ? WHERE session_path = ?",
        params![new_session_path, old_session_path],
    )?;
    Ok(())
}
