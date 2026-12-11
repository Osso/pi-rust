//! Answers `pi.*` bridge requests from detached Pyrun runners that arrive through the runtime mailbox.

use super::*;

const DETACHED_BRIDGE_NETWORK_DISABLED_ERROR: &str =
    "Pi bridge requests are unavailable: network access is disabled for this session";

pub(super) fn register_detached_pyrun_bridge(
    pi: &ExtensionApi,
    dispatch: PyrunPiRequestDispatcher,
) -> Result<(), HandlerError> {
    pi.on_runtime_mailbox(
        move |event: crate::core::extensions::types::RuntimeMailboxEvent, ctx: ExtensionContext| {
            let dispatch = dispatch.clone();
            Box::pin(async move {
                handle_detached_pyrun_bridge_request(event, ctx, dispatch)
                    .await
                    .map(Some)
            })
                as BoxFuture<
                    'static,
                    Result<Option<crate::core::extensions::types::RuntimeMailboxEventResult>, HandlerError>,
                >
        },
    )?;
    Ok(())
}

async fn handle_detached_pyrun_bridge_request(
    event: crate::core::extensions::types::RuntimeMailboxEvent,
    ctx: ExtensionContext,
    dispatch: PyrunPiRequestDispatcher,
) -> Result<crate::core::extensions::types::RuntimeMailboxEventResult, HandlerError> {
    let Some(request) = super::super::detached_bridge::parse_detached_pyrun_bridge_request(&event.message) else {
        return Ok(crate::core::extensions::types::RuntimeMailboxEventResult { handled: false });
    };
    let control_db_path = ctx
        .control_db_path()?
        .filter(|path| !path.is_empty())
        .ok_or_else(|| HandlerError::new("Detached Pyrun bridge requires the control database"))?;
    let session_path = &event.message.store_ref.session_path;
    // A job that settled after queueing this request can no longer receive a reply.
    if !is_bridge_request_running(&control_db_path, &ctx, &event, &request)? {
        return Ok(crate::core::extensions::types::RuntimeMailboxEventResult { handled: true });
    }
    respond_to_detached_pyrun_bridge_request(
        &control_db_path,
        &ctx,
        &dispatch,
        &request,
        session_path,
        &event.message.recipient,
    )
    .await?;
    Ok(crate::core::extensions::types::RuntimeMailboxEventResult { handled: true })
}

/// True while the request's job runs, false once it settled; stale or foreign requests fail.
fn is_bridge_request_running(
    control_db_path: &JsString,
    ctx: &ExtensionContext,
    event: &crate::core::extensions::types::RuntimeMailboxEvent,
    request: &super::super::detached_bridge::DetachedPyrunBridgeRequest,
) -> Result<bool, HandlerError> {
    use super::super::detached_bridge::{
        BridgeRequestState, ValidateDetachedPyrunBridgeRequestInput, read_bridge_request_state,
    };
    let state = read_bridge_request_state(&ValidateDetachedPyrunBridgeRequestInput {
        control_db_path,
        message: &event.message,
        request,
        session_path: &event.message.store_ref.session_path,
        supervisor_session_id: &ctx.session_manager()?.get_session_id(),
    })
    .map_err(HandlerError::new)?;
    match state {
        BridgeRequestState::Running => Ok(true),
        BridgeRequestState::Terminal => Ok(false),
        BridgeRequestState::Invalid => Err(HandlerError::new(
            JsString::from("Detached Pyrun bridge request is stale or foreign: ") + &request.request_id,
        )),
    }
}

async fn respond_to_detached_pyrun_bridge_request(
    control_db_path: &JsString,
    ctx: &ExtensionContext,
    dispatch: &PyrunPiRequestDispatcher,
    request: &super::super::detached_bridge::DetachedPyrunBridgeRequest,
    session_path: &JsString,
    supervisor: &crate::core::session_control_db::RuntimeMailboxAddress,
) -> Result<(), HandlerError> {
    use super::super::detached_bridge::{
        EnqueueDetachedPyrunBridgeResponseInput, enqueue_detached_pyrun_bridge_response,
    };
    let respond = |result, error| {
        enqueue_detached_pyrun_bridge_response(EnqueueDetachedPyrunBridgeResponseInput {
            control_db_path: control_db_path.clone(),
            error,
            request: request.clone(),
            result,
            session_path: session_path.clone(),
            supervisor_address: supervisor.clone(),
        })
        .map_err(HandlerError::new)
    };
    let response = async {
        // A runner started before the restriction must not regain host capabilities through the bridge.
        if ctx.is_network_disabled()? {
            return Err(HandlerError::new(DETACHED_BRIDGE_NETWORK_DISABLED_ERROR));
        }
        let result = dispatch(
            PiRequest {
                method: request.method.clone(),
                params: request.params.clone(),
            },
            ctx.clone(),
            ctx.signal()?,
            request.tool_call_id.as_ref().map(encode_node_utf8),
        )
        .await?;
        respond(result, None)
    }
    .await;
    match response {
        Ok(()) => Ok(()),
        Err(error) => respond(None, Some(error.message)),
    }
}
