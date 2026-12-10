//! Quiescence-gated lifecycle protocol migrations: legacy multi-agent payloads, session names, terminal outbox, runtime owners and lifecycle rows.

use super::*;
use pi_js_compat::js_json::JsObject;

#[derive(Debug, Clone, PartialEq, Eq)]
enum LifecycleMigrationOwnerTableKind {
    Missing,
    WithoutProcessIdentity,
    WithProcessIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LifecycleMigrationOwnerTableState {
    kind: LifecycleMigrationOwnerTableKind,
    process_identities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LifecycleProtocolMigrationState {
    dispatch_leases: LifecycleMigrationOwnerTableState,
    runtime_owners: LifecycleMigrationOwnerTableState,
    runtime_pids: Vec<u32>,
}

pub(super) fn migrate_legacy_multi_agent_payloads(
    db: &Connection,
    self_restart_process_id: Option<u32>,
) -> Result<(), ControlDbError> {
    let target_version = LIFECYCLE_PROTOCOL_SCHEMA_VERSION;
    if read_user_version(db)? >= target_version {
        return Ok(());
    }
    let migration_state = read_lifecycle_protocol_migration_state(db)?;
    assert_control_db_migration_quiescent(
        &migration_state,
        self_restart_process_id,
        "lifecycle protocol",
        target_version,
    )?;
    let migration_timestamp = crate::utils::iso_time::now_iso_string();

    with_immediate_transaction(db, |db| {
        if read_user_version(db)? >= target_version {
            return Ok(());
        }
        let current_state = read_lifecycle_protocol_migration_state(db)?;
        if migration_state != current_state {
            return Err(ControlDbError::new(
                "Lifecycle protocol migration state changed while acquiring the writer lock; retry",
            ));
        }

        migrate_legacy_lifecycle_tables(db, &migration_timestamp)?;
        db.execute_batch(&format!("PRAGMA user_version = {target_version}"))?;
        Ok(())
    })
}

fn migrate_legacy_lifecycle_tables(db: &Connection, migration_timestamp: &str) -> Result<(), ControlDbError> {
    migrate_legacy_multi_agent_counters(db)?;
    drop_lifecycle_access_control_triggers(db)?;
    db.execute_batch("DROP TABLE IF EXISTS multi_agent_recovery_leader")?;
    migrate_terminal_outbox_schema(db)?;
    migrate_runtime_owner_table(db)?;
    migrate_legacy_lifecycle_rows(db, migration_timestamp)?;
    migrate_legacy_multi_agent_payload_table(db, "multi_agent_agents", "agent_id", migration_timestamp)?;
    migrate_legacy_multi_agent_payload_table(db, "multi_agent_mailbox_messages", "message_id", migration_timestamp)?;
    migrate_legacy_runtime_mailbox_messages(db, migration_timestamp)?;
    create_legacy_artifact_field_triggers(db)
}

/// `migrateLegacySessionNames`.
pub(super) fn migrate_legacy_session_names(
    db: &Connection,
    self_restart_process_id: Option<u32>,
) -> Result<(), ControlDbError> {
    let target_version = CONTROL_DB_SCHEMA_VERSION;
    if read_user_version(db)? >= target_version {
        return Ok(());
    }
    let migration_state = read_lifecycle_protocol_migration_state(db)?;
    assert_control_db_migration_quiescent(
        &migration_state,
        self_restart_process_id,
        "session name schema",
        target_version,
    )?;

    with_immediate_transaction(db, |db| {
        if read_user_version(db)? >= target_version {
            return Ok(());
        }
        let current_state = read_lifecycle_protocol_migration_state(db)?;
        if migration_state != current_state {
            return Err(ControlDbError::new(
                "Session name migration state changed while acquiring the writer lock; retry",
            ));
        }
        assert_control_db_migration_quiescent(
            &current_state,
            self_restart_process_id,
            "session name schema",
            target_version,
        )?;
        move_legacy_session_names_into_metadata(db)?;
        db.execute_batch(&format!("PRAGMA user_version = {target_version}"))?;
        Ok(())
    })
}

/// `moveLegacySessionNamesIntoMetadata`.
fn move_legacy_session_names_into_metadata(db: &Connection) -> Result<(), ControlDbError> {
    if !table_exists(db, "named_sessions")? {
        return Ok(());
    }
    let mut statement = db.prepare("SELECT session_path, name FROM named_sessions")?;
    let legacy_rows = statement
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    for (session_path, name) in legacy_rows {
        db.execute(
            "UPDATE session_metadata SET name = ? WHERE session_path = ?",
            params![
                encode_node_utf8(
                    &super::super::sessions::normalize_session_name(Some(&name.into())).unwrap_or_default()
                ),
                session_path
            ],
        )?;
    }
    db.execute_batch("DROP TABLE named_sessions")?;
    Ok(())
}

fn read_lifecycle_protocol_migration_state(db: &Connection) -> Result<LifecycleProtocolMigrationState, ControlDbError> {
    let mut statement = db.prepare(
        "SELECT pid FROM runtime_mailbox_listeners
				 UNION
				 SELECT pid FROM session_health WHERE pid IS NOT NULL
				 ORDER BY pid",
    )?;
    let runtime_pids = statement
        .query_map([], |row| row.get::<_, u32>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(LifecycleProtocolMigrationState {
        dispatch_leases: read_lifecycle_migration_owner_table_state(db, "multi_agent_dispatch_leases")?,
        runtime_owners: read_lifecycle_migration_owner_table_state(db, "multi_agent_runtime_owners")?,
        runtime_pids,
    })
}

fn read_lifecycle_migration_owner_table_state(
    db: &Connection,
    table_name: &str,
) -> Result<LifecycleMigrationOwnerTableState, ControlDbError> {
    if !table_exists(db, table_name)? {
        return Ok(LifecycleMigrationOwnerTableState {
            kind: LifecycleMigrationOwnerTableKind::Missing,
            process_identities: Vec::new(),
        });
    }
    if !table_columns(db, table_name)?.contains("process_identity") {
        return Ok(LifecycleMigrationOwnerTableState {
            kind: LifecycleMigrationOwnerTableKind::WithoutProcessIdentity,
            process_identities: Vec::new(),
        });
    }
    let mut statement = db.prepare(&format!(
        "SELECT process_identity FROM {table_name} WHERE process_identity IS NOT NULL ORDER BY process_identity"
    ))?;
    let process_identities = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(LifecycleMigrationOwnerTableState {
        kind: LifecycleMigrationOwnerTableKind::WithProcessIdentity,
        process_identities,
    })
}

fn assert_control_db_migration_quiescent(
    state: &LifecycleProtocolMigrationState,
    self_restart_process_id: Option<u32>,
    migration_name: &str,
    target_version: i64,
) -> Result<(), ControlDbError> {
    let mut live_runtime_pids: Vec<u32> = state
        .runtime_pids
        .iter()
        .copied()
        .filter(|pid| is_pi_runtime_process_alive(*pid))
        .collect();
    for table_state in [&state.dispatch_leases, &state.runtime_owners] {
        for serialized_identity in &table_state.process_identities {
            if let Ok(identity) = super::super::parse_process_identity(serialized_identity)
                && is_process_identity_alive(&identity)
            {
                live_runtime_pids.push(identity.pid);
            }
        }
    }
    let mut seen = HashSet::new();
    let unique_live_pids: Vec<u32> = live_runtime_pids
        .into_iter()
        .filter(|pid| seen.insert(*pid) && Some(*pid) != self_restart_process_id)
        .collect();
    if unique_live_pids.is_empty() {
        return Ok(());
    }
    let pids = unique_live_pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    Err(ControlDbError::new(format!(
        "Cannot activate {migration_name} version {target_version} while lifecycle owners are active (PIDs: {pids}). Stop all Pi and detached runner processes, then retry"
    )))
}

fn migrate_terminal_outbox_schema(db: &Connection) -> Result<(), ControlDbError> {
    if !table_exists(db, "multi_agent_terminal_events")? {
        return Ok(());
    }
    db.execute_batch(
        "
		DROP TABLE IF EXISTS multi_agent_terminal_cursors;
		ALTER TABLE multi_agent_terminal_outbox RENAME TO multi_agent_terminal_outbox_v12;
		CREATE TABLE multi_agent_terminal_outbox (
			session_path TEXT NOT NULL,
			agent_id TEXT NOT NULL,
			terminal_revision INTEGER NOT NULL,
			event_kind TEXT NOT NULL,
			status TEXT NOT NULL,
			claim_id TEXT,
			claimed_at TEXT,
			delivered_at TEXT,
			attempt_count INTEGER NOT NULL DEFAULT 0,
			last_error TEXT,
			updated_at TEXT NOT NULL,
			PRIMARY KEY (session_path, agent_id, terminal_revision, event_kind)
		);
		INSERT INTO multi_agent_terminal_outbox
		SELECT * FROM multi_agent_terminal_outbox_v12 WHERE status != 'delivered';
		DROP TABLE multi_agent_terminal_outbox_v12;
		DROP TABLE multi_agent_terminal_events;
		CREATE INDEX IF NOT EXISTS multi_agent_terminal_outbox_status_idx
		ON multi_agent_terminal_outbox(status, updated_at);
	",
    )?;
    Ok(())
}

fn migrate_runtime_owner_table(db: &Connection) -> Result<(), ControlDbError> {
    migrate_dispatch_leases(db)?;
    drop_runtime_owner_lease_columns(db)
}

/// Copies legacy dispatch leases into `multi_agent_runtime_owners` and drops the lease table.
fn migrate_dispatch_leases(db: &Connection) -> Result<(), ControlDbError> {
    if !table_exists(db, "multi_agent_dispatch_leases")? {
        return Ok(());
    }
    let has_exact_process_identity = table_columns(db, "multi_agent_dispatch_leases")?.contains("process_identity");
    let copy_columns = if has_exact_process_identity {
        "session_path, agent_id, process_identity, owner_session_id, owner_agent_id"
    } else {
        "session_path, agent_id"
    };
    db.execute_batch(&format!(
        "
			INSERT OR REPLACE INTO multi_agent_runtime_owners ({copy_columns})
			SELECT {copy_columns} FROM multi_agent_dispatch_leases;
			DROP TABLE multi_agent_dispatch_leases;
			DROP INDEX IF EXISTS multi_agent_dispatch_leases_expiry_idx;
		"
    ))?;
    Ok(())
}

/// Rebuilds a lease-based `multi_agent_runtime_owners` table without its lease columns.
fn drop_runtime_owner_lease_columns(db: &Connection) -> Result<(), ControlDbError> {
    if !table_columns(db, "multi_agent_runtime_owners")?.contains("lease_id") {
        return Ok(());
    }
    db.execute_batch(
        "
		ALTER TABLE multi_agent_runtime_owners RENAME TO multi_agent_runtime_owners_legacy;
		CREATE TABLE multi_agent_runtime_owners (
			session_path TEXT NOT NULL,
			agent_id TEXT NOT NULL,
			process_identity TEXT,
			owner_session_id TEXT,
			owner_agent_id TEXT,
			PRIMARY KEY (session_path, agent_id)
		);
		INSERT INTO multi_agent_runtime_owners (session_path, agent_id)
		SELECT session_path, agent_id FROM multi_agent_runtime_owners_legacy;
		DROP TABLE multi_agent_runtime_owners_legacy;
		DROP INDEX IF EXISTS multi_agent_runtime_owners_expiry_idx;
	",
    )?;
    Ok(())
}

fn migrate_legacy_lifecycle_rows(db: &Connection, now_iso: &str) -> Result<(), ControlDbError> {
    let mut statement = db.prepare(
        "SELECT agents.session_path, agents.agent_id, agents.data
		FROM multi_agent_agents AS agents LEFT JOIN multi_agent_runtime_owners AS owners
		ON owners.session_path = agents.session_path AND owners.agent_id = agents.agent_id
		WHERE owners.agent_id IS NULL OR owners.process_identity IS NULL",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (session_path, agent_id, data) in rows {
        migrate_legacy_lifecycle_row(db, &session_path, &agent_id, &data, now_iso)?;
    }
    Ok(())
}

fn migrate_legacy_lifecycle_row(
    db: &Connection,
    session_path: &str,
    agent_id: &str,
    data: &str,
    now_iso: &str,
) -> Result<(), ControlDbError> {
    let context = js_format!("multi_agent_agents:{}#{}", session_path, agent_id);
    let agent = parse_stored_json_object_lossless(data, &context)?;
    let lifecycle = agent.get("lifecycle").and_then(Value::as_string);
    if lifecycle.is_some_and(|value| value == "queued") {
        db.execute(
            "INSERT OR IGNORE INTO multi_agent_runtime_owners (session_path, agent_id) VALUES (?, ?)",
            params![session_path, agent_id],
        )?;
        return Ok(());
    }
    let is_live_runtime =
        lifecycle.is_some_and(|value| LIVE_RUNTIME_LIFECYCLES.iter().any(|candidate| value == *candidate));
    if !is_live_runtime {
        return Ok(());
    }
    record_lost_legacy_runtime(db, session_path, agent_id, &agent, now_iso)
}

const LIVE_RUNTIME_LIFECYCLES: [&str; 5] = [
    "starting",
    "running",
    "waiting_for_input",
    "steering_pending",
    "cancelling",
];

/// Fails a legacy agent whose runtime was lost and queues its `lost_runtime` terminal event.
fn record_lost_legacy_runtime(
    db: &Connection,
    session_path: &str,
    agent_id: &str,
    agent: &JsObject,
    now_iso: &str,
) -> Result<(), ControlDbError> {
    let (updated, terminal_revision) = fail_legacy_runtime_agent(agent, now_iso);
    db.execute(
        "UPDATE multi_agent_agents SET data = ?, updated_at = ? WHERE session_path = ? AND agent_id = ?",
        params![
            js_json::stringify_lossless(&Value::Object(updated)),
            now_iso,
            session_path,
            agent_id
        ],
    )?;
    db.execute(
        "INSERT INTO multi_agent_terminal_outbox (session_path, agent_id, terminal_revision, event_kind, status, attempt_count, updated_at) VALUES (?, ?, ?, 'lost_runtime', 'pending', 0, ?)",
        params![session_path, agent_id, terminal_revision, now_iso],
    )?;
    Ok(())
}

fn fail_legacy_runtime_agent(agent: &JsObject, now_iso: &str) -> (JsObject, i64) {
    let terminal_revision = agent
        .get("revision")
        .and_then(Value::as_f64)
        .map(|value| value as i64)
        .map_or(1, |revision| revision + 1);
    let mut updated = agent.clone();
    updated.insert(
        "error".into(),
        pi_js_compat::js_json!({
            "code": "lost_runtime",
            "message": "Legacy active agent had no fenced runtime ownership during protocol migration.",
        }),
    );
    updated.insert("lifecycle".into(), Value::String("failed".into()));
    updated.insert("revision".into(), Value::Number(terminal_revision as f64));
    updated.insert("updatedAt".into(), Value::String(now_iso.into()));
    updated.shift_remove("worker");
    (updated, terminal_revision)
}

fn drop_lifecycle_access_control_triggers(db: &Connection) -> Result<(), ControlDbError> {
    db.execute_batch(
        "
		DROP TRIGGER IF EXISTS multi_agent_agents_require_authorized_lifecycle_update;
		DROP TRIGGER IF EXISTS multi_agent_agents_require_lifecycle_protocol_insert;
		DROP TRIGGER IF EXISTS multi_agent_agents_require_lifecycle_protocol_update;
	",
    )?;
    Ok(())
}
