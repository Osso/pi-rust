//! Control database schema and migrations (`initializeSchema` in `session-control-db.ts`).

use pi_js_compat::js_format;
use std::collections::HashSet;

use pi_js_compat::js_json::JsValue as Value;
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    ControlDbError, parse_stored_json_object_lossless, require_native_string_field, to_runtime_mailbox_message_kind,
    to_runtime_mailbox_message_status, validate_mailbox_object, with_immediate_transaction,
    write_canonical_mailbox_payload,
};
use crate::core::runtime_process::{is_pi_runtime_process_alive, is_process_identity_alive};
use pi_js_compat::js_json::{self, JsString, encode_node_utf8};

mod legacy_artifacts;
mod lifecycle_migration;
mod mailbox_migration;
mod mailbox_routing;

use legacy_artifacts::{create_legacy_artifact_field_triggers, migrate_legacy_multi_agent_payload_table};
use lifecycle_migration::{migrate_legacy_multi_agent_payloads, migrate_legacy_session_names};
use mailbox_migration::migrate_legacy_runtime_mailbox_messages;
pub(crate) use mailbox_routing::{add_runtime_mailbox_routing, assert_runtime_mailbox_routing_with_fields};

/// Version that carries the multi-agent lifecycle payload migration.
pub const LIFECYCLE_PROTOCOL_SCHEMA_VERSION: i64 = 14;
/// Version that makes `session_metadata.name` the only session-name store.
pub const CONTROL_DB_SCHEMA_VERSION: i64 = 15;

const CREATE_SCHEMA_SQL: &str = "
		CREATE TABLE IF NOT EXISTS incoming_messages (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			content TEXT NOT NULL,
			status TEXT NOT NULL,
			created_at TEXT NOT NULL,
			claimed_at TEXT,
			completed_at TEXT,
			error TEXT
		);

		CREATE TABLE IF NOT EXISTS codex_restriction_recovery_claims (
			user_request_id TEXT PRIMARY KEY NOT NULL,
			claimed_at TEXT NOT NULL
		);

		CREATE TABLE IF NOT EXISTS last_message (
			id INTEGER PRIMARY KEY CHECK (id = 1),
			role TEXT NOT NULL,
			content TEXT NOT NULL,
			updated_at TEXT NOT NULL
		);

		CREATE TABLE IF NOT EXISTS runtime_mailbox_listeners (
			recipient_session_id TEXT NOT NULL,
			recipient_agent_id_key TEXT NOT NULL,
			pid INTEGER NOT NULL,
			runtime_instance_id TEXT,
			session_path TEXT,
			session_path_asserted_at TEXT,
			question_relay_instance_id TEXT,
			updated_at TEXT NOT NULL,
			PRIMARY KEY (recipient_session_id, recipient_agent_id_key)
		);

		CREATE INDEX IF NOT EXISTS runtime_mailbox_listeners_main_idx
		ON runtime_mailbox_listeners(recipient_session_id) WHERE recipient_agent_id_key = '';

		-- Reminders moved to the llm-tasks tracker (tasks with a due time).
		DROP TABLE IF EXISTS reminders;
		DROP TABLE IF EXISTS tool_pyrun_proxies;

		CREATE TABLE IF NOT EXISTS prompt_history (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			content TEXT NOT NULL,
			created_at TEXT NOT NULL
		);

		CREATE TABLE IF NOT EXISTS user_questions (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			target_host TEXT,
			target_session_id TEXT NOT NULL,
			question TEXT NOT NULL,
			status TEXT NOT NULL CHECK (status IN ('open', 'answered')),
			answer TEXT,
			created_at TEXT NOT NULL,
			answered_at TEXT,
			parent_id INTEGER
		);

		CREATE INDEX IF NOT EXISTS user_questions_created_at_idx
		ON user_questions(created_at DESC, id DESC);

		CREATE INDEX IF NOT EXISTS prompt_history_id_idx
		ON prompt_history(id DESC);

		CREATE TABLE IF NOT EXISTS scheduled_resumes (
			session_id TEXT PRIMARY KEY NOT NULL,
			session_path TEXT NOT NULL,
			due_ms INTEGER NOT NULL,
			prompt_json TEXT NOT NULL,
			reminder INTEGER NOT NULL DEFAULT 0
		);
		CREATE INDEX IF NOT EXISTS scheduled_resumes_path_idx ON scheduled_resumes(session_path);

		CREATE TABLE IF NOT EXISTS session_metadata (
			session_path TEXT PRIMARY KEY,
			id TEXT NOT NULL,
			cwd TEXT NOT NULL,
			name TEXT,
			name_revision INTEGER NOT NULL DEFAULT 0,
			parent_session_path TEXT,
			root_ref TEXT,
			server_managed INTEGER NOT NULL DEFAULT 0,
			tool_session INTEGER NOT NULL DEFAULT 0,
			tool_caller TEXT,
			archived_at TEXT,
			goal_json TEXT,
			is_subagent INTEGER NOT NULL DEFAULT 0,
			subagent_name TEXT,
			model_provider TEXT,
			model_id TEXT,
			thinking_level TEXT,
			created_at TEXT NOT NULL,
			modified_at TEXT NOT NULL,
			message_count INTEGER NOT NULL,
			first_message TEXT NOT NULL,
			updated_at TEXT NOT NULL
		);

		CREATE INDEX IF NOT EXISTS session_metadata_modified_at_idx
		ON session_metadata(modified_at DESC, updated_at DESC);

		CREATE TABLE IF NOT EXISTS session_metadata_indexed_roots (
			root TEXT PRIMARY KEY,
			indexed_at TEXT NOT NULL
		);

		CREATE INDEX IF NOT EXISTS session_metadata_id_idx
		ON session_metadata(id);

		CREATE INDEX IF NOT EXISTS session_metadata_name_idx
		ON session_metadata(name);

		CREATE TABLE IF NOT EXISTS session_sandbox_profiles (
			session_path TEXT PRIMARY KEY,
			session_id TEXT NOT NULL,
			profile TEXT NOT NULL,
			updated_at TEXT NOT NULL
		);

		CREATE TABLE IF NOT EXISTS session_network_access (
			session_path TEXT PRIMARY KEY,
			session_id TEXT NOT NULL,
			network_access TEXT NOT NULL,
			updated_at TEXT NOT NULL
		);

		CREATE TABLE IF NOT EXISTS session_deployment_permissions (
			session_path TEXT NOT NULL,
			session_id TEXT NOT NULL,
			project_id TEXT NOT NULL,
			updated_at TEXT NOT NULL,
			PRIMARY KEY (session_path, session_id, project_id)
		);

		CREATE TABLE IF NOT EXISTS session_journal_access (
			session_path TEXT NOT NULL,
			session_id TEXT NOT NULL,
			project_id TEXT NOT NULL,
			updated_at TEXT NOT NULL,
			PRIMARY KEY (session_path, session_id, project_id)
		);

		CREATE TABLE IF NOT EXISTS session_release_scopes (
			scope TEXT PRIMARY KEY,
			session_path TEXT NOT NULL,
			session_id TEXT NOT NULL
		);

		CREATE TABLE IF NOT EXISTS multi_agent_agents (
			session_path TEXT NOT NULL,
			agent_id TEXT NOT NULL,
			data TEXT NOT NULL,
			updated_at TEXT NOT NULL,
			PRIMARY KEY (session_path, agent_id)
		);

		CREATE INDEX IF NOT EXISTS multi_agent_agents_agent_updated_at_idx
		ON multi_agent_agents(CASE WHEN json_valid(data) THEN json_extract(data, '$.updatedAt') END);

		CREATE INDEX IF NOT EXISTS multi_agent_agents_detached_lifecycle_idx
		ON multi_agent_agents(
			json_extract(data, '$.detached'),
			json_extract(data, '$.lifecycle')
		)
		WHERE json_valid(data);

		-- Match ACTIVE_AGENTS_SQL so summary polls skip terminal payloads on live paths.
		CREATE INDEX IF NOT EXISTS multi_agent_agents_active_session_idx
		ON multi_agent_agents(session_path)
		WHERE json_valid(data) AND json_extract(data, '$.lifecycle') NOT IN ('completed','failed','aborted');

		CREATE INDEX IF NOT EXISTS multi_agent_agents_malformed_session_idx
		ON multi_agent_agents(session_path)
		WHERE NOT json_valid(data);

		CREATE INDEX IF NOT EXISTS multi_agent_agents_parent_idx
		ON multi_agent_agents(session_path, json_extract(data, '$.parentId'))
		WHERE json_valid(data);

		CREATE TABLE IF NOT EXISTS multi_agent_runtime_owners (
			session_path TEXT NOT NULL,
			agent_id TEXT NOT NULL,
			process_identity TEXT,
			owner_session_id TEXT,
			owner_agent_id TEXT,
			PRIMARY KEY (session_path, agent_id)
		);

		CREATE TABLE IF NOT EXISTS multi_agent_terminal_outbox (
			session_path TEXT NOT NULL,
			agent_id TEXT NOT NULL,
			terminal_revision INTEGER NOT NULL,
			event_kind TEXT NOT NULL,
			status TEXT NOT NULL,
			claim_id TEXT,
			claimed_at TEXT,
			-- Unused since delivery deletes rows; dropping it needs a quiescent schema migration.
			delivered_at TEXT,
			attempt_count INTEGER NOT NULL DEFAULT 0,
			last_error TEXT,
			updated_at TEXT NOT NULL,
			PRIMARY KEY (session_path, agent_id, terminal_revision, event_kind)
		);

		CREATE INDEX IF NOT EXISTS multi_agent_terminal_outbox_status_idx
		ON multi_agent_terminal_outbox(status, updated_at);

		CREATE TABLE IF NOT EXISTS multi_agent_mailbox_messages (
			session_path TEXT NOT NULL,
			message_id TEXT NOT NULL,
			data TEXT NOT NULL,
			updated_at TEXT NOT NULL,
			PRIMARY KEY (session_path, message_id)
		);

		CREATE INDEX IF NOT EXISTS multi_agent_mailbox_recipient_status_idx
		ON multi_agent_mailbox_messages(
			CASE WHEN json_valid(data) THEN json_extract(data, '$.recipientSessionId') END,
			CASE WHEN json_valid(data) THEN json_extract(data, '$.recipientAgentId') END,
			CASE WHEN json_valid(data) THEN json_extract(data, '$.status') END
		);

		CREATE TABLE IF NOT EXISTS multi_agent_counters_v2 (
			session_path TEXT PRIMARY KEY,
			next_agent_number INTEGER NOT NULL,
			next_message_number INTEGER NOT NULL,
			updated_at TEXT NOT NULL
		);

		CREATE TABLE IF NOT EXISTS session_health (
			session_id TEXT PRIMARY KEY,
			agent_generation INTEGER NOT NULL,
			pid INTEGER,
			last_active_at TEXT,
			last_checked_at TEXT,
			check_status TEXT NOT NULL,
			checked_generation INTEGER,
			check_latency_ms INTEGER,
			updated_at TEXT NOT NULL
		);

		CREATE TABLE IF NOT EXISTS architect_requests (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			sender_session_id TEXT NOT NULL,
			project_cwd TEXT,
			body TEXT NOT NULL,
			status TEXT NOT NULL,
			created_at TEXT NOT NULL,
			claimed_at TEXT,
			claim_token TEXT,
			completed_at TEXT
		);

		CREATE INDEX IF NOT EXISTS architect_requests_status_id_idx
		ON architect_requests(status, id);

		CREATE TABLE IF NOT EXISTS supervisor_requests (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			sender_session_id TEXT NOT NULL,
			project_id TEXT NOT NULL,
			kind TEXT NOT NULL,
			payload_json TEXT NOT NULL,
			deadline_at TEXT NOT NULL,
			status TEXT NOT NULL,
			created_at TEXT NOT NULL,
			claimed_at TEXT,
			claim_token TEXT,
			completed_at TEXT,
			response_json TEXT
		);

		CREATE INDEX IF NOT EXISTS supervisor_requests_priority_idx
		ON supervisor_requests(status, kind, id);

		CREATE INDEX IF NOT EXISTS supervisor_requests_finished_expiry_idx
		ON supervisor_requests(status, completed_at)
		WHERE kind != 'question' AND status IN ('completed', 'cancelled');

		CREATE INDEX IF NOT EXISTS supervisor_requests_question_expiry_idx
		ON supervisor_requests(created_at) WHERE kind = 'question';

		CREATE TABLE IF NOT EXISTS shared_channel_messages (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			sender_session_id TEXT NOT NULL,
			sender_agent_id TEXT,
			body TEXT NOT NULL,
			created_at TEXT NOT NULL
		);

		CREATE INDEX IF NOT EXISTS shared_channel_messages_id_idx
		ON shared_channel_messages(id);

		CREATE TABLE IF NOT EXISTS shared_channel_cursors (
			session_id TEXT NOT NULL,
			agent_id_key TEXT NOT NULL,
			last_seen_id INTEGER NOT NULL,
			updated_at TEXT NOT NULL,
			PRIMARY KEY (session_id, agent_id_key)
		);
	";

const SESSION_METADATA_INDEXES_SQL: &str = "CREATE INDEX IF NOT EXISTS session_metadata_parent_session_path_idx
		ON session_metadata(parent_session_path);
        CREATE INDEX IF NOT EXISTS session_metadata_empty_main_idx
		ON session_metadata(id, session_path)
		WHERE archived_at IS NULL AND is_subagent = 0 AND message_count = 0;
        CREATE INDEX IF NOT EXISTS session_metadata_main_idx
		ON session_metadata(archived_at)
		WHERE is_subagent = 0;
        CREATE INDEX IF NOT EXISTS session_metadata_root_idx
		ON session_metadata(root_ref, archived_at);";

/// Channel `created_at` index and the trigger that stamps mailbox payloads missing `createdAt`.
const MESSAGE_CREATED_AT_SCHEMA_SQL: &str = "CREATE INDEX IF NOT EXISTS shared_channel_messages_created_at_idx
		ON shared_channel_messages(created_at);
        CREATE TRIGGER IF NOT EXISTS multi_agent_mailbox_default_birth
		AFTER INSERT ON multi_agent_mailbox_messages
		WHEN CASE WHEN json_valid(NEW.data) THEN
			COALESCE(json_type(NEW.data, '$.createdAt'), 'null') = 'null' ELSE 0 END
		BEGIN
			UPDATE multi_agent_mailbox_messages
			SET data = json_set(NEW.data, '$.createdAt', strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
			WHERE rowid = NEW.rowid;
		END;";

/// `initializeSchema`.
pub fn initialize_schema(db: &Connection, self_restart_process_id: Option<u32>) -> Result<(), ControlDbError> {
    assert_supported_control_db_schema_version(db)?;
    db.execute_batch(CREATE_SCHEMA_SQL)?;
    create_session_capability_tables(db)?;
    let schema_version = read_user_version(db)?;
    if schema_version >= LIFECYCLE_PROTOCOL_SCHEMA_VERSION {
        migrate_legacy_multi_agent_counters(db)?;
    }
    migrate_legacy_multi_agent_payloads(db, self_restart_process_id)?;
    add_missing_session_metadata_columns(db)?;
    super::session_roots::migrate_session_roots(db)?;
    migrate_authsudo_generations(db)?;
    migrate_foreign_root_generations(db)?;
    db.execute_batch(SESSION_METADATA_INDEXES_SQL)?;
    migrate_legacy_session_names(db, self_restart_process_id)?;
    add_missing_coordination_columns(db)?;
    db.execute_batch(MESSAGE_CREATED_AT_SCHEMA_SQL)?;
    db.execute_batch(super::question_changes::QUESTION_CHANGES_SCHEMA_SQL)?;
    db.execute_batch(super::open_questions::OPEN_QUESTIONS_SCHEMA_SQL)?;
    db.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS multi_agent_mailbox_created_at_ms_idx
		ON multi_agent_mailbox_messages({})",
        super::retention::MAILBOX_CREATED_AT_MS_SQL
    ))?;
    super::agents::migrate_structured_terminal_notices(db)?;
    super::retention::cleanup_expired_messages(db)?;
    remove_parent_requests_table(db)
}

/// A removed feature left this table with copies of keys in it, so its data is overwritten in the
/// database file and in the write-ahead log.
fn remove_parent_requests_table(db: &Connection) -> Result<(), ControlDbError> {
    if !table_exists(db, "parent_requests")? {
        return Ok(());
    }
    db.execute_batch(
        "PRAGMA secure_delete = ON;
         DROP TABLE IF EXISTS parent_requests;
         PRAGMA secure_delete = OFF;
         PRAGMA wal_checkpoint(TRUNCATE);",
    )?;
    Ok(())
}

/// One additive table per [`super::SessionCapability`] flag; a row means on.
fn create_session_capability_tables(db: &Connection) -> Result<(), ControlDbError> {
    for capability in super::SessionCapability::ALL {
        db.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS {} (
				session_path TEXT PRIMARY KEY,
				session_id TEXT NOT NULL,
				updated_at TEXT NOT NULL
			);",
            capability.table()
        ))?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_keep_open_seeded (
            session_id TEXT PRIMARY KEY,
            seeded_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS session_stop_reasons (
            session_path TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            reason TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS session_history_walks (
            session_path TEXT PRIMARY KEY,
            walk TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );",
    )?;
    Ok(())
}

/// Retain revocations independently of metadata: a root may move away and be indexed again.
fn migrate_authsudo_generations(db: &Connection) -> Result<(), ControlDbError> {
    if table_exists(db, "authsudo_root_generations")? {
        return Ok(());
    }
    with_immediate_transaction(db, |db| {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS authsudo_root_generations (
                root_ref TEXT PRIMARY KEY NOT NULL, generation INTEGER NOT NULL
             );
             INSERT OR IGNORE INTO authsudo_root_generations(root_ref, generation)
             SELECT root_ref, 1 FROM session_metadata
             WHERE archived_at IS NOT NULL AND is_subagent = 0 AND tool_session = 0
               AND substr(root_ref, instr(root_ref, '/') + 1) = id;
             CREATE TRIGGER IF NOT EXISTS authsudo_archive_root AFTER UPDATE OF archived_at ON session_metadata
             WHEN OLD.archived_at IS NULL AND NEW.archived_at IS NOT NULL
               AND NEW.is_subagent = 0 AND NEW.tool_session = 0
               AND substr(NEW.root_ref, instr(NEW.root_ref, '/') + 1) = NEW.id
             BEGIN
                INSERT INTO authsudo_root_generations(root_ref, generation) VALUES (NEW.root_ref, 1)
                ON CONFLICT(root_ref) DO UPDATE SET generation = generation + 1;
             END;",
        )?;
        Ok(())
    })
}

/// A root without its own session here lives on another host. Its generation advances when its last
/// active local session is archived or deleted, so an approval does not return with a later session.
/// The removal of a tool session does not count: it ends with its worker, not with the root.
fn migrate_foreign_root_generations(db: &Connection) -> Result<(), ControlDbError> {
    if schema_object_exists(db, "trigger", "authsudo_archive_foreign_root")? {
        return Ok(());
    }
    let advance_unless_active = |row: &str| {
        format!(
            "INSERT INTO authsudo_root_generations(root_ref, generation)
             SELECT {row}.root_ref, 1 WHERE NOT EXISTS (
                SELECT 1 FROM session_metadata WHERE root_ref = {row}.root_ref
                  AND (archived_at IS NULL OR id = substr(root_ref, instr(root_ref, '/') + 1)))
             ON CONFLICT(root_ref) DO UPDATE SET generation = generation + 1;"
        )
    };
    with_immediate_transaction(db, |db| {
        db.execute_batch(&format!(
            "INSERT OR IGNORE INTO authsudo_root_generations(root_ref, generation)
             SELECT root_ref, 1 FROM session_metadata WHERE root_ref IS NOT NULL
             GROUP BY root_ref HAVING COUNT(*) FILTER (WHERE archived_at IS NULL) = 0;
             CREATE TRIGGER IF NOT EXISTS authsudo_archive_foreign_root AFTER UPDATE OF archived_at ON session_metadata
             WHEN OLD.archived_at IS NULL AND NEW.archived_at IS NOT NULL
             BEGIN {} END;
             CREATE TRIGGER IF NOT EXISTS authsudo_delete_foreign_root AFTER DELETE ON session_metadata
             WHEN OLD.archived_at IS NULL AND OLD.tool_session = 0
               AND substr(OLD.root_ref, instr(OLD.root_ref, '/') + 1) != OLD.id
             BEGIN {} END;",
            advance_unless_active("NEW"),
            advance_unless_active("OLD"),
        ))?;
        Ok(())
    })
}

fn add_missing_coordination_columns(db: &Connection) -> Result<(), ControlDbError> {
    add_missing_runtime_mailbox_listener_columns(db)?;
    add_missing_architect_request_columns(db)?;
    add_missing_supervisor_request_columns(db)?;
    add_missing_shared_channel_origin_columns(db)?;
    add_missing_incoming_message_columns(db)?;
    apply_column_alterations(
        db,
        "scheduled_resumes",
        &[("reminder", "INTEGER NOT NULL DEFAULT 0")],
        &[],
    )
}

pub(crate) fn read_user_version(db: &Connection) -> Result<i64, ControlDbError> {
    Ok(db.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

fn assert_supported_control_db_schema_version(db: &Connection) -> Result<(), ControlDbError> {
    let schema_version = read_user_version(db)?;
    if schema_version > CONTROL_DB_SCHEMA_VERSION {
        return Err(ControlDbError::new(format!(
            "Unsupported control database schema version {schema_version}; this Pi runtime supports up to version {CONTROL_DB_SCHEMA_VERSION}"
        )));
    }
    Ok(())
}

fn table_exists(db: &Connection, name: &str) -> Result<bool, ControlDbError> {
    schema_object_exists(db, "table", name)
}

fn schema_object_exists(db: &Connection, kind: &str, name: &str) -> Result<bool, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = ? AND name = ?",
            params![kind, name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn table_columns(db: &Connection, name: &str) -> Result<HashSet<String>, ControlDbError> {
    let mut statement = db.prepare(&format!("PRAGMA table_info({name})"))?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    let mut columns = HashSet::new();
    for column in rows {
        columns.insert(column?);
    }
    Ok(columns)
}

fn pending_column_alterations(
    db: &Connection,
    table: &str,
    additions: &[(&str, &str)],
    removals: &[&str],
) -> Result<Vec<String>, ControlDbError> {
    let columns = table_columns(db, table)?;
    let add_statements = additions
        .iter()
        .copied()
        .filter(|(column, _)| !columns.contains(*column))
        .map(|(column, definition)| format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"));
    let drop_statements = removals
        .iter()
        .copied()
        .filter(|column| columns.contains(*column))
        .map(|column| format!("ALTER TABLE {table} DROP COLUMN {column}"));
    Ok(add_statements.chain(drop_statements).collect())
}

fn apply_column_alterations(
    db: &Connection,
    table: &str,
    additions: &[(&str, &str)],
    removals: &[&str],
) -> Result<(), ControlDbError> {
    if pending_column_alterations(db, table, additions, removals)?.is_empty() {
        return Ok(());
    }
    with_immediate_transaction(db, |db| {
        // Recheck after the writer lock: another process may have completed this migration while we waited.
        for statement in pending_column_alterations(db, table, additions, removals)? {
            db.execute_batch(&statement)?;
        }
        Ok(())
    })
}

fn migrate_legacy_multi_agent_counters(db: &Connection) -> Result<(), ControlDbError> {
    if table_exists(db, "multi_agent_counters")? {
        let mut statement = db.prepare(
            "SELECT session_path, next_agent_number, next_message_number, updated_at FROM multi_agent_counters",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (session_path, next_agent_number, next_message_number, updated_at) in rows {
            merge_legacy_multi_agent_counter(db, session_path, next_agent_number, next_message_number, updated_at)?;
        }
        db.execute_batch("DROP TABLE multi_agent_counters")?;
    }
    db.execute_batch("DROP TABLE IF EXISTS multi_agent_artifacts")?;
    Ok(())
}

fn merge_legacy_multi_agent_counter(
    db: &Connection,
    session_path: String,
    next_agent_number: i64,
    next_message_number: i64,
    updated_at: String,
) -> Result<(), ControlDbError> {
    let current: Option<(i64, i64, String)> = db
                .query_row(
                    "SELECT next_agent_number, next_message_number, updated_at FROM multi_agent_counters_v2 WHERE session_path = ?",
                    params![session_path],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
    let (current_agent, current_message, current_updated_at) = current
        .map_or((None, None, None), |(agent, message, updated_at)| {
            (Some(agent), Some(message), Some(updated_at))
        });
    db.execute(
        "INSERT INTO multi_agent_counters_v2 (session_path, next_agent_number, next_message_number, updated_at)
			 VALUES (?, ?, ?, ?)
			 ON CONFLICT(session_path) DO UPDATE SET
			 next_agent_number = excluded.next_agent_number,
			 next_message_number = excluded.next_message_number,
			 updated_at = excluded.updated_at",
        params![
            session_path,
            current_agent.unwrap_or(1).max(next_agent_number),
            current_message.unwrap_or(1).max(next_message_number),
            current_updated_at
                .filter(|current_updated_at| current_updated_at > &updated_at)
                .unwrap_or(updated_at)
        ],
    )?;
    Ok(())
}

fn add_missing_architect_request_columns(db: &Connection) -> Result<(), ControlDbError> {
    apply_column_alterations(
        db,
        "architect_requests",
        &[("project_cwd", "TEXT"), ("claimed_at", "TEXT"), ("claim_token", "TEXT")],
        &[],
    )
}

fn add_missing_runtime_mailbox_listener_columns(db: &Connection) -> Result<(), ControlDbError> {
    apply_column_alterations(
        db,
        "runtime_mailbox_listeners",
        &[
            ("runtime_instance_id", "TEXT"),
            ("session_path", "TEXT"),
            ("session_path_asserted_at", "TEXT"),
            ("question_relay_instance_id", "TEXT"),
        ],
        &[],
    )
}

fn add_missing_session_metadata_columns(db: &Connection) -> Result<(), ControlDbError> {
    apply_column_alterations(
        db,
        "session_metadata",
        &[
            ("name", "TEXT"),
            ("name_revision", "INTEGER NOT NULL DEFAULT 0"),
            ("parent_session_path", "TEXT"),
            ("root_ref", "TEXT"),
            ("server_managed", "INTEGER NOT NULL DEFAULT 0"),
            ("tool_session", "INTEGER NOT NULL DEFAULT 0"),
            ("tool_caller", "TEXT"),
            ("archived_at", "TEXT"),
            ("goal_json", "TEXT"),
            ("is_subagent", "INTEGER NOT NULL DEFAULT 0"),
            ("subagent_name", "TEXT"),
            ("model_provider", "TEXT"),
            ("model_id", "TEXT"),
            ("thinking_level", "TEXT"),
        ],
        &["all_messages_text"],
    )
}

fn add_missing_supervisor_request_columns(db: &Connection) -> Result<(), ControlDbError> {
    apply_column_alterations(
        db,
        "supervisor_requests",
        &[("reply_to_json", "TEXT"), ("question_prediction_json", "TEXT")],
        &[],
    )
}

fn add_missing_shared_channel_origin_columns(db: &Connection) -> Result<(), ControlDbError> {
    apply_column_alterations(
        db,
        "shared_channel_messages",
        &[("origin_host", "TEXT"), ("origin_id", "INTEGER")],
        &[],
    )?;
    db.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS shared_channel_origin_idx ON shared_channel_messages(origin_host, origin_id) WHERE origin_host IS NOT NULL")?;
    Ok(())
}

fn add_missing_incoming_message_columns(db: &Connection) -> Result<(), ControlDbError> {
    apply_column_alterations(db, "incoming_messages", &[("target_session_id", "TEXT")], &[])
}
