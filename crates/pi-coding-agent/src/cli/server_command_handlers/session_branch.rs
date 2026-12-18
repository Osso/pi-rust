//! `fork_session`, `clone_session`, and `import_session`: new sessions from existing transcripts.

use super::*;

pub(super) async fn handle_branch_session(context: &CommandContext<'_>, fork: bool) -> Result<(), JsString> {
    let Some(session_id) = required_branch_field(context, "sessionId") else {
        return Ok(());
    };
    let entry_id = if fork {
        let Some(entry_id) = required_branch_field(context, "entryId") else {
            return Ok(());
        };
        Some(entry_id)
    } else {
        None
    };
    let Some(source) = find_session_summary(context.state, &session_id)? else {
        context.fail("not_found", "Source session was not found");
        return Ok(());
    };
    let Some(path) = source.get("sessionPath").and_then(JsValue::as_string) else {
        context.fail("not_found", "Source session has no persisted file");
        return Ok(());
    };
    let cwd = source
        .get("cwd")
        .and_then(JsValue::as_string)
        .ok_or("Source session has no cwd")?;
    if super::session_start::project_relative(context.state, cwd).is_some() {
        context.fail("invalid_request", "File Manager pilot sessions cannot branch");
        return Ok(());
    }
    let Some((manager, text)) = write_session_branch(context, path, cwd, entry_id.as_ref())? else {
        return Ok(());
    };
    start_branched_worker(context, manager, text).await
}

pub(super) async fn handle_import_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    use crate::core::session_manager::{SessionManager, read_session_header};
    let Some(path) = validate_import_path(context)? else {
        return Ok(());
    };
    let Some(header) = read_session_header(&path) else {
        context.fail("invalid_request", js_format!("Invalid session file: {}", path));
        return Ok(());
    };
    if let Err(error) = SessionManager::open_read_only(&path, None) {
        context.fail(
            "invalid_request",
            js_format!("Invalid session file: {}", error.to_string()),
        );
        return Ok(());
    }
    let Some(cwd) = import_cwd(context, header.cwd())? else {
        return Ok(());
    };
    if find_session_summary(context.state, header.id())?.is_some() {
        context.fail("invalid_request", "Session ID already exists on this machine");
        return Ok(());
    }
    let manager = write_import_copy(&path, &cwd)?;
    start_branched_worker(context, manager, None).await
}

pub(super) fn import_cwd(
    context: &CommandContext<'_>,
    header_cwd: Option<&JsString>,
) -> Result<Option<JsString>, JsString> {
    if context.frame.contains_key("cwd") {
        return validate_session_cwd(context);
    }
    if header_cwd.is_some_and(|cwd| super::session_start::project_relative(context.state, cwd).is_some()) {
        context.fail("invalid_request", "File Manager pilot sessions cannot import");
        return Ok(None);
    }
    let Some(cwd) = header_cwd.filter(|cwd| is_directory(cwd)) else {
        context.fail("invalid_cwd", "Session header cwd is not a directory on this machine");
        return Ok(None);
    };
    Ok(Some(cwd.clone()))
}

pub(super) fn validate_import_path(context: &CommandContext<'_>) -> Result<Option<JsString>, JsString> {
    let Some(path) = required_branch_field(context, "path") else {
        return Ok(None);
    };
    let native = encode_node_utf8(&path);
    let native_path = std::path::Path::new(&native);
    if !native_path.is_absolute() || !path.ends_with(".jsonl") {
        context.fail(
            "invalid_request",
            "path must be an absolute .jsonl path on this machine",
        );
        return Ok(None);
    }
    match std::fs::metadata(native_path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => {
            context.fail("invalid_request", "path must be a session file");
            return Ok(None);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            context.fail("not_found", js_format!("Session file not found: {}", path));
            return Ok(None);
        }
        Err(error) => return Err(error.to_string().into()),
    }
    crate::utils::paths::node_resolve("", path)
        .map(Some)
        .map_err(|error| error.message().clone())
}

pub(super) fn write_import_copy(
    path: &JsString,
    cwd: &JsString,
) -> Result<crate::core::session_manager::SessionManager, JsString> {
    use crate::core::agent_session_runtime::{copy_session_for_import, import_destination_path};
    use crate::core::session_manager::{SessionManager, SetMetadataControlDbPathOptions};
    let directory = crate::cli::server_move_target::session_dir_for(cwd)?;
    let destination =
        import_destination_path(path, &directory, false).map_err(|error| JsString::from(error.to_string()))?;
    let resolved = crate::utils::paths::node_resolve("", &destination).map_err(|error| error.message().clone())?;
    let db = control_db_path().map_err(|error| error.message().clone())?;
    copy_session_for_import(path, &destination, &resolved, Some(&db))
        .map_err(|error| JsString::from(error.to_string()))?;
    let mut manager = SessionManager::open_with_control_db(&destination, Some(&directory), Some(cwd), Some(&db))
        .map_err(|error| JsString::from(error.to_string()))?;
    manager
        .set_metadata_control_db_path(
            Some(&db),
            SetMetadataControlDbPathOptions {
                cwd_override: Some(cwd.clone()),
                ..Default::default()
            },
        )
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok(manager)
}

pub(super) fn required_branch_field(context: &CommandContext<'_>, field: &str) -> Option<JsString> {
    let value = context
        .frame
        .get(field)
        .and_then(JsValue::as_string)
        .filter(|value| !value.is_empty());
    if value.is_none() {
        context.fail("invalid_request", js_format!("{} must be a non-empty string", field));
    }
    value.cloned()
}

pub(super) fn write_session_branch(
    context: &CommandContext<'_>,
    path: &JsString,
    cwd: &JsString,
    entry_id: Option<&JsString>,
) -> Result<Option<(crate::core::session_manager::SessionManager, Option<JsString>)>, JsString> {
    use crate::core::session_manager::SessionManager;
    let db = control_db_path().map_err(|error| error.message().clone())?;
    let mut manager = SessionManager::open_read_only_with_control_db(path, None, Some(&db))
        .map_err(|error| JsString::from(error.to_string()))?;
    let (leaf, text) = if let Some(entry_id) = entry_id {
        let entry = manager
            .read_history_entry(entry_id)
            .map_err(|error| JsString::from(error.to_string()))?;
        let Some(entry) = entry else {
            context.fail("not_found", "Fork entry was not found");
            return Ok(None);
        };
        let Some(text) = fork_entry_text(entry) else {
            context.fail("not_found", "Fork entry is not a user message");
            return Ok(None);
        };
        (entry.parent_id().cloned(), Some(text))
    } else {
        (manager.get_leaf_id().cloned(), None)
    };
    let source_id = manager.get_session_id().clone();
    let mut branch = manager
        .persist_snapshot_branch(cwd, leaf.as_ref())
        .map_err(|error| JsString::from(error.to_string()))?;
    branch
        .inherit_session_sandbox_profile(Some(&db), path, &source_id)
        .map_err(|error| JsString::from(error.to_string()))?;
    Ok(Some((branch, text)))
}

pub(super) fn fork_entry_text(entry: &crate::core::session_manager::SessionEntry) -> Option<JsString> {
    use pi_agent_core::agent::types::AgentMessage;
    use pi_ai::types::{UserContent, UserContentBlock};
    let message = entry.as_message()?;
    let AgentMessage::User(user) = message.message.as_ref() else {
        return None;
    };
    Some(match &user.content {
        UserContent::Text(text) => text.clone(),
        UserContent::Blocks(blocks) => JsString::join(
            blocks.iter().filter_map(|block| match block {
                UserContentBlock::Text(text) => Some(&text.text),
                UserContentBlock::Image(_) => None,
            }),
            "",
        ),
    })
}

pub(super) async fn start_branched_worker(
    context: &CommandContext<'_>,
    manager: crate::core::session_manager::SessionManager,
    text: Option<JsString>,
) -> Result<(), JsString> {
    let session_id = manager.get_session_id().clone();
    let worker = start_worker(
        &context.state.default_worker_executable,
        manager.get_cwd().clone(),
        manager
            .get_session_file()
            .map(|path| WorkerResume { path, restart: None }),
        None,
        None,
        false,
        None,
    )
    .await?;
    let session_id = register_started_worker(
        context.state,
        worker,
        Some(&session_id),
        ServerSessionIdentity::default(),
    )
    .await?;
    let session = find_session_summary(context.state, &session_id)?.ok_or("Started session was not listed")?;
    let mut data = JsObject::new();
    data.insert("session".into(), JsValue::Object(session));
    if let Some(text) = text {
        data.insert("text".into(), JsValue::String(text));
    }
    context.respond(JsValue::Object(data));
    context.publish_updates();
    Ok(())
}
