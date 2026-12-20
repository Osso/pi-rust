//! Durable self-resume schedules and their atomic conversion into runtime mailbox text.

use super::mailbox::{
    has_deliverable_runtime_mailbox_message, notify_runtime_mailbox_listener,
    persist_runtime_mailbox_message_in_transaction, read_pending_relay_text_for_recipient,
};
use super::{
    ControlDbError, EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
    RuntimeMailboxStoreRef, with_control_db, with_immediate_transaction,
};
use pi_ai::utils::random_uuid::random_uuid;
use pi_js_compat::date::js_now_millis;
use pi_js_compat::js_json::{self, JsString, JsValue, encode_node_utf8};
use rusqlite::{Connection, Row, params};

pub(super) const SCHEDULED_RESUMES_SCHEMA_SQL: &str = "
    CREATE TABLE IF NOT EXISTS scheduled_resumes (
        session_id TEXT PRIMARY KEY NOT NULL,
        session_path TEXT NOT NULL,
        due_ms INTEGER NOT NULL,
        prompt_json TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS scheduled_resumes_path_idx ON scheduled_resumes(session_path);";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScheduledResume {
    pub session_id: JsString,
    pub session_path: JsString,
    pub due_ms: i64,
    pub prompt: JsString,
}

/// Replace any schedule for this session.
pub fn schedule_resume(db: &JsString, row: &ScheduledResume) -> Result<(), ControlDbError> {
    if row.prompt.trim().is_empty() {
        return Err(ControlDbError::new("Scheduled resume prompt must not be blank"));
    }
    with_control_db(db, |db| {
        db.execute(
            "INSERT INTO scheduled_resumes (session_id, session_path, due_ms, prompt_json) VALUES (?, ?, ?, ?)
             ON CONFLICT(session_id) DO UPDATE SET
                 session_path = excluded.session_path, due_ms = excluded.due_ms, prompt_json = excluded.prompt_json",
            params![row.session_id, row.session_path, row.due_ms, encode_prompt(&row.prompt)],
        )?;
        Ok(())
    })
}

pub fn list_scheduled_resumes(db: &JsString) -> Result<Vec<ScheduledResume>, ControlDbError> {
    with_control_db(db, |db| {
        let mut statement = db.prepare(
            "SELECT session_id, session_path, due_ms, prompt_json FROM scheduled_resumes ORDER BY due_ms, session_id",
        )?;
        let mut rows = statement.query([])?;
        let mut schedules = Vec::new();
        while let Some(row) = rows.next()? {
            schedules.push(decode_schedule(row)?);
        }
        Ok(schedules)
    })
}

fn encode_prompt(prompt: &JsString) -> String {
    js_json::stringify_lossless(&JsValue::String(prompt.clone()))
}

fn decode_schedule(row: &Row<'_>) -> Result<ScheduledResume, ControlDbError> {
    let session_id: JsString = row.get(0)?;
    let stored_prompt: String = row.get(3)?;
    let invalid_prompt = || {
        ControlDbError::new(pi_js_compat::js_format!(
            "Invalid scheduled resume prompt for {}",
            session_id
        ))
    };
    let prompt = js_json::parse_lossless(stored_prompt)
        .map_err(|_| invalid_prompt())?
        .into_js_string()
        .ok_or_else(invalid_prompt)?;
    Ok(ScheduledResume {
        session_id,
        session_path: row.get(1)?,
        due_ms: row.get(2)?,
        prompt,
    })
}

pub fn cancel_scheduled_resume(db: &JsString, id: &JsString) -> Result<(), ControlDbError> {
    with_control_db(db, |db| {
        cancel_scheduled_resume_rows(db, None, Some(&encode_node_utf8(id)))
    })
}

pub(super) fn cancel_scheduled_resume_rows(
    db: &Connection,
    path: Option<&str>,
    id: Option<&str>,
) -> Result<(), ControlDbError> {
    db.execute(
        "DELETE FROM scheduled_resumes WHERE session_path = ? OR session_id = ?",
        params![path, id],
    )?;
    Ok(())
}

/// Consume a matching due schedule. Return true only if new mail was committed.
/// Earlier pending mail that the recipient can receive consumes the schedule without adding mail.
pub fn dispatch_scheduled_resume(db: &JsString, row: &ScheduledResume, project: bool) -> Result<bool, ControlDbError> {
    let dispatch = with_control_db(db, |db| {
        with_immediate_transaction(db, |db| {
            if !take_due_schedule(db, row)? {
                return Ok(None);
            }
            let recipient = RuntimeMailboxAddress {
                session_id: row.session_id.clone(),
                agent_id: None,
            };
            if has_earlier_mail(db, &recipient, project)? {
                return Ok(None);
            }
            let input = build_self_mail(recipient, &row.prompt)?;
            Ok(Some(persist_runtime_mailbox_message_in_transaction(db, &input)?))
        })
    })?;
    if let Some(dispatch) = dispatch {
        notify_runtime_mailbox_listener(dispatch.listener.as_ref());
        return Ok(true);
    }
    Ok(false)
}

fn take_due_schedule(db: &Connection, row: &ScheduledResume) -> Result<bool, ControlDbError> {
    let now = js_now_millis() as i64;
    Ok(db.execute(
        "DELETE FROM scheduled_resumes
         WHERE session_id = ? AND session_path = ? AND due_ms = ? AND prompt_json = ? AND due_ms <= ?",
        params![
            row.session_id,
            row.session_path,
            row.due_ms,
            encode_prompt(&row.prompt),
            now
        ],
    )? == 1)
}

fn has_earlier_mail(db: &Connection, recipient: &RuntimeMailboxAddress, project: bool) -> Result<bool, ControlDbError> {
    if project {
        return Ok(!read_pending_relay_text_for_recipient(db, recipient)?.is_empty());
    }
    has_deliverable_runtime_mailbox_message(db, recipient)
}

fn build_self_mail(
    recipient: RuntimeMailboxAddress,
    prompt: &JsString,
) -> Result<EnqueueStoredRuntimeMailboxMessageInput, ControlDbError> {
    let id: JsString = random_uuid()?.into();
    let message = pi_js_compat::js_json!({
        "id": id.clone(), "kind": "message", "status": "pending",
        "fromAgentId": "main", "toAgentId": "main", "body": prompt,
    });
    Ok(EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: None,
        sender: recipient.clone(),
        recipient,
        kind: RuntimeMailboxMessageKind::Message,
        store_ref: RuntimeMailboxStoreRef {
            session_path: "project-mail:scheduled".into(),
            message_id: id,
        },
        message,
        updated_at: None,
    })
}
