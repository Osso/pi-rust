use super::*;

/// `ResolvedSession`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedSession {
    Path(JsString),
    Local(JsString),
    Global { path: JsString, cwd: JsString },
    NotFound(JsString),
}

fn resolve_from_cwd(input: &JsString) -> Result<JsString, PathError> {
    resolve_path(input, process_cwd()?, &PathInputOptions::default())
}

/// `findLocalSessionByExactId`.
pub fn find_local_session_by_exact_id(
    session_id: &JsString,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> Result<Option<ResolvedSession>, JsString> {
    SessionManager::find_project_session_path_by_id(session_id, cwd, session_dir, control_db_path)
        .map(|path| path.map(ResolvedSession::Local))
        .map_err(|error| error.message().clone())
}

/// `sessionBelongsToProject`.
pub fn session_belongs_to_project(session_cwd: &JsString, cwd: &JsString) -> bool {
    if let (Ok(session), Ok(current)) = (resolve_from_cwd(session_cwd), resolve_from_cwd(cwd))
        && session == current
    {
        return true;
    }

    let session_git_directory = read_git_common_directory(session_cwd);
    let current_git_directory = read_git_common_directory(cwd);
    session_git_directory.is_some() && session_git_directory == current_git_directory
}

/// JS truthiness of an optional string flag: an empty value counts as absent.
pub(super) fn non_empty(value: Option<&String>) -> Option<&str> {
    value.map(String::as_str).filter(|value| !value.is_empty())
}

fn find_session_match<'a>(sessions: &'a [SessionInfo], session_arg: &JsString) -> Option<&'a SessionInfo> {
    sessions
        .iter()
        .find(|session| &session.id == session_arg)
        .or_else(|| sessions.iter().find(|session| session.id.starts_with(session_arg)))
}

/// `resolveSessionPath`.
pub fn resolve_session_path(
    session_arg: &JsString,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> Result<ResolvedSession, JsString> {
    let transcript = crate::core::session_transcript::is_session_transcript_file(session_arg);
    let path_like = session_arg.contains("/") || session_arg.contains("\\") || transcript;
    let resolved_session_arg_path = if path_like {
        Some(resolve_path(session_arg, cwd, &PathInputOptions::default()).map_err(|error| error.message().clone())?)
    } else {
        None
    };
    if let Some(resolved) = &resolved_session_arg_path
        && (transcript || exists_sync(resolved))
    {
        return Ok(ResolvedSession::Path(resolved.clone()));
    }

    if is_external_session_alias(session_arg) {
        let imported = import_external_session_alias(
            session_arg,
            &ExternalSessionImportOptions {
                home_dir: None,
                session_dir: session_dir.cloned(),
                fallback_cwd: Some(cwd.clone()),
            },
        )
        .map_err(|error| error.message().clone())?;
        return Ok(match imported {
            Some(session) => ResolvedSession::Path(session.path),
            None => ResolvedSession::NotFound(session_arg.clone()),
        });
    }

    if let Some(resolved) = resolved_session_arg_path {
        return Ok(ResolvedSession::Path(resolved));
    }
    find_indexed_session(session_arg, cwd, session_dir, control_db_path)
}

/// Match an ID or ID prefix against this project's sessions, then all sessions, then archived ones.
fn find_indexed_session(
    session_arg: &JsString,
    cwd: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> Result<ResolvedSession, JsString> {
    let local_sessions =
        SessionManager::list(cwd, session_dir, None, control_db_path).map_err(|error| error.message().clone())?;
    if let Some(local_match) = find_session_match(&local_sessions, session_arg) {
        return Ok(ResolvedSession::Local(local_match.path.clone()));
    }

    let all_sessions =
        SessionManager::list_all(session_dir, None, control_db_path).map_err(|error| error.message().clone())?;
    if let Some(global_match) = find_session_match(&all_sessions, session_arg) {
        return Ok(resolve_listed_session(global_match, cwd));
    }

    // `--session` restores an archived match before opening it; `--fork` copies it in place.
    let archived_sessions =
        SessionManager::list_archived(session_dir, control_db_path).map_err(|error| error.message().clone())?;
    if let Some(archived_match) = find_session_match(&archived_sessions, session_arg) {
        return Ok(resolve_listed_session(archived_match, cwd));
    }

    Ok(ResolvedSession::NotFound(session_arg.clone()))
}

/// Archived transcript path for an ID, read without restoring the archive or writing the control DB.
pub(crate) fn find_archived_session_read_only(
    session_arg: &JsString,
    session_dir: Option<&JsString>,
    control_db_path: &JsString,
) -> Result<Option<JsString>, JsString> {
    let archived_sessions = SessionManager::list_archived_read_only(session_dir, control_db_path)
        .map_err(|error| error.message().clone())?;
    Ok(find_session_match(&archived_sessions, session_arg).map(|session| session.path.clone()))
}

fn resolve_listed_session(session: &SessionInfo, cwd: &JsString) -> ResolvedSession {
    if session_belongs_to_project(&session.cwd, cwd) {
        return ResolvedSession::Local(session.path.clone());
    }
    ResolvedSession::Global {
        path: session.path.clone(),
        cwd: session.cwd.clone(),
    }
}

// =============================================================================
// Validation
// =============================================================================

/// `validateForkFlags` error text (`None` when the flags do not conflict).
pub fn fork_flag_conflict(parsed: &Args) -> Option<String> {
    non_empty(parsed.fork.as_ref())?;
    let conflicting_flags = [
        parsed
            .session
            .as_ref()
            .filter(|session| !session.is_empty())
            .map(|_| "--session"),
        parsed
            .continue_session
            .is_some_and(|value| value)
            .then_some("--continue"),
        parsed.resume.is_some_and(|value| value).then_some("--resume"),
        parsed.no_session.is_some_and(|value| value).then_some("--no-session"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();

    (!conflicting_flags.is_empty())
        .then(|| format!("Error: --fork cannot be combined with {}", conflicting_flags.join(", ")))
}

/// `validateSessionIdFlags` conflict text (`None` when the flags do not conflict).
pub fn session_id_flag_conflict(parsed: &Args) -> Option<String> {
    parsed.session_id.as_ref()?;
    let conflicting_flags = [
        parsed
            .session
            .as_ref()
            .filter(|session| !session.is_empty())
            .map(|_| "--session"),
        parsed
            .continue_session
            .is_some_and(|value| value)
            .then_some("--continue"),
        parsed.resume.is_some_and(|value| value).then_some("--resume"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();

    (!conflicting_flags.is_empty()).then(|| {
        format!(
            "Error: --session-id cannot be combined with {}",
            conflicting_flags.join(", ")
        )
    })
}

/// `validateForkFlags`.
pub fn validate_fork_flags(parsed: &Args) -> Result<(), MainExit> {
    let Some(message) = fork_flag_conflict(parsed) else {
        return Ok(());
    };
    console_error(Chalk::stdout().red(&message));
    Err(MainExit(1))
}

/// `validateSessionIdFlags`.
pub fn validate_session_id_flags(parsed: &Args) -> Result<(), MainExit> {
    let Some(session_id) = parsed.session_id.as_deref() else {
        return Ok(());
    };
    if let Some(message) = session_id_flag_conflict(parsed) {
        console_error(Chalk::stdout().red(&message));
        return Err(MainExit(1));
    }
    if let Err(error) = assert_valid_session_id(&session_id.into()) {
        console_error(Chalk::stdout().red(js_format!("Error: {}", error.message())));
        return Err(MainExit(1));
    }
    Ok(())
}
