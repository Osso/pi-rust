use super::*;

#[derive(Clone, Copy)]
pub(super) struct MetadataScope<'a> {
    pub(super) cwd: Option<&'a JsString>,
    pub(super) dir: Option<&'a JsString>,
    pub(super) archived: bool,
}

pub(super) fn session_info_from_metadata(metadata: &SessionMetadata) -> SessionInfo {
    SessionInfo {
        path: metadata.session_path.clone(),
        id: metadata.id.clone(),
        cwd: metadata.cwd.clone(),
        name: metadata.name.clone(),
        is_archived: Some(metadata.archived_at.is_some()),
        parent_session_path: metadata.parent_session_path.clone(),
        created: pi_js_compat::date::date_parse(&metadata.created_at),
        modified: pi_js_compat::date::date_parse(&metadata.modified_at),
        message_count: usize::try_from(metadata.message_count).unwrap_or(0),
        first_message: metadata.first_message.clone(),
    }
}

pub(super) fn list_metadata_sessions(
    control_db_path: &JsString,
    scope: MetadataScope<'_>,
) -> Result<Vec<SessionInfo>, SessionManagerError> {
    let cwd = scope.cwd.filter(|cwd| !cwd.is_empty()).map(resolve).transpose()?;
    let session_path_prefix = scope
        .dir
        .filter(|dir| !dir.is_empty())
        .map(|dir| {
            let mut prefix = node_join(resolve(dir)?, JsString::default());
            if !prefix.ends_with(std::path::MAIN_SEPARATOR) {
                prefix.push_str(std::path::MAIN_SEPARATOR);
            }
            Ok::<_, SessionManagerError>(prefix)
        })
        .transpose()?;
    let options = ResumeSessionMetadataOptions {
        archived: scope.archived,
        cwd,
        session_path_prefix,
    };
    Ok(list_resume_session_metadata(control_db_path, &options)
        .map_err(control_db_error)?
        .into_iter()
        .map(|metadata| session_info_from_metadata(&metadata))
        .filter(|session| !is_resident_session(session))
        .collect())
}

pub(super) fn backfill_session_index(
    control_db_path: &JsString,
    root: &JsString,
    scan: impl FnOnce(&BTreeSet<JsString>) -> Result<Vec<SessionInfo>, SessionManagerError>,
) -> Result<(), SessionManagerError> {
    if is_session_root_indexed(control_db_path, root).map_err(control_db_error)? {
        return Ok(());
    }
    let indexed_paths = indexed_session_paths(control_db_path)?;
    let sessions = scan(&indexed_paths)?;
    if sessions.is_empty() {
        return mark_session_root_indexed(control_db_path, root).map_err(control_db_error);
    }
    // Another runtime may have written metadata while transcripts were being read.
    let indexed_paths = indexed_session_paths(control_db_path)?;
    let mut missing = Vec::new();
    for session in sessions {
        if !indexed_paths.contains(&normalize(&session.path)?) {
            missing.push(session);
        }
    }
    cache_session_metadata(control_db_path, missing)?;
    mark_session_root_indexed(control_db_path, root).map_err(control_db_error)
}

pub(super) fn indexed_session_paths(control_db_path: &JsString) -> Result<BTreeSet<JsString>, SessionManagerError> {
    list_session_metadata_paths(control_db_path)
        .map_err(control_db_error)?
        .into_iter()
        .map(normalize)
        .collect()
}

pub(super) fn cache_session_metadata(
    control_db_path: &JsString,
    sessions: Vec<SessionInfo>,
) -> Result<(), SessionManagerError> {
    for session in sessions {
        write_session_metadata(
            control_db_path,
            &WritableSessionMetadata {
                session_path: session.path,
                id: session.id,
                cwd: session.cwd,
                name: session.name,
                parent_session_path: session.parent_session_path,
                archived_at: None,
                is_archived: session.is_archived,
                is_subagent: None,
                subagent_name: None,
                model_provider: None,
                model_id: None,
                thinking_level: None,
                created_at: pi_js_compat::date::to_iso_string_value(session.created)?.into(),
                modified_at: pi_js_compat::date::to_iso_string_value(session.modified)?.into(),
                message_count: i64::try_from(session.message_count).unwrap_or(i64::MAX),
                first_message: session.first_message,
            },
        )
        .map_err(control_db_error)?;
    }
    Ok(())
}

pub(super) fn uses_default_session_dir_for(cwd: &JsString, dir: &JsString) -> Result<bool, SessionManagerError> {
    let agent_dir = get_agent_dir()?;
    Ok(get_default_session_dir_path(cwd, &agent_dir)? == *dir)
}
