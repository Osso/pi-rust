//! Early read-only terminal-export startup path.

use pi_ai::request::CallbackError;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_fs::exists_sync;
use std::collections::BTreeMap;
use std::io::Write;

use crate::cli::args::{Args, DiagnosticType};
use crate::core::settings_manager::{
    InMemorySettingsStorage, SettingsManager, SettingsManagerCreateOptions, SettingsScope,
};
use crate::main_runner::{ResolvedSession, find_archived_session_read_only, resolve_session_path};
use crate::modes::interactive::theme::{detect_terminal_background_from_env, init_theme, resolve_theme_setting};
use crate::utils::paths::{PathInputOptions, node_join, process_cwd, resolve_path};

/// Archived sessions are indexed only in the control DB, which export reads without writing.
fn find_archived_export_session(
    session_arg: &JsString,
    session_dir: Option<&JsString>,
) -> Result<Option<JsString>, CallbackError> {
    let state_root = crate::config::get_user_state_root().map_err(CallbackError::from)?;
    let control_db_path = crate::core::session_control_db::get_control_db_path(state_root);
    find_archived_session_read_only(session_arg, session_dir, &control_db_path).map_err(CallbackError::from)
}

fn read_terminal_export_settings() -> Result<SettingsManager, CallbackError> {
    let path = node_join(crate::config::get_agent_dir()?, "settings.json");
    let encoded = encode_node_utf8(&path);
    let content = if std::path::Path::new(&encoded).exists() {
        let bytes = std::fs::read(&encoded)
            .map_err(|error| CallbackError::from(pi_js_compat::node_fs::node_read_error(&error, &path)))?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        None
    };
    let mut storage = InMemorySettingsStorage::new();
    storage.set(SettingsScope::Global, content.clone());
    storage.set(SettingsScope::Project, content);
    let mut settings = SettingsManager::from_storage(
        Box::new(storage),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    );
    if let Some(error) = settings.drain_errors().into_iter().next() {
        return Err(CallbackError::from(error.message));
    }
    Ok(settings)
}

pub(crate) fn export_terminal_history(parsed: Args) -> Result<i32, CallbackError> {
    crate::modes::runtime_diagnostics::write_argument_diagnostics_to_stderr(&parsed.diagnostics);
    if parsed
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.kind == DiagnosticType::Error)
    {
        return Ok(1);
    }
    let (Some(session), Some(columns)) = (parsed.export_terminal, parsed.export_columns) else {
        return Err(CallbackError::from(
            "Terminal export requires a session and explicit columns",
        ));
    };
    let cwd = process_cwd().map_err(CallbackError::from)?;
    validate_export_alias(&session, &cwd)?;
    let settings = read_terminal_export_settings()?;
    let session_dir = crate::main_runner::choose_startup_session_dir(
        parsed.session_dir.as_deref(),
        pi_js_compat::process_env::get(&crate::config::env_session_dir()),
        || settings.get_session_dir().map_err(CallbackError::from),
    )?;
    let resolved =
        resolve_session_path(&session.into(), &cwd, session_dir.as_ref(), None).map_err(CallbackError::from)?;
    let Some(path) = resolve_export_path(resolved, session_dir.as_ref())? else {
        return Ok(4);
    };
    install_export_theme_and_keybindings(&settings)?;
    write_terminal_export(&path, columns)?;
    Ok(0)
}

fn install_export_theme_and_keybindings(settings: &SettingsManager) -> Result<(), CallbackError> {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let theme = resolve_theme_setting(
        settings.get_theme_setting(),
        detect_terminal_background_from_env(&env).theme,
    );
    init_theme(theme.as_ref(), false).map_err(CallbackError::from)?;
    // Collapsed rows name their expand key; read the user's bindings without writing anything.
    crate::core::keybindings::KeybindingsManager::create(None)
        .map_err(CallbackError::from)?
        .install();
    Ok(())
}

fn write_terminal_export(path: &JsString, columns: u64) -> Result<(), CallbackError> {
    let output: JsString =
        pi_coding_agent_interactive::export_terminal::export_session_to_terminal(path, columns as f64)?;
    std::io::stdout()
        .write_all(encode_node_utf8(&output).as_bytes())
        .map_err(|error| CallbackError::from(error.to_string()))
}

fn validate_export_alias(session: &str, cwd: &JsString) -> Result<(), CallbackError> {
    if crate::core::external_session_importer::is_external_session_alias(&session.into()) {
        let path = resolve_path(session, cwd, &PathInputOptions::default())
            .map_err(|error| CallbackError::from(error.message().clone()))?;
        if !exists_sync(&path) {
            return Err(CallbackError::from(
                "External session aliases are not supported by read-only terminal export",
            ));
        }
    }
    Ok(())
}

fn resolve_export_path(
    resolved: ResolvedSession,
    session_dir: Option<&JsString>,
) -> Result<Option<JsString>, CallbackError> {
    let path = match resolved {
        ResolvedSession::Path(path) | ResolvedSession::Local(path) | ResolvedSession::Global { path, .. } => path,
        ResolvedSession::NotFound(arg) => match find_archived_export_session(&arg, session_dir)? {
            Some(path) => path,
            None => {
                let text = pi_js_compat::js_format!("Error: No session found matching '{}'\n", arg);
                std::io::stderr()
                    .write_all(encode_node_utf8(&text).as_bytes())
                    .map_err(|error| CallbackError::from(error.to_string()))?;
                return Ok(None);
            }
        },
    };
    Ok(Some(path))
}
