//! Incoming control messages (`incoming_messages` table).

use pi_js_compat::js_json::JsString;
use rusqlite::{OptionalExtension, params};

use super::{ControlDbError, IncomingControlMessage, with_control_db, with_immediate_transaction};

/// `claimCodexRestrictionRecovery`.
pub fn claim_codex_restriction_recovery(
    control_db_path: impl Into<JsString>,
    user_request_id: &JsString,
) -> Result<bool, ControlDbError> {
    let control_db_path = control_db_path.into();
    if user_request_id.trim().is_empty() {
        return Err(ControlDbError::new(
            "Codex restriction recovery request ID must not be empty",
        ));
    }
    with_control_db(&control_db_path, |db| {
        Ok(db.execute("INSERT INTO codex_restriction_recovery_claims(user_request_id,claimed_at) VALUES(?,?) ON CONFLICT(user_request_id) DO NOTHING",params![user_request_id,crate::utils::iso_time::now_iso_string()])?==1)
    })
}

/// `enqueueIncomingMessage`.
pub fn enqueue_incoming_message(
    control_db_path: impl Into<JsString>,
    content: impl Into<JsString>,
    target_session_id: Option<&JsString>,
) -> Result<i64, ControlDbError> {
    let control_db_path = control_db_path.into();
    let content = content.into();
    with_control_db(&control_db_path, |db| {
        db.execute(
            "
				INSERT INTO incoming_messages (content, status, created_at, target_session_id)
				VALUES (?, 'pending', ?, ?)
				",
            params![content, crate::utils::iso_time::now_iso_string(), target_session_id],
        )?;
        Ok(db.last_insert_rowid())
    })
}

/// `claimLatestIncomingMessage`.
pub fn claim_latest_incoming_message(
    control_db_path: impl Into<JsString>,
    session_id: &JsString,
) -> Result<Option<IncomingControlMessage>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        if read_latest_pending_incoming_message(db, session_id)?.is_none() {
            return Ok(None);
        }
        let now_iso = crate::utils::iso_time::now_iso_string();
        with_immediate_transaction(db, |db| {
            claim_latest_incoming_message_in_transaction(db, session_id, &now_iso)
        })
    })
}

fn claim_latest_incoming_message_in_transaction(
    db: &rusqlite::Connection,
    session_id: &JsString,
    now: &str,
) -> Result<Option<IncomingControlMessage>, ControlDbError> {
    let Some(row) = read_latest_pending_incoming_message(db, session_id)? else {
        return Ok(None);
    };
    db.execute(
        "
		UPDATE incoming_messages
		SET status = 'superseded', completed_at = ?
		WHERE status = 'pending' AND id <> ? AND (target_session_id = ? OR target_session_id IS NULL)
		",
        params![now, row.id, session_id],
    )?;
    db.execute(
        "
		UPDATE incoming_messages
		SET status = 'claimed', claimed_at = ?
		WHERE id = ?
		",
        params![now, row.id],
    )?;
    Ok(Some(row))
}

fn read_latest_pending_incoming_message(
    db: &rusqlite::Connection,
    session_id: &JsString,
) -> Result<Option<IncomingControlMessage>, ControlDbError> {
    Ok(db
        .query_row(
            "
			SELECT id, content
			FROM incoming_messages
			WHERE status = 'pending' AND (target_session_id = ? OR target_session_id IS NULL)
			ORDER BY id DESC
			LIMIT 1
			",
            params![session_id],
            |row| {
                Ok(IncomingControlMessage {
                    id: row.get(0)?,
                    content: row.get(1)?,
                })
            },
        )
        .optional()?)
}

/// `completeIncomingMessage`.
pub fn complete_incoming_message(control_db_path: impl Into<JsString>, id: i64) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        db.execute(
            "
			UPDATE incoming_messages
			SET status = 'completed', completed_at = ?
			WHERE id = ?
			",
            params![crate::utils::iso_time::now_iso_string(), id],
        )?;
        Ok(())
    })
}

/// `failIncomingMessage`.
pub fn fail_incoming_message(
    control_db_path: impl Into<JsString>,
    id: i64,
    error_message: &JsString,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        db.execute(
            "
			UPDATE incoming_messages
			SET status = 'failed', error = ?, completed_at = ?
			WHERE id = ?
			",
            params![error_message, crate::utils::iso_time::now_iso_string(), id],
        )?;
        Ok(())
    })
}

/// `readIncomingMessageStatus`.
pub fn read_incoming_message_status(
    control_db_path: impl Into<JsString>,
    id: i64,
) -> Result<Option<String>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        Ok(db
            .query_row(
                "
				SELECT status
				FROM incoming_messages
				WHERE id = ?
				",
                params![id],
                |row| row.get::<_, String>(0),
            )
            .optional()?)
    })
}

#[cfg(test)]
mod lossless_gap_tests {
    use super::*;

    #[test]
    fn incoming_control_message_preserves_units_until_sqlite_and_across_transitions() {
        use pi_js_compat::js_json;
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("control.sqlite");
        let db_path = JsString::from(db.to_str().unwrap());
        let units = [0x61, 0xd800, 0x62, 0xdfff, 0xd83d, 0xde80, 0];
        let content = JsString::from_utf16(units.to_vec());
        let message: IncomingControlMessage =
            serde_json::from_str(r#"{"id":1,"content":"a\ud800b\udfff🚀\u0000"}"#).unwrap();
        assert_eq!(message.content.units(), units);
        assert_eq!(
            js_json::to_value(&message).unwrap()["content"].as_string(),
            Some(&content)
        );
        let first = enqueue_incoming_message(&db_path, &message.content, None).unwrap();
        let claimed = claim_latest_incoming_message(&db_path, &"session".into())
            .unwrap()
            .unwrap();
        assert_eq!(claimed.id, first);
        assert_eq!(claimed.content, "a�b�🚀\0");
        complete_incoming_message(&db_path, first).unwrap();
        assert_eq!(
            read_incoming_message_status(&db_path, first).unwrap().as_deref(),
            Some("completed")
        );
        let second = enqueue_incoming_message(&db_path, &message.content, None).unwrap();
        let error = JsString::from_utf16(vec![0x65, 0xd801]);
        fail_incoming_message(&db_path, second, &error).unwrap();
        assert_eq!(
            read_incoming_message_status(&db_path, second).unwrap().as_deref(),
            Some("failed")
        );
        let connection = rusqlite::Connection::open(&db).unwrap();
        let rows: Vec<(String, Option<String>)> = connection
            .prepare("SELECT content,error FROM incoming_messages ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            [
                ("a�b�🚀\0".to_owned(), None),
                ("a�b�🚀\0".to_owned(), Some("e�".to_owned()))
            ]
        );
        assert_eq!(message.content.units(), units);
        assert_eq!(error.units(), [0x65, 0xd801]);
    }
}
