//! Frozen `extensions/session-archive/src/index.ts`: destructive work runs only at quit.
use std::path::Path;
use std::sync::{Arc, Mutex};

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};

use crate::core::event_bus::EventRequest;
use crate::core::extensions::types::{
    CloseTranscriptHandler, ExtensionApi, ExtensionCommandContext, HandlerError, NotifyType, SessionShutdownEvent,
    SessionShutdownReason,
};
use crate::core::multi_agent_store::AgentSnapshot;
use pi_js_compat::js_json::JsValue;

use super::agents_core::control_runtime::{CLOSE_ALL_AGENTS_EVENT, running_child_agents};
use crate::core::session_archive_storage::archive_persisted_session;
use crate::core::session_control_db::{read_session_metadata, unarchive_session};
use crate::core::session_delete::delete_session_tree;

struct CurrentSession {
    db: JsString,
    path: JsString,
}

enum QuitAction {
    Archive(CurrentSession),
    Delete(CurrentSession),
}

fn notify_session_not_persisted(ctx: &ExtensionCommandContext) -> Result<(), HandlerError> {
    ctx.ui()?.notify(
        &"The current session is not persisted.".into(),
        Some(NotifyType::Warning),
    )?;
    Ok(())
}

fn read_current_session_and_notify(
    command: &str,
    args: &pi_js_compat::js_json::JsString,
    ctx: &ExtensionCommandContext,
) -> Result<Option<CurrentSession>, HandlerError> {
    if !args.trim().is_empty() {
        ctx.ui()?
            .notify(&format!("Usage: /{command}").into(), Some(NotifyType::Warning))?;
        return Ok(None);
    }
    let Some(db) = ctx.control_db_path()?.filter(|path| !path.is_empty()) else {
        ctx.ui()?.notify(
            &format!("Session {command} requires a control database.").into(),
            Some(NotifyType::Error),
        )?;
        return Ok(None);
    };
    let path = ctx.session_manager()?.get_session_file();
    let Some(path) = path.filter(|path| !path.is_empty()) else {
        notify_session_not_persisted(ctx)?;
        return Ok(None);
    };
    let transcript_path = encode_node_utf8(&path);
    if !Path::new(&transcript_path).exists() {
        notify_session_not_persisted(ctx)?;
        return Ok(None);
    }
    Ok(Some(CurrentSession { db, path }))
}

fn unarchive_current_session(session: CurrentSession, ctx: &ExtensionCommandContext) -> Result<(), HandlerError> {
    let archived = read_session_metadata(&session.db, &session.path)
        .map_err(|error| HandlerError::new(error.message().clone()))?
        .is_some_and(|row| row.is_archived == Some(true));
    if !archived {
        ctx.ui()?
            .notify(&"Current session is already unarchived.".into(), Some(NotifyType::Info))?;
        return Ok(());
    }
    unarchive_session(&session.db, &session.path).map_err(|error| HandlerError::new(error.message().clone()))?;
    ctx.ui()?
        .notify(&"Unarchived current session.".into(), Some(NotifyType::Info))?;
    Ok(())
}

fn read_running_child_agents(ctx: &ExtensionCommandContext) -> Result<Vec<AgentSnapshot>, HandlerError> {
    Ok(ctx
        .multi_agent_store()?
        .map_or_else(Vec::new, |store| running_child_agents(&store)))
}

async fn confirm_delete(ctx: &ExtensionCommandContext, running: usize) -> Result<bool, HandlerError> {
    let message = match running {
        0 => JsString::from("Delete the current session and its child agent sessions, then quit."),
        1 => JsString::from(
            "Close the 1 running child agent, delete the current session and its child agent sessions, then quit.",
        ),
        count => js_format!(
            "Close the {} running child agents, delete the current session and its child agent sessions, then quit.",
            count
        ),
    };
    ctx.ui()?
        .confirm(&"Delete session?".into(), &message, None)
        .await
        .map_err(HandlerError::from)
}

async fn close_running_children(pi: &ExtensionApi, ctx: &ExtensionCommandContext) -> Result<bool, HandlerError> {
    let owner_session_id = ctx.session_manager()?.get_session_id().to_owned();
    let mut request = EventRequest::new(JsValue::object([
        ("ownerSessionId", JsValue::String(owner_session_id)),
        ("reason", JsValue::String("closed by /delete".into())),
    ]));
    pi.events
        .emit_request(&CLOSE_ALL_AGENTS_EVENT.into(), &mut request)
        .map_err(HandlerError::new)?;
    let Some(closed) = request.response else {
        ctx.ui()?.notify(
            &"Cannot close the running child agents: the agents runtime is unavailable.".into(),
            Some(NotifyType::Error),
        )?;
        return Ok(false);
    };
    let response = closed.await.map_err(HandlerError::new)?;
    let still_running: Vec<AgentSnapshot> =
        pi_js_compat::js_json::from_value(&response).map_err(|error| HandlerError::new(error.to_string()))?;
    if still_running.is_empty() {
        return Ok(true);
    }
    let names = JsString::join(still_running.into_iter().map(|agent| agent.display_name), ", ");
    ctx.ui()?.notify(
        &(JsString::from("Could not close ") + &names + "; the session was not deleted."),
        Some(NotifyType::Error),
    )?;
    Ok(false)
}

async fn run_quit_action(action: QuitAction, close_transcript: Option<CloseTranscriptHandler>) -> Result<(), JsString> {
    match action {
        QuitAction::Archive(session) => archive_persisted_session(&session.db, &session.path)
            .map(|_| ())
            .map_err(|error| js_format!("Failed to archive session: {}", error.message())),
        QuitAction::Delete(session) => {
            let Some(close_transcript) = close_transcript else {
                return Err("Cannot delete session: quit cannot close the transcript to writes.".into());
            };
            close_transcript().await;
            match delete_session_tree(&session.path, Some(&session.db)).await {
                crate::core::session_delete::SessionDeleteResult::Success { .. } => Ok(()),
                crate::core::session_delete::SessionDeleteResult::Failure { error, .. } => {
                    Err(JsString::from("Failed to delete session: ") + error)
                }
            }
        }
    }
}

type PendingQuitAction = Arc<Mutex<Option<QuitAction>>>;

fn register_quit_handler(pi: &ExtensionApi, pending: PendingQuitAction) -> Result<(), HandlerError> {
    pi.on_session_shutdown(move |event: SessionShutdownEvent, _ctx| {
        let action = pending.lock().expect("quit action lock").take();
        let close_transcript = event.close_transcript;
        Box::pin(async move {
            if event.reason != SessionShutdownReason::Quit {
                return Ok(None);
            }
            let Some(action) = action else {
                return Ok(None);
            };
            if let Err(error) = run_quit_action(action, close_transcript).await {
                eprintln!("{}", pi_js_compat::js_json::encode_node_utf8(&error));
            }
            Ok(None)
        }) as crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>>
    })
    .map_err(HandlerError::new)
}

async fn execute_session_command(
    pi: &ExtensionApi,
    command: &str,
    args: &pi_js_compat::js_json::JsString,
    ctx: ExtensionCommandContext,
    pending: PendingQuitAction,
) -> Result<(), HandlerError> {
    let Some(session) = read_current_session_and_notify(command, args, &ctx)? else {
        return Ok(());
    };
    if command == "unarchive" {
        return unarchive_current_session(session, &ctx);
    }
    if command == "delete" {
        let running = read_running_child_agents(&ctx)?.len();
        if !confirm_delete(&ctx, running).await? {
            return Ok(());
        }
        if running > 0 && !close_running_children(pi, &ctx).await? {
            return Ok(());
        }
    }
    let action = if command == "archive" {
        QuitAction::Archive(session)
    } else {
        QuitAction::Delete(session)
    };
    *pending.lock().expect("quit action lock") = Some(action);
    ctx.shutdown()
}

pub fn session_archive_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let pending = Arc::new(Mutex::new(None));
    register_quit_handler(pi, Arc::clone(&pending))?;
    for (command, description) in [
        ("unarchive", "Unarchive the current session"),
        ("archive", "Archive the current session and quit"),
        (
            "delete",
            "Delete the current session and its child agent sessions, then quit",
        ),
    ] {
        let pending = Arc::clone(&pending);
        let handler_pi = pi.clone();
        pi.register_command(
            command,
            Some(description.into()),
            None,
            Arc::new(move |args, ctx| {
                let pending = Arc::clone(&pending);
                let pi = handler_pi.clone();
                Box::pin(async move { execute_session_command(&pi, command, &args, ctx, pending).await })
            }),
        )
        .map_err(HandlerError::new)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{CurrentSession, QuitAction, run_quit_action};
    use pi_js_compat::js_json::JsString;

    #[tokio::test]
    async fn delete_without_close_callback_keeps_the_transcript() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("session.jsonl");
        std::fs::write(&path, b"session").unwrap();
        let session = CurrentSession {
            db: JsString::default(),
            path: JsString::from(path.to_str().unwrap()),
        };

        let error = run_quit_action(QuitAction::Delete(session), None).await.unwrap_err();

        assert_eq!(
            error,
            JsString::from("Cannot delete session: quit cannot close the transcript to writes.")
        );
        assert!(path.exists());
    }
}
