//! Importing an external session JSONL into the session directory.

use super::*;

impl AgentSessionRuntime {
    /// Imports a session JSONL file and switches to it.
    pub(super) async fn import_from_jsonl_unlocked(
        &self,
        input_path: &JsString,
        cwd_override: Option<&JsString>,
    ) -> Result<SessionTransitionResult, CallbackError> {
        let resolved = resolve_path(
            input_path,
            &process_cwd().map_err(CallbackError::from)?,
            &PathInputOptions::default(),
        )
        .map_err(CallbackError::from)?;
        if !exists_sync(&resolved) {
            return Err(SessionImportFileNotFoundError::new(resolved).into_callback());
        }
        let session_dir = self.session().session_manager().get_session_dir().to_owned();
        if !exists_sync(&session_dir) {
            create_import_session_directory(&session_dir)?;
        }
        let destination_path = import_destination_path(&resolved, &session_dir)?;
        if self
            .emit_before_switch(SessionSwitchReason::Resume, Some(destination_path.clone()))
            .await
        {
            return Ok(SessionTransitionResult { cancelled: true });
        }
        let previous_session_file = self.session().session_file();
        let resolved_destination = resolve_path(
            &destination_path,
            &process_cwd().map_err(CallbackError::from)?,
            &PathInputOptions {
                expand_tilde: Some(false),
                ..PathInputOptions::default()
            },
        )
        .map_err(CallbackError::from)?;
        self.copy_imported_session(&resolved, &destination_path, &resolved_destination)?;
        let control_db_path = self.session().session_manager().get_metadata_control_db_path().cloned();
        let session_manager = SessionManager::open_with_control_db(
            &destination_path,
            Some(&session_dir),
            cwd_override,
            control_db_path.as_ref(),
        )
        .map_err(CallbackError::from)?;
        if let Err(error) = assert_session_cwd_exists(&session_manager, &self.cwd()) {
            remove_failed_import_copy(&resolved, &destination_path, &resolved_destination)?;
            return Err(error);
        }
        let cwd = session_manager.get_cwd().to_owned();
        self.teardown_current(
            SessionShutdownReason::Resume,
            session_manager.get_session_file().cloned(),
        )
        .await?;
        let result = self
            .create_runtime(
                &cwd,
                session_manager,
                SessionStartReason::Resume,
                previous_session_file,
                None,
            )
            .await?;
        self.apply(result);
        self.finish_session_replacement(None).await?;
        Ok(SessionTransitionResult { cancelled: false })
    }

    /// `copyImportedSession`: copy the imported file and drop any metadata
    /// that the destination path inherited from an earlier session.
    fn copy_imported_session(
        &self,
        source: &JsString,
        destination: &JsString,
        resolved_destination: &JsString,
    ) -> Result<(), CallbackError> {
        if resolved_destination == source {
            return Ok(());
        }
        copy_imported_session(source, destination)?;
        let control_db_path = self.session().session_manager().get_metadata_control_db_path().cloned();
        if let Some(control_db_path) = control_db_path {
            crate::core::session_control_db::remove_session_metadata(&control_db_path, destination)
                .map_err(CallbackError::from)?;
        }
        Ok(())
    }
}

/// Copies an imported session file. `copyFileSync` treats source and destination
/// that name the same file as a no-op, which is reachable once the caller
/// compares lexical `path.resolve` paths instead of canonical paths.
fn import_destination_path(source: &JsString, session_dir: &JsString) -> Result<JsString, CallbackError> {
    let file_name = node_basename(source);
    let extension = node_extname(&file_name);
    let name = file_name.slice(0, file_name.len() - extension.len());
    let mut destination = node_join(session_dir.clone(), file_name);
    let mut suffix = 1_u64;

    loop {
        let resolved_destination = node_resolve("", destination.clone()).map_err(CallbackError::from)?;
        if resolved_destination == *source || !exists_sync(&destination) {
            return Ok(destination);
        }
        destination = node_join(
            session_dir.clone(),
            name.clone() + JsString::from(format!("-{suffix}")) + extension.clone(),
        );
        suffix += 1;
    }
}

fn copy_imported_session(source: &JsString, destination: &JsString) -> Result<(), CallbackError> {
    if is_same_file(source, destination) {
        return Ok(());
    }
    let copy_error = |cause: std::io::Error| {
        let record = pi_js_compat::node_fs::node_fs_error_record(&cause, "copyfile", source);
        let mut native = pi_js_compat::node_error::NativeNodeError::from(record);
        native.message = pi_js_compat::node_fs::node_fs_dest_error(&cause, "copyfile", source, destination);
        CallbackError::from(native.with_property("dest", JsValue::String(encode_node_utf8(destination).into())))
    };
    let permissions = fs::metadata(encode_node_utf8(source))
        .map_err(copy_error)?
        .permissions();
    let content = fs::read(encode_node_utf8(source)).map_err(copy_error)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(encode_node_utf8(destination))
        .map_err(copy_error)?;
    file.write_all(&content).map_err(copy_error)?;
    file.set_permissions(permissions).map_err(copy_error)
}

fn remove_failed_import_copy(
    source_path: &JsString,
    destination_path: &JsString,
    resolved_destination: &JsString,
) -> Result<(), CallbackError> {
    if resolved_destination == source_path {
        return Ok(());
    }
    match fs::remove_file(encode_node_utf8(destination_path)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            let record = pi_js_compat::node_fs::node_fs_error_record(&error, "unlink", destination_path);
            Err(
                CallbackError::from(pi_js_compat::node_error::NativeNodeError::from(record))
                    .with_original(Arc::new(error)),
            )
        }
    }
}

#[cfg(unix)]
fn is_same_file(left: &JsString, right: &JsString) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (
        std::fs::metadata(encode_node_utf8(left)),
        std::fs::metadata(encode_node_utf8(right)),
    ) {
        (Ok(left), Ok(right)) => left.dev() == right.dev() && left.ino() == right.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn is_same_file(left: &JsString, right: &JsString) -> bool {
    match (
        std::fs::canonicalize(encode_node_utf8(left)),
        std::fs::canonicalize(encode_node_utf8(right)),
    ) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}
