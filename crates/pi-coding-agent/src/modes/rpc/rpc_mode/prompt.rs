//! RPC `prompt`: acknowledges after preflight and reports failures that happen before it.

use super::*;

pub(super) fn start_prompt(
    state: &Arc<RpcState>,
    id: Option<JsValue>,
    message: JsString,
    images: Option<Vec<pi_ai::types::ImageContent>>,
    streaming_behavior: Option<StreamingBehavior>,
    source: InputSource,
) {
    state.commands_in_flight.fetch_add(1, Ordering::SeqCst);
    let session = state.current_session();
    let preflight_succeeded = Arc::new(AtomicBool::new(false));
    let options = PromptOptions {
        images,
        streaming_behavior,
        source: Some(source),
        preflight_result: Some(acknowledge_prompt_on_preflight(
            state,
            id.clone(),
            Arc::clone(&preflight_succeeded),
        )),
        ..PromptOptions::default()
    };

    let task_state = Arc::downgrade(state);
    let error_state = task_state.clone();
    let error_flag = Arc::clone(&preflight_succeeded);
    let error_id = id;
    tokio::task::spawn_local(async move {
        if let Err(error) = session.prompt(&message, options).await
            && !error_flag.load(Ordering::SeqCst)
            && let Some(_state) = error_state.upgrade()
        {
            write_prompt_failure(error_id, CallbackError::from(error));
        }
        if let Some(state) = task_state.upgrade() {
            state.commands_in_flight.fetch_sub(1, Ordering::SeqCst);
            check_shutdown_requested(&state).await;
        }
    });
}

/// Writes the prompt success response once preflight passes and marks it so a later failure is not reported.
fn acknowledge_prompt_on_preflight(
    state: &Arc<RpcState>,
    id: Option<JsValue>,
    preflight_succeeded: Arc<AtomicBool>,
) -> crate::core::agent_session::PromptPreflightCallback {
    let preflight_state = Arc::downgrade(state);
    Arc::new(move |did_succeed| {
        if !did_succeed {
            return;
        }
        preflight_succeeded.store(true, Ordering::SeqCst);
        if let Some(_state) = preflight_state.upgrade() {
            write_json_line(&input::response(
                id.clone(),
                Some(JsValue::String("prompt".into())),
                true,
                None,
            ));
        }
    })
}

fn write_prompt_failure(error_id: Option<JsValue>, error: CallbackError) {
    let thrown = match error.thrown_value() {
        pi_js_compat::abort::AbortReason::Error(error) | pi_js_compat::abort::AbortReason::DomException(error) => {
            error.value()
        }
        pi_js_compat::abort::AbortReason::Value(value) => value,
    };
    let message = input::property(&thrown, "message")
        .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error))
        .cloned();
    let mut response = input::response(
        error_id,
        Some(JsValue::String("prompt".into())),
        false,
        message.clone().map(|value| ("error", value)),
    );
    if let Some(JsValue::String(message)) = &message {
        insert_login_required(&mut response, message);
    }
    write_json_line(&response);
}
