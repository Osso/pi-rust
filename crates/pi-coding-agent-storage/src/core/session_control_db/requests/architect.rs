//! The architect request queue: post, list, claim, renew and complete.

use super::*;

type ArchitectRequestRow = (
    i64,
    JsString,
    Option<JsString>,
    JsString,
    String,
    String,
    Option<String>,
    Option<JsString>,
    Option<String>,
);

fn architect_request_from_row(row: ArchitectRequestRow) -> ArchitectRequest {
    ArchitectRequest {
        id: row.0,
        sender_session_id: row.1,
        project_cwd: row.2,
        body: row.3,
        status: parse_architect_status(&row.4),
        created_at: row.5,
        claimed_at: row.6,
        claim_token: row.7,
        completed_at: row.8,
    }
}

fn parse_architect_status(value: &str) -> ArchitectRequestStatus {
    match value {
        "pending" => ArchitectRequestStatus::Pending,
        "claimed" => ArchitectRequestStatus::Claimed,
        _ => ArchitectRequestStatus::Completed,
    }
}

const ARCHITECT_REQUEST_COLUMNS: &str =
    "id, sender_session_id, project_cwd, body, status, created_at, claimed_at, claim_token, completed_at";

/// `postArchitectRequest`.
pub fn post_architect_request(
    control_db_path: impl Into<JsString>,
    input: &PostArchitectRequestInput,
) -> Result<i64, ControlDbError> {
    let control_db_path = control_db_path.into();
    let body = input.body.trim();
    if body.is_empty() {
        return Err(ControlDbError::new("Architect request body must be non-empty"));
    }
    with_control_db(&control_db_path, |db| {
        let now = crate::utils::iso_time::now_iso_string();
        db.execute(
            "
				INSERT INTO architect_requests (sender_session_id, project_cwd, body, status, created_at)
				VALUES (?, ?, ?, 'pending', ?)
				",
            params![input.sender_session_id, input.project_cwd, body, now],
        )?;
        Ok(db.last_insert_rowid())
    })
}

/// `listPendingArchitectRequests`.
pub fn list_pending_architect_requests(
    control_db_path: impl Into<JsString>,
    limit: i64,
) -> Result<Vec<ArchitectRequest>, ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        let mut statement = db.prepare(&format!(
            "SELECT {ARCHITECT_REQUEST_COLUMNS}
					 FROM architect_requests
					 WHERE status = 'pending'
					 ORDER BY id ASC
					 LIMIT ?"
        ))?;
        let rows = statement
            .query_map(params![limit.max(1)], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(architect_request_from_row).collect())
    })
}

/// `claimPendingArchitectRequests`.
pub fn claim_pending_architect_requests(
    control_db_path: impl Into<JsString>,
    claim_token: &JsString,
    limit: i64,
) -> Result<Vec<ArchitectRequest>, ControlDbError> {
    let control_db_path = control_db_path.into();
    let now_iso = crate::utils::iso_time::now_iso_string();
    let claim_limit = limit.max(1);
    with_control_db(&control_db_path, |db| {
        if !has_architect_claim_work(db, &now_iso)? {
            return Ok(Vec::new());
        }
        let rows = with_immediate_transaction(db, |db| {
            claim_pending_architect_requests_in_transaction(db, claim_token, &now_iso, claim_limit)
        })?;
        Ok(rows
            .into_iter()
            .map(|mut row| {
                row.4 = "claimed".to_owned();
                row.6 = Some(now_iso.clone());
                row.7 = Some(claim_token.clone());
                architect_request_from_row(row)
            })
            .collect())
    })
}

fn claim_pending_architect_requests_in_transaction(
    db: &Connection,
    claim_token: &JsString,
    now_iso: &str,
    claim_limit: i64,
) -> Result<Vec<ArchitectRequestRow>, ControlDbError> {
    db.execute(
        "UPDATE architect_requests
		 SET status = 'pending', claimed_at = NULL, claim_token = NULL
		 WHERE status = 'claimed' AND julianday(claimed_at) < julianday(?, '-2 minutes')",
        params![now_iso],
    )?;
    let mut statement = db.prepare(&format!(
        "SELECT {ARCHITECT_REQUEST_COLUMNS}
			 FROM architect_requests
			 WHERE status = 'pending'
			 ORDER BY id ASC
			 LIMIT ?"
    ))?;
    let rows = statement
        .query_map(params![claim_limit], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for row in &rows {
        db.execute(
            "UPDATE architect_requests
		 SET status = 'claimed', claimed_at = ?, claim_token = ?
		 WHERE id = ? AND status = 'pending'",
            params![now_iso, claim_token, row.0],
        )?;
    }
    Ok(rows)
}

fn has_architect_claim_work(db: &Connection, now_iso: &str) -> Result<bool, ControlDbError> {
    Ok(db
        .query_row(
            "SELECT 1 FROM architect_requests
				 WHERE status = 'pending'
				 OR (status = 'claimed' AND julianday(claimed_at) < julianday(?, '-2 minutes'))
				 LIMIT 1",
            params![now_iso],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// `renewArchitectRequestClaims`.
pub fn renew_architect_request_claims(
    control_db_path: impl Into<JsString>,
    request_ids: &[i64],
    claim_token: &JsString,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    let unique_request_ids: Vec<i64> = {
        let mut seen = std::collections::HashSet::new();
        request_ids.iter().copied().filter(|id| seen.insert(*id)).collect()
    };
    if unique_request_ids.is_empty() {
        return Ok(());
    }
    let request_ids_json = js_json::stringify_lossless(&Value::Array(
        unique_request_ids.iter().map(|id| Value::Number(*id as f64)).collect(),
    ));
    let now = crate::utils::iso_time::now_iso_string();
    with_control_db(&control_db_path, |db| {
        with_immediate_transaction(db, |db| {
            db.execute(
                "UPDATE architect_requests
				 SET claimed_at = ?
				 WHERE id IN (SELECT CAST(value AS INTEGER) FROM json_each(?))
				 AND status = 'claimed' AND claim_token = ?",
                params![now, request_ids_json, claim_token],
            )?;
            let lost: Option<i64> = db
                .query_row(
                    "SELECT CAST(request_ids.value AS INTEGER) AS id
					 FROM json_each(?) AS request_ids
					 LEFT JOIN architect_requests AS requests
					 ON requests.id = CAST(request_ids.value AS INTEGER)
					 WHERE requests.status IS NULL
					 OR (requests.status <> 'completed'
						AND (requests.status <> 'claimed' OR requests.claim_token <> ?))
					 ORDER BY CAST(request_ids.key AS INTEGER)
					 LIMIT 1",
                    params![request_ids_json, claim_token],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(lost) = lost {
                return Err(ControlDbError::new(format!("Architect request claim lost: {lost}")));
            }
            Ok(())
        })
    })
}

/// `completeArchitectRequest`.
pub fn complete_architect_request(
    control_db_path: impl Into<JsString>,
    request_id: i64,
    claim_token: &JsString,
    sender_session_id: Option<&JsString>,
) -> Result<(), ControlDbError> {
    let control_db_path = control_db_path.into();
    with_control_db(&control_db_path, |db| {
        db.execute(
            "UPDATE architect_requests
			 SET status = 'completed', completed_at = ?
			 WHERE id = ? AND status = 'claimed' AND claim_token = ?
			   AND (? IS NULL OR sender_session_id = ?)",
            params![
                crate::utils::iso_time::now_iso_string(),
                request_id,
                claim_token,
                sender_session_id,
                sender_session_id
            ],
        )?;
        Ok(())
    })
}
