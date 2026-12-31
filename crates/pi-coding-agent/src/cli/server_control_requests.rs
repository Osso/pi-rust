//! `pi control send` and `pi control restart` for sessions this daemon runs (QA r109, a40040).
//! A worker treats SIGHUP as shutdown, so signalling it lost the message and counted a crash;
//! these requests reach the worker through the daemon instead.

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};

use crate::cli::server_command::{CommandContext, SharedWorker};
use crate::cli::server_command_handlers::{find_session_summary, find_worker, reopen_owned_session};
use crate::cli::server_worker::{end_worker, rpc_during_activity};

/// The owned, non-tool worker for the frame's `sessionId`, or a failure already sent.
fn owned_session_worker(context: &CommandContext<'_>) -> Option<(JsString, SharedWorker)> {
    let Some(session_id) = context.frame.get("sessionId").and_then(JsValue::as_string).cloned() else {
        context.fail("invalid_request", "sessionId is required");
        return None;
    };
    let Some(worker) = find_worker(context.state, &session_id) else {
        context.fail("not_managed", "Session is not owned by this server");
        return None;
    };
    if worker.lock().expect("worker state lock").tool_session {
        context.fail("not_managed", "Tool sessions do not take control commands");
        return None;
    }
    Some((session_id, worker))
}

/// Prompts the session with the message. In a running turn a program's text arrives at the next
/// model request, like session mail; other text waits for the end of the turn.
pub async fn handle_send_session_message(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some(message) = context.frame.get("message").and_then(JsValue::as_string).cloned() else {
        context.fail("invalid_request", "message is required");
        return Ok(());
    };
    let Some(session_id) = context.frame.get("sessionId").and_then(JsValue::as_string).cloned() else {
        context.fail("invalid_request", "sessionId is required");
        return Ok(());
    };
    let mut prompt = JsObject::new();
    prompt.insert("type".into(), JsValue::String("prompt".into()));
    prompt.insert("message".into(), JsValue::String(message));
    let automatic = context.frame.get("automatic");
    let behavior = if automatic == Some(&JsValue::Bool(true)) {
        "steer"
    } else {
        "followUp"
    };
    prompt.insert("streamingBehavior".into(), JsValue::String(behavior.into()));
    if let Some(automatic) = automatic {
        prompt.insert("automatic".into(), automatic.clone());
    }
    let live_response = {
        let activity = crate::cli::server_daemon::lock_session_activity().await;
        if let Some(worker) = find_worker(context.state, &session_id) {
            if worker.lock().expect("worker state lock").tool_session {
                context.fail("not_managed", "Tool sessions do not take control commands");
                return Ok(());
            }
            Some(rpc_during_activity(&worker, prompt.clone(), activity).await?)
        } else {
            None
        }
    };
    let response = if let Some(response) = live_response {
        response
    } else {
        match crate::cli::server_daemon::idle_unloaded_main(context.state, &session_id) {
            Ok(true) => match crate::cli::server_daemon::ensure_session_loaded(context.state, &session_id).await {
                Ok(worker) => {
                    let activity = crate::cli::server_daemon::lock_session_activity().await;
                    rpc_during_activity(&worker, prompt, activity).await?
                }
                Err(error) => {
                    eprintln!(
                        "pi server: waking {} for message failed: {error:?}",
                        session_id.to_utf8_lossy()
                    );
                    context.fail("not_managed", "Session is not owned by this server");
                    return Ok(());
                }
            },
            Ok(false) => {
                context.fail("not_managed", "Session is not owned by this server");
                return Ok(());
            }
            Err(error) => {
                eprintln!(
                    "pi server: checking wake for {} failed: {error:?}",
                    session_id.to_utf8_lossy()
                );
                context.fail("not_managed", "Session is not owned by this server");
                return Ok(());
            }
        }
    };
    if response.get("success").and_then(JsValue::as_bool) != Some(true) {
        let error = response.get("error").and_then(JsValue::as_string).cloned();
        context.fail(
            "prompt_failed",
            error.unwrap_or_else(|| "The worker refused the message".into()),
        );
        return Ok(());
    }
    context.respond(JsValue::object([("sessionId", JsValue::String(session_id))]));
    Ok(())
}

/// Stops the worker cleanly and reopens its session. A clean stop is not a crash, so repeated
/// restarts never reach the crash-restart limit.
pub async fn handle_restart_session(context: &CommandContext<'_>) -> Result<(), JsString> {
    let Some((session_id, worker)) = owned_session_worker(context) else {
        return Ok(());
    };
    end_worker(&worker, context.state).await?;
    if let Err(error) = reopen_owned_session(context.state, &session_id, None).await {
        context.fail(
            "restart_failed",
            js_format!("Session {} did not reopen: {}", session_id, error),
        );
        return Ok(());
    }
    context.publish_updates();
    let session = find_session_summary(context.state, &session_id)?.map_or(JsValue::Null, JsValue::Object);
    context.respond(JsValue::object([("session", session)]));
    Ok(())
}
