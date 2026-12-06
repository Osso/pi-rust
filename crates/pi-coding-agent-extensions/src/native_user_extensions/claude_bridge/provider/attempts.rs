//! Query attempt helpers: SDK message recording, prompt-capture failure reports, session persistence and quota-rejection replay.

use super::*;

pub(super) fn record_sdk_message(kind: &JsString, frame: &JsValue) -> Result<(), CallbackError> {
    // The SDK handles these frames internally; consumeQuery records only yielded messages.
    let internal = [
        "control_request",
        "control_response",
        "control_cancel_request",
        "keep_alive",
        "transcript_mirror",
    ];
    let host_only = kind == "system"
        && string(frame, "subtype") == "session_state_changed"
        && frame.get("sdk_host_only").and_then(JsValue::as_bool) == Some(true);
    if host_only || internal.iter().any(|name| kind == *name) {
        return Ok(());
    }
    if let Some(path) = std::env::var_os("CLAUDE_BRIDGE_RECORD_STREAM").filter(|path| !path.is_empty()) {
        super::super::logging::append_line(Path::new(&path), frame)?;
    }
    Ok(())
}

fn prompt_capture_diagnostic_data(
    bridge: &BridgeProvider,
    context: &Context,
    is_reentrant: bool,
    error: &CallbackError,
) -> pi_js_compat::js_json::JsObject {
    let mut data = pi_js_compat::js_json::JsObject::new();
    data.insert(
        "promptChars".into(),
        JsValue::Number(context.system_prompt.as_ref().map_or(0, JsString::len) as f64),
    );
    data.insert(
        "knownKeys".into(),
        JsValue::Number(
            bridge
                .captures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .known_count() as f64,
        ),
    );
    data.insert(
        "reentrantUserQuery".into(),
        JsValue::Bool(
            is_reentrant
                && matches!(context.messages.last(), Some(pi_ai::types::Message::User(_)))
                && recent_tool_result_ids(context).is_empty(),
        ),
    );
    data.insert("error".into(), JsValue::String(error.message.clone()));
    data
}

fn report_prompt_capture_failure(
    bridge: &BridgeProvider,
    context: &Context,
    is_reentrant: bool,
    error: CallbackError,
) -> CallbackError {
    if !error.message.starts_with("prompt-capture:") {
        return error;
    }
    let diagnostic = bridge.logs.as_ref().map_err(std::clone::Clone::clone).and_then(|logs| {
        logs.diag(
            "prompt_capture_unresolved",
            prompt_capture_diagnostic_data(bridge, context, is_reentrant, &error),
        )
    });
    match diagnostic {
        Ok(()) => error,
        Err(log_error) => log_error,
    }
}

pub(super) fn persist_query_session(
    bridge: &BridgeProvider,
    actor: &mut QueryActor,
    key: &JsString,
    cwd: &Path,
    preserve_shared_session: bool,
    failed: bool,
) -> Result<(), CallbackError> {
    let aborted = actor.decoder.output.stop_reason == StopReason::Aborted;
    if actor.native_session.is_none() && !aborted {
        return Ok(());
    }
    let mut sessions = bridge
        .sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let store = sessions.as_mut().map_err(|error| error.clone())?;
    if let Some(native_id) = &actor.native_session {
        if preserve_shared_session {
            store.delete_ephemeral(key, native_id, cwd)?;
        } else {
            store.complete(key, native_id.clone(), actor.latest_cursor, cwd)?;
        }
    }
    if actor.missed_steer {
        store.mark_rebuild(key, false);
    }
    if failed {
        store.mark_rebuild(key, true);
    }
    actor.native_session = None;
    Ok(())
}

fn record_query_attempt_auth(launch: &LaunchOptions, actor: &QueryActor, attempt: &Result<(), CallbackError>) {
    let Some(profile) = launch.cli_debug.as_ref().and_then(|debug| debug.profile.as_ref()) else {
        return;
    };
    let error = actor
        .decoder
        .output
        .error_message
        .as_ref()
        .or_else(|| attempt.as_ref().err().map(|error| &error.message));
    super::super::auth_trace::record(profile, "settled", Some("isolated"));
    if let Some(error) = error {
        super::super::auth_trace::record_failure(profile, error);
    }
}

fn can_replay_quota_rejection(actor: &QueryActor, options: &SimpleStreamOptions) -> bool {
    if actor.quota_retry_profile.is_none() || actor.decoder.has_started() || actor.stop.aborted() {
        return false;
    }
    !options
        .stream
        .request
        .signal
        .as_ref()
        .is_some_and(pi_js_compat::abort::AbortSignal::aborted)
}

async fn prepare_quota_retry_launch(
    bridge: &BridgeProvider,
    actor: &mut QueryActor,
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    cwd: &Path,
    previous_launch: &LaunchOptions,
) -> Result<LaunchOptions, CallbackError> {
    let session_key = options.stream.session_id.clone().unwrap_or_else(|| "(none)".into());
    let is_reentrant = actor.is_reentrant;
    bridge
        .logs
        .as_ref()
        .map_err(std::clone::Clone::clone)?
        .debug("provider: quota rejection before output, serving the request on the next account")?;
    persist_query_session(
        bridge,
        actor,
        &session_key,
        cwd,
        previous_launch.preserve_shared_session,
        false,
    )?;
    actor.reset_for_quota_retry(context);
    let launch = bridge
        .prepare_launch(model, context, options, cwd.to_path_buf())
        .await
        .map_err(|error| report_prompt_capture_failure(bridge, context, is_reentrant, error))?;
    actor.quota_failed = false;
    Ok(launch)
}

pub(super) async fn run_with_quota_replay(
    bridge: &BridgeProvider,
    actor: &mut QueryActor,
    model: &Model,
    context: &Context,
    options: &SimpleStreamOptions,
    cwd: &Path,
    initial_launch: Result<LaunchOptions, CallbackError>,
) -> (Result<(), CallbackError>, bool) {
    let is_reentrant = actor.is_reentrant;
    let mut launch = match initial_launch {
        Ok(launch) => launch,
        Err(error) => {
            return (
                Err(report_prompt_capture_failure(bridge, context, is_reentrant, error)),
                false,
            );
        }
    };

    loop {
        let attempt = actor.run(&launch, context, options).await;
        record_query_attempt_auth(&launch, actor, &attempt);
        if !can_replay_quota_rejection(actor, options) {
            return (attempt, launch.preserve_shared_session);
        }
        launch = match prepare_quota_retry_launch(bridge, actor, model, context, options, cwd, &launch).await {
            Ok(launch) => launch,
            Err(error) => return (Err(error), launch.preserve_shared_session),
        };
    }
}
