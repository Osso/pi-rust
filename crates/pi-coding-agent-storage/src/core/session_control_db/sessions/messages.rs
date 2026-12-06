//! The last control message and prompt history, including legacy migration.

use super::*;

/// `writeLastMessage`.
pub fn write_last_message(
    control_db_path: impl Into<JsString>,
    role: &str,
    content: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    let content = encode_node_utf8(&content.into());
    with_control_db(&control_db_path.into(), |db| {
        db.execute(
            "
			INSERT INTO last_message (id, role, content, updated_at)
			VALUES (1, ?, ?, ?)
			ON CONFLICT(id) DO UPDATE SET
				role = excluded.role,
				content = excluded.content,
				updated_at = excluded.updated_at
			",
            params![role, content, crate::utils::iso_time::now_iso_string()],
        )?;
        Ok(())
    })
}

/// `readLastMessage`.
pub fn read_last_message(control_db_path: impl Into<JsString>) -> Result<Option<LastControlMessage>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        let row: Option<(String, String, String)> = db
            .query_row(
                "
				SELECT role, content, updated_at
				FROM last_message
				WHERE id = 1
				",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((role, content, updated_at)) = row else {
            return Ok(None);
        };
        if role != "assistant" {
            return Ok(None);
        }
        Ok(Some(LastControlMessage {
            role,
            content,
            updated_at,
        }))
    })
}

/// `recordPromptHistoryEntry`.
pub fn record_prompt_history_entry(
    control_db_path: impl Into<JsString>,
    content: impl Into<JsString>,
) -> Result<(), ControlDbError> {
    let content = content.into();
    with_control_db(&control_db_path.into(), |db| insert_prompt_history_entry(db, &content))
}

/// `readPromptHistory`.
pub fn read_prompt_history(control_db_path: impl Into<JsString>, limit: i64) -> Result<Vec<JsString>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| read_prompt_history_rows(db, limit))
}

/// `readOrMigratePromptHistory`.
pub fn read_or_migrate_prompt_history(
    control_db_path: impl Into<JsString>,
    legacy_entries: &[JsString],
    limit: i64,
) -> Result<Vec<JsString>, ControlDbError> {
    with_control_db(&control_db_path.into(), |db| {
        let existing_entries = read_prompt_history_rows(db, limit)?;
        if !existing_entries.is_empty() {
            return Ok(existing_entries);
        }
        if legacy_entries.is_empty() {
            return Ok(Vec::new());
        }
        let prepared_rows = prepare_prompt_history_migration_rows(legacy_entries);
        let legacy_end = pi_js_compat::number::js_slice_index(limit as f64, legacy_entries.len());
        if prepared_rows.is_empty() {
            return Ok(legacy_entries[..legacy_end].to_vec());
        }
        let inserted = insert_prompt_history_migration_rows(db, &prepared_rows)?;
        if inserted == prepared_rows.len() as i64 {
            return read_prompt_history_rows(db, limit);
        }
        if inserted == 0 {
            return read_prompt_history_rows(db, limit);
        }
        Err(ControlDbError::new(format!(
            "Prompt history migration inserted {inserted} of {} prepared rows",
            prepared_rows.len()
        )))
    })
}

fn prepare_prompt_history_migration_rows(legacy_entries: &[JsString]) -> Vec<(JsString, String)> {
    let created_at = crate::utils::iso_time::now_iso_string();
    let mut rows = Vec::new();
    let mut previous_content: Option<JsString> = None;
    for content in legacy_entries.iter().rev() {
        let content = content.trim();
        if content.is_empty() || previous_content.as_ref() == Some(&content) {
            continue;
        }
        rows.push((content.clone(), created_at.clone()));
        previous_content = Some(content);
    }
    rows
}

fn insert_prompt_history_migration_rows(db: &Connection, rows: &[(JsString, String)]) -> Result<i64, ControlDbError> {
    let value = JsValue::Array(
        rows.iter()
            .map(|(content, created_at)| {
                pi_js_compat::js_json!({ "content": content.clone(), "createdAt": created_at.as_str() })
            })
            .collect(),
    );
    let inserted = db.execute(
        "INSERT INTO prompt_history (content, created_at)
			 SELECT json_extract(value, '$.content'), json_extract(value, '$.createdAt')
			 FROM json_each(?)
			 WHERE NOT EXISTS (SELECT 1 FROM prompt_history)
			 ORDER BY CAST(key AS INTEGER)",
        params![js_json::stringify_lossless(&value)],
    )?;
    Ok(inserted as i64)
}

fn read_prompt_history_rows(db: &Connection, limit: i64) -> Result<Vec<JsString>, ControlDbError> {
    let mut statement = db.prepare(
        "
			SELECT content
			FROM prompt_history
			ORDER BY id DESC
			LIMIT ?
			",
    )?;
    let rows = statement
        .query_map(params![limit], |row| row.get::<_, JsString>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn insert_prompt_history_entry(db: &Connection, content: &JsString) -> Result<(), ControlDbError> {
    let trimmed_content = content.trim();
    if trimmed_content.is_empty() {
        return Ok(());
    }
    if read_latest_prompt_history_entry(db)?.is_some_and(|latest| trimmed_content == latest) {
        return Ok(());
    }
    db.execute(
        "
		INSERT INTO prompt_history (content, created_at)
		VALUES (?, ?)
		",
        params![
            encode_node_utf8(&trimmed_content),
            crate::utils::iso_time::now_iso_string()
        ],
    )?;
    Ok(())
}

fn read_latest_prompt_history_entry(db: &Connection) -> Result<Option<JsString>, ControlDbError> {
    Ok(db
        .query_row(
            "
			SELECT content
			FROM prompt_history
			ORDER BY id DESC
			LIMIT 1
			",
            [],
            |row| row.get::<_, JsString>(0),
        )
        .optional()?)
}
