//! Directory listing command mapped from `coding-agent/src/cli/server-list-directory.ts`.

use std::io;

use pi_coding_agent_base::server_wire::frame_object;
use pi_coding_agent_base::utils::paths::{node_is_absolute, node_join};
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use pi_js_compat::node_fs::{decode_node_path, node_fs_error_record};
use tokio::fs::{self, DirEntry};

use crate::cli::server_command::CommandContext;

/// The maximum number of entries returned for path completion.
pub const LIST_DIRECTORY_LIMIT: usize = 500;

struct DirectoryEntry {
    name: JsString,
    is_directory: bool,
    is_symlink: bool,
}

/// Lists one absolute directory level on this machine.
pub async fn list_directory(context: &mut CommandContext<'_>) -> Result<(), JsString> {
    let Some(path) = context
        .frame
        .get("path")
        .and_then(JsValue::as_string)
        .filter(|path| node_is_absolute((*path).clone()))
        .cloned()
    else {
        context.fail("invalid_request", "path must be an absolute path");
        return Ok(());
    };

    let entries = match read_directory_response(&path).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            context.fail("not_found", format!("No such directory: {}", encode_node_utf8(&path)));
            return Ok(());
        }
        Err(error) if error.kind() == io::ErrorKind::NotADirectory => {
            context.fail(
                "not_a_directory",
                format!("Not a directory: {}", encode_node_utf8(&path)),
            );
            return Ok(());
        }
        Err(error) => return Err(directory_error_message(&error, &path)),
    };
    context.respond(frame_object([("entries", entries)]));
    Ok(())
}

async fn read_directory_response(path: &JsString) -> Result<JsValue, io::Error> {
    let mut entries = read_directory(path).await?;
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    entries.truncate(LIST_DIRECTORY_LIMIT);
    let entries = futures_util::future::join_all(entries.into_iter().map(|entry| async move {
        let is_directory = if entry.is_directory {
            true
        } else if entry.is_symlink {
            let joined = node_join(path, &entry.name);
            fs::metadata(encode_node_utf8(&joined))
                .await
                .is_ok_and(|metadata| metadata.is_dir())
        } else {
            false
        };
        frame_object([
            ("name", JsValue::String(entry.name)),
            ("dir", JsValue::Bool(is_directory)),
        ])
    }))
    .await;
    Ok(JsValue::Array(entries))
}

async fn read_directory(path: &JsString) -> Result<Vec<DirectoryEntry>, io::Error> {
    let mut directory = fs::read_dir(encode_node_utf8(path)).await?;
    let mut entries = Vec::new();
    while let Some(entry) = directory.next_entry().await? {
        entries.push(directory_entry(entry).await?);
    }
    Ok(entries)
}

async fn directory_entry(entry: DirEntry) -> Result<DirectoryEntry, io::Error> {
    let file_type = entry.file_type().await?;
    let name = decode_node_path(&entry.file_name());
    Ok(DirectoryEntry {
        name,
        is_directory: file_type.is_dir(),
        is_symlink: file_type.is_symlink(),
    })
}

fn directory_error_message(error: &io::Error, path: &JsString) -> JsString {
    node_fs_error_record(error, "scandir", path).message
}
