//! Port of `packages/coding-agent/src/supervisor/request-evaluation.ts`.

use std::sync::{Arc, Mutex};

use pi_ai::request::{BoxFuture, ProviderRequestOptions, SimpleStreamOptions, StreamOptions, now_millis};
use pi_ai::types::{
    AssistantContent, AssistantMessage, CacheRetention, Model, ProviderEnv, ProviderHeaders, StopReason, ThinkingLevel,
};
use pi_coding_agent_settings::core::settings_manager::{Settings, SettingsManager, SettingsManagerCreateOptions};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_js_compat::{js_format, js_json};

use crate::core::codex_quota_fallback::{CODEX_FALLBACK_PROVIDERS, is_quota_exhaustion_error};
use crate::core::extensions::types::{CustomMessageContent, CustomMessagePayload};
use crate::core::model_registry::{ModelRegistry, ResolvedRequestAuth};
use crate::core::provider_attribution::merge_provider_attribution_headers;
use crate::core::session_control_db::{
    ControlDbError, SupervisorReplyRoute, SupervisorRequest, SupervisorRequestKind, SupervisorRequestStatus,
    SupervisorResponse, complete_supervisor_request, read_supervisor_request,
};
use crate::supervisor::mail::send_supervisor_reply;
use crate::supervisor::service::{
    RunSupervisorRequestInput, SupervisorEvaluator, SupervisorInstructionReviewDecision,
    build_supervisor_instruction_review_context, parse_supervisor_instruction_review_decision,
    parse_supervisor_response, run_supervisor_request, supervisor_instruction_rejection_feedback,
};

pub const GENERIC_GOAL_CONTINUATION: &str =
    "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.";
const SUPERVISOR_MODEL_ID: &str = "gpt-6.1-sol";
type InstructionReviewAuth = (Option<JsString>, Option<ProviderHeaders>, Option<ProviderEnv>);

pub type SupervisorInstructionEvaluator =
    Arc<dyn Fn(JsString, AbortSignal) -> BoxFuture<'static, Result<Option<JsValue>, JsString>> + Send + Sync>;
pub type SupervisorInstructionReviewer = Arc<
    dyn Fn(JsString, AbortSignal) -> BoxFuture<'static, Result<Option<SupervisorInstructionReviewDecision>, JsString>>
        + Send
        + Sync,
>;
pub type SupervisorFeedbackSender =
    Arc<dyn Fn(CustomMessagePayload) -> Option<BoxFuture<'static, Result<(), JsString>>> + Send + Sync>;

/// Creates the stateless instruction evaluator for the configured Supervisor model or its authenticated fallbacks.
pub fn create_supervisor_instruction_evaluator(
    model_registry: Arc<ModelRegistry>,
    agent_dir: JsString,
    cwd: JsString,
) -> Result<SupervisorInstructionEvaluator, JsString> {
    let models = require_supervisor_models(&model_registry, &agent_dir)?;
    let settings = Arc::new(Mutex::new(create_instruction_review_settings_manager()));
    Ok(build_instruction_evaluator(model_registry, models, settings, cwd))
}

fn build_instruction_evaluator(
    model_registry: Arc<ModelRegistry>,
    models: Vec<Model>,
    settings: Arc<Mutex<SettingsManager>>,
    cwd: JsString,
) -> SupervisorInstructionEvaluator {
    Arc::new(move |instructions, signal| {
        Box::pin(evaluate_instruction_with_fallbacks(
            model_registry.clone(),
            models.clone(),
            settings.clone(),
            cwd.clone(),
            instructions,
            signal,
        ))
    })
}

async fn evaluate_instruction_with_fallbacks(
    model_registry: Arc<ModelRegistry>,
    models: Vec<Model>,
    settings: Arc<Mutex<SettingsManager>>,
    cwd: JsString,
    instructions: JsString,
    signal: AbortSignal,
) -> Result<Option<JsValue>, JsString> {
    for model in models {
        if signal.aborted() {
            return Ok(None);
        }
        let response =
            stream_instruction_review(&model, &model_registry, &settings, &cwd, &instructions, signal.clone()).await?;
        if signal.aborted() {
            return Ok(None);
        }
        if !is_quota_exhaustion_error(&response) {
            return Ok(read_instruction_review_text(&response).map(JsValue::String));
        }
    }
    Ok(None)
}

fn require_supervisor_models(registry: &ModelRegistry, agent_dir: &JsString) -> Result<Vec<Model>, JsString> {
    let model_settings = SettingsManager::create(
        agent_dir,
        Some(agent_dir),
        SettingsManagerCreateOptions { project_trusted: None },
    )
    .map_err(|error| error.message().clone())?;
    // An empty setting uses the default models.
    if let Some(configured) = model_settings.get_supervisor_model().filter(|model| !model.is_empty()) {
        return require_configured_supervisor_model(registry, configured);
    }

    let providers = codex_supervisor_providers();
    let models = find_authenticated_supervisor_models(registry, &providers)?;
    if models.is_empty() {
        return Err(js_format!(
            "Pi Supervisor requires {} on an authenticated provider: {}",
            SUPERVISOR_MODEL_ID,
            providers.join(", ")
        ));
    }
    Ok(models)
}

fn codex_supervisor_providers() -> Vec<&'static str> {
    let fallbacks = CODEX_FALLBACK_PROVIDERS
        .iter()
        .find_map(|(provider, fallback)| (*provider == "openai-codex").then_some(*fallback))
        .unwrap_or_default();
    std::iter::once("openai-codex")
        .chain(fallbacks.iter().copied())
        .collect()
}

fn find_authenticated_supervisor_models(registry: &ModelRegistry, providers: &[&str]) -> Result<Vec<Model>, JsString> {
    providers
        .iter()
        .filter_map(|provider| {
            let model = registry.find(*provider, SUPERVISOR_MODEL_ID)?;
            match registry.has_configured_auth(&model) {
                Ok(true) => Some(Ok(model)),
                Ok(false) => None,
                Err(error) => Some(Err(error.message)),
            }
        })
        .collect()
}

fn require_configured_supervisor_model(
    registry: &ModelRegistry,
    configured: &JsString,
) -> Result<Vec<Model>, JsString> {
    let model = configured.find("/").filter(|slash| *slash > 0).and_then(|slash| {
        registry.find(
            configured.slice(0, slash),
            configured.slice(slash + 1, configured.len()),
        )
    });
    let Some(model) = model else {
        return Err(configured_model_error(configured));
    };
    if !registry.has_configured_auth(&model).map_err(|error| error.message)? {
        return Err(configured_model_error(configured));
    }
    Ok(vec![model])
}

fn configured_model_error(configured: &JsString) -> JsString {
    js_format!(
        "Pi Supervisor supervisorModel \"{}\" is not an authenticated provider/modelId",
        configured
    )
}

fn create_instruction_review_settings_manager() -> SettingsManager {
    let mut settings = Settings::new();
    settings.insert("approvalPolicy".into(), JsValue::String("auto-approve".into()));
    settings.insert("approvalPreset".into(), JsValue::String("auto-approve".into()));
    settings.insert("sandboxProfile".into(), JsValue::String("full-access".into()));
    SettingsManager::in_memory(settings, SettingsManagerCreateOptions { project_trusted: None })
}

async fn stream_instruction_review(
    model: &Model,
    registry: &ModelRegistry,
    settings: &Mutex<SettingsManager>,
    cwd: &JsString,
    instructions: &JsString,
    signal: AbortSignal,
) -> Result<AssistantMessage, JsString> {
    let auth = registry
        .get_api_key_and_headers(model)
        .await
        .map_err(|error| error.message)?;
    let options = {
        let settings = settings.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        build_instruction_review_stream_options(model, cwd, &settings, auth, signal)?
    };
    let context = build_supervisor_instruction_review_context(instructions, now_millis() as f64);
    pi_ai::compat::stream_simple(model.clone(), context, options)
        .map_err(|error| error.message)?
        .result()
        .await
        .map_err(|error| error.message().clone())
}

fn build_instruction_review_stream_options(
    model: &Model,
    cwd: &JsString,
    settings: &SettingsManager,
    auth: ResolvedRequestAuth,
    signal: AbortSignal,
) -> Result<SimpleStreamOptions, JsString> {
    let request = build_instruction_review_request_options(model, settings, auth, signal)?;
    let websocket_timeout = settings
        .get_websocket_connect_timeout_ms()
        .map_err(|error| error.message().clone())?
        .map(|timeout| timeout as f64);
    Ok(SimpleStreamOptions {
        reasoning: Some(ThinkingLevel::Low),
        stream: StreamOptions {
            cwd: Some(cwd.clone()),
            request,
            cache_retention: Some(CacheRetention::None),
            websocket_connect_timeout_ms: websocket_timeout,
            ..Default::default()
        },
        ..Default::default()
    })
}

fn build_instruction_review_request_options(
    model: &Model,
    settings: &SettingsManager,
    auth: ResolvedRequestAuth,
    signal: AbortSignal,
) -> Result<ProviderRequestOptions, JsString> {
    let (api_key, headers, env) = request_auth_parts(auth)?;
    let retry = settings.get_provider_retry_settings();
    let timeout_ms = instruction_review_timeout_ms(settings, retry.timeout_ms)?;
    Ok(ProviderRequestOptions {
        api_key,
        env,
        headers: merge_provider_attribution_headers(model, settings, None, &[headers]),
        max_retries: retry.max_retries,
        max_retry_delay_ms: Some(retry.max_retry_delay_ms),
        signal: Some(signal),
        timeout_ms: Some(timeout_ms),
        ..Default::default()
    })
}

fn request_auth_parts(auth: ResolvedRequestAuth) -> Result<InstructionReviewAuth, JsString> {
    match auth {
        ResolvedRequestAuth::Ok { api_key, headers, env } => Ok((api_key, headers, env)),
        ResolvedRequestAuth::Err { error } => Err(error),
    }
}

fn instruction_review_timeout_ms(settings: &SettingsManager, retry_timeout_ms: Option<f64>) -> Result<f64, JsString> {
    let idle_timeout_ms = settings
        .get_http_idle_timeout_ms()
        .map_err(|error| error.message().clone())?;
    let effective_idle_timeout_ms = if idle_timeout_ms == 0 {
        i32::MAX as f64
    } else {
        idle_timeout_ms as f64
    };
    Ok(retry_timeout_ms.unwrap_or(effective_idle_timeout_ms))
}

fn read_instruction_review_text(message: &AssistantMessage) -> Option<JsString> {
    if message.stop_reason != StopReason::Stop {
        return None;
    }
    let text = JsString::join(
        message.content.iter().filter_map(|part| match part {
            AssistantContent::Text(text) => Some(&text.text),
            _ => None,
        }),
        "",
    );
    (!text.is_empty()).then_some(text)
}

pub fn create_supervisor_instruction_reviewer(
    evaluate: SupervisorInstructionEvaluator,
) -> SupervisorInstructionReviewer {
    Arc::new(move |instructions, signal| {
        if signal.aborted() {
            return Box::pin(async { Ok(None) });
        }
        let evaluation = evaluate(instructions, signal);
        Box::pin(async move {
            Ok(evaluation
                .await?
                .as_ref()
                .and_then(parse_supervisor_instruction_review_decision))
        })
    })
}

/// Applies the stateless veto to a parsed goal-review response and sends policy feedback when needed.
pub async fn apply_supervisor_instruction_veto(
    request: &SupervisorRequest,
    raw_response: JsValue,
    send_feedback: &SupervisorFeedbackSender,
    review: &SupervisorInstructionReviewer,
    signal: AbortSignal,
) -> Result<JsValue, JsString> {
    let Some((instructions, reason)) = reviewable_instruction(request, &raw_response) else {
        return Ok(raw_response);
    };
    let decision = match review(instructions.clone(), signal.clone()).await {
        Ok(decision) => decision,
        Err(error) if signal.aborted() => return Err(error),
        Err(_) => {
            append_instruction_review_failure(send_feedback, "evaluation_error").await?;
            return Ok(continue_response(GENERIC_GOAL_CONTINUATION.into(), reason));
        }
    };
    if signal.aborted() {
        return Err("Supervisor instruction review aborted".into());
    }
    apply_instruction_review_decision(send_feedback, decision, instructions, reason).await
}

fn reviewable_instruction(request: &SupervisorRequest, raw_response: &JsValue) -> Option<(JsString, JsString)> {
    if !matches!(
        request.kind,
        SupervisorRequestKind::GoalIdleReview | SupervisorRequestKind::GoalCompletionReview
    ) {
        return None;
    }
    match parse_supervisor_response(request.kind, raw_response) {
        Some(SupervisorResponse::Continue { instructions, reason }) if instructions != GENERIC_GOAL_CONTINUATION => {
            Some((instructions, reason))
        }
        _ => None,
    }
}

async fn apply_instruction_review_decision(
    send_feedback: &SupervisorFeedbackSender,
    decision: Option<SupervisorInstructionReviewDecision>,
    instructions: JsString,
    reason: JsString,
) -> Result<JsValue, JsString> {
    match decision {
        Some(SupervisorInstructionReviewDecision::Accept) => Ok(continue_response(instructions, reason)),
        Some(SupervisorInstructionReviewDecision::Reject(rejection)) => {
            append_instruction_policy_feedback(
                send_feedback,
                supervisor_instruction_rejection_feedback(rejection),
                js_json!({"reason":rejection}),
            )
            .await?;
            Ok(continue_response(GENERIC_GOAL_CONTINUATION.into(), reason))
        }
        None => {
            append_instruction_review_failure(send_feedback, "invalid_response").await?;
            Ok(continue_response(GENERIC_GOAL_CONTINUATION.into(), reason))
        }
    }
}

fn continue_response(instructions: JsString, reason: JsString) -> JsValue {
    JsValue::object([
        ("instructions", JsValue::String(instructions)),
        ("kind", JsValue::String("continue".into())),
        ("reason", JsValue::String(reason)),
    ])
}

async fn append_instruction_review_failure(
    send_feedback: &SupervisorFeedbackSender,
    failure: &'static str,
) -> Result<(), JsString> {
    append_instruction_policy_feedback(
        send_feedback,
        js_format!(
            "Policy gate failure: {}. Non-generic instructions were suppressed.",
            failure
        ),
        js_json!({"failure": failure}),
    )
    .await
}

async fn append_instruction_policy_feedback(
    send_feedback: &SupervisorFeedbackSender,
    content: JsString,
    details: JsValue,
) -> Result<(), JsString> {
    let message = CustomMessagePayload {
        custom_type: "supervisor_policy_feedback".into(),
        content: CustomMessageContent::Text(content),
        display: false,
        details: Some(details),
    };
    if let Some(send) = send_feedback(message) {
        send.await?;
    }
    Ok(())
}

/// Evaluates a claimed request, stores an error response on failure, and replies to its asking runtime.
pub async fn evaluate_and_complete_supervisor_request(
    control_db_path: &JsString,
    request: SupervisorRequest,
    evaluate: SupervisorEvaluator,
    supervisor_session_id: &JsString,
) -> Result<(), ControlDbError> {
    record_supervisor_request_outcome(control_db_path, &request, evaluate).await?;
    reply_to_finished_supervisor_request(control_db_path, request.id, supervisor_session_id)
}

/// Sends a completed or escalated request's stored response to the runtime that asked, if it has a route.
pub fn reply_to_finished_supervisor_request(
    control_db_path: &JsString,
    request_id: i64,
    supervisor_session_id: &JsString,
) -> Result<(), ControlDbError> {
    let Some(completed) = read_supervisor_request(control_db_path, request_id)? else {
        return Ok(());
    };
    if !matches!(
        completed.status,
        SupervisorRequestStatus::Completed | SupervisorRequestStatus::Escalated
    ) {
        return Ok(());
    }
    send_stored_response(control_db_path, completed, supervisor_session_id)
}

/// Sends the response that a request already has to the runtime that asked, if it has a route.
pub(super) fn send_stored_response(
    control_db_path: &JsString,
    request: SupervisorRequest,
    supervisor_session_id: &JsString,
) -> Result<(), ControlDbError> {
    let (Some(response), Some(reply_to)) = (request.response, request.reply_to) else {
        return Ok(());
    };
    let route = js_json::from_value::<SupervisorReplyRoute>(&reply_to)
        .map_err(|error| ControlDbError::new(error.to_string()))?;
    let request_kind = js_json::to_value(&request.kind).map_err(|error| ControlDbError::new(error.to_string()))?;
    let answered_by = response.get("answeredBy").cloned();
    let mut reply = JsObject::new();
    reply.insert("requestKind".into(), request_kind);
    reply.insert("response".into(), response);
    if let Some(answered_by) = answered_by {
        reply.insert("answeredBy".into(), answered_by);
    }
    send_supervisor_reply(control_db_path, supervisor_session_id, &route, &reply)?;
    Ok(())
}

async fn record_supervisor_request_outcome(
    control_db_path: &JsString,
    request: &SupervisorRequest,
    evaluate: SupervisorEvaluator,
) -> Result<(), ControlDbError> {
    let input = RunSupervisorRequestInput {
        control_db_path: control_db_path.clone(),
        evaluate,
        request: request.clone(),
        poll_interval_ms: None,
    };
    if let Err(error) = run_supervisor_request(input).await {
        complete_supervisor_request_after_error(control_db_path, request, &error)?;
    }
    Ok(())
}

fn complete_supervisor_request_after_error(
    control_db_path: &JsString,
    request: &SupervisorRequest,
    error: &ControlDbError,
) -> Result<(), ControlDbError> {
    if read_supervisor_request_is_cancelled(control_db_path, request.id)? {
        return Ok(());
    }
    let claim_token = request
        .claim_token
        .as_ref()
        .ok_or_else(|| ControlDbError::new(format!("Supervisor request {} has no claim token", request.id)))?;
    let response = JsValue::object([
        ("kind", JsValue::String("error".into())),
        ("reason", JsValue::String(error.message().clone())),
    ]);
    if let Err(completion_error) = complete_supervisor_request(control_db_path, request.id, claim_token, &response) {
        if read_supervisor_request_is_cancelled(control_db_path, request.id)? {
            return Ok(());
        }
        return Err(completion_error);
    }
    Ok(())
}

fn read_supervisor_request_is_cancelled(control_db_path: &JsString, request_id: i64) -> Result<bool, ControlDbError> {
    Ok(read_supervisor_request(control_db_path, request_id)?
        .is_some_and(|request| request.status == SupervisorRequestStatus::Cancelled))
}
