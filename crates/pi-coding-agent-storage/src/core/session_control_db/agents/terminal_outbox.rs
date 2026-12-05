use super::*;

pub(super) struct ClaimedTerminalOutboxRow {
    agent_id: JsString,
    attempt_count: i64,
    event_kind: String,
    session_path: JsString,
    terminal_revision: i64,
}

/// `claimMultiAgentTerminalOutbox`.
pub fn claim_multi_agent_terminal_outbox(
    control_db_path: impl Into<JsString>,
    claim_id: &JsString,
    now_iso: &str,
    options: &ClaimMultiAgentTerminalOutboxOptions,
) -> Result<Option<MultiAgentTerminalOutboxRecord>, ControlDbError> {
    let control_db_path = control_db_path.into();
    let max_attempts = options.max_attempts.unwrap_or(5);
    with_control_db(&control_db_path, |db| {
        if !has_eligible_terminal_outbox_work(db, max_attempts, options)? {
            return Ok(None);
        }
        let session_filter = options.session_path.as_ref().map(encode_node_utf8);
        let row = with_immediate_transaction(db, |db| {
            if let Some(stale_claim_before) = &options.stale_claim_before {
                recover_stale_terminal_outbox_claims(
                    db,
                    max_attempts,
                    now_iso,
                    session_filter.as_deref(),
                    stale_claim_before,
                )?;
            }
            claim_next_terminal_outbox_row(db, claim_id, now_iso, max_attempts, session_filter.as_deref())
        })?;
        Ok(row.map(|row| MultiAgentTerminalOutboxRecord {
            agent_id: row.agent_id,
            attempt_count: row.attempt_count,
            claim_id: Some(claim_id.to_owned()),
            event_kind: row.event_kind,
            session_path: row.session_path,
            status: TerminalOutboxStatus::Claimed,
            terminal_revision: row.terminal_revision,
        }))
    })
}

pub(super) fn has_eligible_terminal_outbox_work(
    db: &Connection,
    max_attempts: i64,
    options: &ClaimMultiAgentTerminalOutboxOptions,
) -> Result<bool, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT 1 FROM multi_agent_terminal_outbox
				 WHERE (? IS NULL OR session_path = ?)
				 AND (
					(status = 'pending' AND attempt_count < ?)
					OR (? IS NOT NULL AND status = 'claimed' AND claimed_at < ?)
				 )
				 LIMIT 1",
            params![
                options.session_path,
                options.session_path,
                max_attempts,
                options.stale_claim_before,
                options.stale_claim_before
            ],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub(super) fn recover_stale_terminal_outbox_claims(
    db: &Connection,
    max_attempts: i64,
    now_iso: &str,
    session_path: Option<&str>,
    stale_claim_before: &str,
) -> Result<(), ControlDbError> {
    db.execute(
        "UPDATE multi_agent_terminal_outbox
		 SET status = CASE WHEN attempt_count >= ? THEN 'poisoned' ELSE 'pending' END,
		 claim_id = NULL, claimed_at = NULL, last_error = 'claim lease expired', updated_at = ?
		 WHERE status = 'claimed' AND claimed_at < ? AND (? IS NULL OR session_path = ?)",
        params![max_attempts, now_iso, stale_claim_before, session_path, session_path],
    )?;
    Ok(())
}

pub(super) fn claim_next_terminal_outbox_row(
    db: &Connection,
    claim_id: &JsString,
    now_iso: &str,
    max_attempts: i64,
    session_path: Option<&str>,
) -> Result<Option<ClaimedTerminalOutboxRow>, ControlDbError> {
    Ok(db
        .query_row(
            "UPDATE multi_agent_terminal_outbox
			 SET status = 'claimed', claim_id = ?, claimed_at = ?,
			 attempt_count = attempt_count + 1, updated_at = ?
			 WHERE rowid = (
				SELECT rowid FROM multi_agent_terminal_outbox
				WHERE status = 'pending' AND attempt_count < ? AND (? IS NULL OR session_path = ?)
				ORDER BY updated_at LIMIT 1
			 )
			 AND status = 'pending'
			 RETURNING session_path, agent_id, terminal_revision, event_kind, attempt_count",
            params![claim_id, now_iso, now_iso, max_attempts, session_path, session_path],
            |row| {
                Ok(ClaimedTerminalOutboxRow {
                    session_path: row.get(0)?,
                    agent_id: row.get(1)?,
                    terminal_revision: row.get(2)?,
                    event_kind: row.get(3)?,
                    attempt_count: row.get(4)?,
                })
            },
        )
        .optional()?)
}

/// `failMultiAgentTerminalOutbox`.
pub fn fail_multi_agent_terminal_outbox(
    control_db_path: impl Into<JsString>,
    record: &MultiAgentTerminalOutboxRecord,
    error: &JsString,
    now_iso: &str,
    max_attempts: i64,
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    let status = if record.attempt_count >= max_attempts {
        TerminalOutboxStatus::Poisoned
    } else {
        TerminalOutboxStatus::Pending
    };
    update_claimed_terminal_outbox(&control_db_path, record, status, now_iso, Some(error))
}

/// `deliverMultiAgentTerminalOutbox`.
pub fn deliver_multi_agent_terminal_outbox(
    control_db_path: impl Into<JsString>,
    record: &MultiAgentTerminalOutboxRecord,
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        Ok(db.execute("DELETE FROM multi_agent_terminal_outbox WHERE session_path = ? AND agent_id = ? AND terminal_revision = ? AND event_kind = ? AND status = 'claimed' AND claim_id = ?",params![record.session_path,record.agent_id,record.terminal_revision,record.event_kind,record.claim_id])?==1)
    })
}

pub(super) fn update_claimed_terminal_outbox(
    control_db_path: &JsString,
    record: &MultiAgentTerminalOutboxRecord,
    status: TerminalOutboxStatus,
    now_iso: &str,
    error: Option<&JsString>,
) -> Result<bool, ControlDbError> {
    with_control_db(control_db_path, |db| {
        Ok(db.execute(
            "UPDATE multi_agent_terminal_outbox SET status = ?, claim_id = NULL, claimed_at = NULL, last_error = ?, updated_at = ? WHERE session_path = ? AND agent_id = ? AND terminal_revision = ? AND event_kind = ? AND status = 'claimed' AND claim_id = ?",
            params![
                status.as_str(),
                error,
                now_iso,
                record.session_path,
                record.agent_id,
                record.terminal_revision,
                record.event_kind,
                record.claim_id
            ],
        )? == 1)
    })
}

/// `cleanupMultiAgentTerminalOutbox`.
pub fn cleanup_multi_agent_terminal_outbox(
    control_db_path: impl Into<JsString>,
    older_than: &str,
) -> Result<i64, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        Ok(db.execute(
            "DELETE FROM multi_agent_terminal_outbox
					 WHERE status = 'poisoned' AND updated_at < ?",
            params![older_than],
        )? as i64)
    })
}

// ---------------------------------------------------------------------------
// Steering
// ---------------------------------------------------------------------------
