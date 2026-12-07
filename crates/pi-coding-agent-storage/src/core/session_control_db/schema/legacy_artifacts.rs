//! Per-table legacy payload rewrite and the triggers and stripping for retired artifact fields.

use super::*;

pub(super) fn migrate_legacy_multi_agent_payload_table(
    db: &Connection,
    table: &str,
    id_column: &str,
    now: &str,
) -> Result<(), ControlDbError> {
    let mut statement = db.prepare(&format!("SELECT session_path, {id_column}, data FROM {table}"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut update = db.prepare(&format!(
        "UPDATE {table} SET data = ?, updated_at = ? WHERE session_path = ? AND {id_column} = ?"
    ))?;
    for (session_path, id, data) in rows {
        let Ok(parsed) = js_json::parse_lossless(&data) else {
            // Leave malformed payloads for the normal restore validator to report with row context.
            continue;
        };
        let (migrated, changed) = strip_legacy_artifact_fields(&parsed);
        if !changed {
            continue;
        }
        update.execute(params![js_json::stringify_lossless(&migrated), now, session_path, id])?;
    }
    Ok(())
}

pub(super) fn create_legacy_artifact_field_triggers(db: &Connection) -> Result<(), ControlDbError> {
    for table in ["multi_agent_agents", "multi_agent_mailbox_messages"] {
        db.execute_batch(&format!(
            "
			CREATE TRIGGER IF NOT EXISTS {table}_reject_legacy_artifact_fields_insert
			BEFORE INSERT ON {table}
			FOR EACH ROW
			WHEN json_valid(NEW.data)
				AND EXISTS (
					SELECT 1 FROM json_tree(NEW.data)
					WHERE key IN ('artifactIds', 'artifactRefs')
				)
			BEGIN
				SELECT RAISE(ABORT, 'Legacy artifact fields are not supported');
			END;

			CREATE TRIGGER IF NOT EXISTS {table}_reject_legacy_artifact_fields_update
			BEFORE UPDATE OF data ON {table}
			FOR EACH ROW
			WHEN json_valid(NEW.data)
				AND EXISTS (
					SELECT 1 FROM json_tree(NEW.data)
					WHERE key IN ('artifactIds', 'artifactRefs')
				)
			BEGIN
				SELECT RAISE(ABORT, 'Legacy artifact fields are not supported');
			END;
		"
        ))?;
    }
    Ok(())
}

fn strip_legacy_artifact_fields(value: &js_json::JsValue) -> (js_json::JsValue, bool) {
    use js_json::{JsObject, JsString, JsValue};
    match value {
        JsValue::Array(items) => {
            let mut changed = false;
            let migrated = items
                .iter()
                .map(|item| {
                    let (value, item_changed) = strip_legacy_artifact_fields(item);
                    changed |= item_changed;
                    value
                })
                .collect();
            if changed {
                (JsValue::Array(migrated), true)
            } else {
                (value.clone(), false)
            }
        }
        JsValue::Object(object) => {
            let mut changed = false;
            let mut migrated = JsObject::new();
            for (key, nested) in object {
                if key == &JsString::from("artifactIds") || key == &JsString::from("artifactRefs") {
                    changed = true;
                    continue;
                }
                let (value, nested_changed) = strip_legacy_artifact_fields(nested);
                changed |= nested_changed;
                migrated.insert(key.clone(), value);
            }
            if changed {
                (JsValue::Object(migrated), true)
            } else {
                (value.clone(), false)
            }
        }
        _ => (value.clone(), false),
    }
}
