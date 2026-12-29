//! Streams a moving session's transcripts to the target in base64 chunks.

use std::fs;

use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_fs::{exists_sync, node_file_read_error_record, node_fs_error};
use tokio::io::AsyncReadExt;

use super::{MoveMode, MovingSession, error, require_tail, run_tail_io, target_call};
use crate::cli::server_hub_requests::HubRequest;
use crate::cli::server_move_folder::MoveError;
use crate::cli::server_move_tail::{CompactionTail, OlderHistory, write_compaction_tail};
use crate::cli::server_move_target::{MovedFile, moved_file_to_frame};
use crate::cli::server_worker::control_db_path;
use crate::core::session_control_db::{list_descendant_session_paths, read_session_metadata};
use crate::core::session_transcript::read_session_transcript_path;

const CHUNK_BYTES: usize = 1_048_576;

struct TransferFile {
    moved: MovedFile,
    read_path: JsString,
}

fn moved_file(control_db: &JsString, path: &JsString) -> Result<Option<MovedFile>, MoveError> {
    let Some(metadata) = read_session_metadata(control_db.clone(), path.clone())
        .map_err(|cause| error("move_failed", cause.message().clone()))?
    else {
        return Ok(None);
    };
    let source_path = read_session_transcript_path(path.clone());
    if !exists_sync(&source_path) {
        return Ok(None);
    }
    let size = fs::metadata(encode_node_utf8(&source_path))
        .map_err(|cause| error("server_error", node_fs_error(&cause, "stat", &source_path)))?
        .len();
    Ok(Some(MovedFile {
        source_path,
        size,
        metadata,
    }))
}

pub(super) fn collect_files(session_path: &JsString) -> Result<Vec<MovedFile>, MoveError> {
    let db = control_db_path().map_err(|cause| error("move_failed", cause.message().clone()))?;
    let Some(main) = moved_file(&db, session_path)? else {
        return Err(error(
            "not_found",
            pi_js_compat::js_format!("The session transcript is missing: {}", session_path),
        ));
    };
    let descendants = list_descendant_session_paths(db.clone(), session_path.clone())
        .map_err(|cause| error("move_failed", cause.message().clone()))?;
    let mut files = vec![main];
    for path in descendants {
        if let Some(file) = moved_file(&db, &path)? {
            files.push(file);
        }
    }
    Ok(files)
}

async fn send_file(
    request: &HubRequest,
    to_host_id: &JsString,
    transfer_id: &JsString,
    index: usize,
    file: &TransferFile,
) -> Result<(), MoveError> {
    let mut input = tokio::fs::File::open(encode_node_utf8(&file.read_path))
        .await
        .map_err(|cause| error("server_error", node_fs_error(&cause, "open", &file.read_path)))?;
    let mut offset = 0_u64;
    let mut buffer = vec![0_u8; CHUNK_BYTES];
    while offset < file.moved.size {
        let count = (file.moved.size - offset).min(CHUNK_BYTES as u64) as usize;
        let bytes_read = input
            .read(&mut buffer[..count])
            .await
            .map_err(|cause| error("server_error", node_file_read_error_record(&cause).message))?;
        if bytes_read == 0 {
            return Err(error(
                "move_failed",
                pi_js_compat::js_format!("{} ended at byte {}", file.read_path, offset),
            ));
        }
        let data = pi_js_compat::base64::buffer_to_base64(&buffer[..bytes_read]);
        target_call(
            request,
            to_host_id,
            "chunk",
            [
                ("transferId".into(), JsValue::String(transfer_id.clone())),
                ("index".into(), JsValue::Number(index as f64)),
                ("offset".into(), JsValue::Number(offset as f64)),
                ("data".into(), JsValue::String(data.into())),
            ],
        )
        .await?;
        offset += bytes_read as u64;
    }
    Ok(())
}

/// Streams every file of a begun transfer, then commits it and returns the target session path.
async fn send_and_commit(
    request: &HubRequest,
    to_host_id: &JsString,
    transfer_id: &JsString,
    files: &[TransferFile],
) -> Result<JsString, MoveError> {
    for (index, file) in files.iter().enumerate() {
        send_file(request, to_host_id, transfer_id, index, file).await?;
    }
    let commit = target_call(
        request,
        to_host_id,
        "commit",
        [("transferId".into(), JsValue::String(transfer_id.clone()))],
    )
    .await?;
    commit
        .get("sessionPath")
        .and_then(JsValue::as_string)
        .cloned()
        .ok_or_else(|| error("move_failed", "Target did not return a session path"))
}

async fn transfer(request: &HubRequest, to_host_id: &JsString, files: &[TransferFile]) -> Result<JsString, MoveError> {
    let wire_files = files
        .iter()
        .map(|file| moved_file_to_frame(&file.moved).map_err(|cause| error("move_failed", cause)))
        .collect::<Result<Vec<_>, _>>()?;
    let begin = target_call(
        request,
        to_host_id,
        "begin",
        [("files".into(), JsValue::Array(wire_files))],
    )
    .await?;
    let Some(transfer_id) = begin.get("transferId").and_then(JsValue::as_string).cloned() else {
        return Err(error("move_failed", "Target did not return a transfer ID"));
    };
    let result = send_and_commit(request, to_host_id, &transfer_id, files).await;
    if result.is_err() {
        let _ = target_call(
            request,
            to_host_id,
            "abort",
            [("transferId".into(), JsValue::String(transfer_id))],
        )
        .await;
    }
    result
}

pub(super) async fn move_files(
    request: &HubRequest,
    to_host_id: &JsString,
    session: &MovingSession,
    mode: MoveMode,
    older_history: &OlderHistory,
) -> Result<JsString, MoveError> {
    let files = collect_files(&session.session_path)?;
    let total_bytes = files.iter().map(|file| file.size).sum();
    let mut transfer_files = files
        .into_iter()
        .map(|moved| TransferFile {
            read_path: moved.source_path.clone(),
            moved,
        })
        .collect::<Vec<_>>();
    if matches!(mode, MoveMode::Full) {
        return transfer(request, to_host_id, &transfer_files).await;
    }
    let main = transfer_files
        .first()
        .map(|file| file.moved.clone())
        .ok_or_else(|| error("not_found", "The session transcript is missing"))?;
    let tail = require_tail(&session.session_path, total_bytes).await?;
    let random_id =
        pi_ai::utils::random_uuid::random_uuid().map_err(|cause| error("move_failed", cause.to_string()))?;
    let temp_path: JsString = std::env::temp_dir()
        .join(format!("pi-move-{}.jsonl", random_id))
        .to_string_lossy()
        .into_owned()
        .into();
    let result = async {
        transfer_files[0] = write_tail_transfer_file(main, tail, older_history.clone(), temp_path.clone()).await?;
        transfer(request, to_host_id, &transfer_files).await
    }
    .await;
    let _ = tokio::fs::remove_file(encode_node_utf8(&temp_path)).await;
    result
}

async fn write_tail_transfer_file(
    main: MovedFile,
    tail: CompactionTail,
    older_history: OlderHistory,
    temp_path: JsString,
) -> Result<TransferFile, MoveError> {
    run_tail_io(move || {
        write_compaction_tail(&main.source_path, &tail, &older_history, &temp_path)?;
        let size = fs::metadata(encode_node_utf8(&temp_path))
            .map_err(|cause| node_fs_error(&cause, "stat", &temp_path))?
            .len();
        Ok(TransferFile {
            moved: MovedFile { size, ..main },
            read_path: temp_path,
        })
    })
    .await
}
