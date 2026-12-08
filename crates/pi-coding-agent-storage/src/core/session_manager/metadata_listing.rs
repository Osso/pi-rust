use super::*;
use crate::core::resident_session::is_resident_session_identity;
use crate::core::session_control_db::{
    list_active_session_metadata_by_id, list_resume_session_metadata_read_only, write_session_metadata_batch,
};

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

fn resolve_metadata_scope(scope: MetadataScope<'_>) -> Result<ResumeSessionMetadataOptions, SessionManagerError> {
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
    Ok(ResumeSessionMetadataOptions {
        archived: scope.archived,
        cwd,
        session_path_prefix,
    })
}

pub(super) fn list_metadata_sessions(
    control_db_path: &JsString,
    scope: MetadataScope<'_>,
) -> Result<Vec<SessionInfo>, SessionManagerError> {
    let options = resolve_metadata_scope(scope)?;
    let metadata = list_resume_session_metadata(control_db_path, &options).map_err(control_db_error)?;
    Ok(main_sessions_from_metadata(metadata))
}

/// [`list_metadata_sessions`] without creating or migrating the control DB.
pub(super) fn list_metadata_sessions_read_only(
    control_db_path: &JsString,
    scope: MetadataScope<'_>,
) -> Result<Vec<SessionInfo>, SessionManagerError> {
    let options = resolve_metadata_scope(scope)?;
    let metadata = list_resume_session_metadata_read_only(control_db_path, &options).map_err(control_db_error)?;
    Ok(main_sessions_from_metadata(metadata))
}

fn main_sessions_from_metadata(metadata: Vec<SessionMetadata>) -> Vec<SessionInfo> {
    metadata
        .into_iter()
        .map(|metadata| session_info_from_metadata(&metadata))
        .filter(|session| !is_resident_session(session))
        .collect()
}

pub(super) fn find_metadata_session_path_by_id(
    control_db_path: &JsString,
    id: &JsString,
    cwd: &JsString,
    dir: &JsString,
) -> Result<Option<JsString>, SessionManagerError> {
    let options = resolve_metadata_scope(MetadataScope {
        cwd: Some(cwd),
        dir: Some(dir),
        archived: false,
    })?;
    let sessions = list_active_session_metadata_by_id(control_db_path, id).map_err(control_db_error)?;
    Ok(sessions
        .into_iter()
        .filter(|session| options.cwd.as_ref().is_none_or(|cwd| session.cwd == *cwd))
        .filter(|session| {
            options
                .session_path_prefix
                .as_ref()
                .is_none_or(|prefix| session.session_path.starts_with(prefix))
        })
        .find(|session| !is_resident_session_identity(&session.id, &session.session_path))
        .map(|session| session.session_path))
}

pub(super) fn resolve_project_session_dir(
    cwd: &JsString,
    custom_session_dir: Option<&JsString>,
) -> Result<JsString, SessionManagerError> {
    match custom_session_dir {
        Some(dir) => resolve(dir),
        None => get_default_session_dir_path(cwd, &get_agent_dir()?),
    }
}

pub(super) fn backfill_project_session_index(
    control_db_path: &JsString,
    dir: &JsString,
    has_custom_session_dir: bool,
    progress: Option<&mut dyn FnMut(usize, usize)>,
) -> Result<(), SessionManagerError> {
    if has_custom_session_dir {
        return backfill_session_index(control_db_path, dir, |indexed_paths| {
            list_sessions_from_dir(dir, progress, Some(indexed_paths))
        });
    }
    let root = get_sessions_dir()?;
    backfill_session_index(control_db_path, &root, |indexed_paths| {
        list_default_session_root(progress, Some(indexed_paths))
    })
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
    let rows = sessions
        .into_iter()
        .map(|session| {
            Ok(WritableSessionMetadata {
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
            })
        })
        .collect::<Result<Vec<_>, SessionManagerError>>()?;
    write_session_metadata_batch(control_db_path, &rows).map_err(control_db_error)
}

pub(super) fn uses_default_session_dir_for(cwd: &JsString, dir: &JsString) -> Result<bool, SessionManagerError> {
    let agent_dir = get_agent_dir()?;
    Ok(get_default_session_dir_path(cwd, &agent_dir)? == *dir)
}
