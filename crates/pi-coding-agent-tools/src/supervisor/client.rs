//! Supervisor request client (`supervisor/client.ts`).
use std::future::pending;
use std::sync::Arc;
use std::time::Duration;

use pi_ai::request::{BoxFuture, now_millis};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use pi_js_compat::{js_format, node_timers::normalize_timeout_delay};

use crate::core::session_control_db::{
    ControlDbError, SupervisorReplyRoute, SupervisorRequestKind, SupervisorResponse,
};
use crate::supervisor::ensure_running::{
    EnsureSupervisorAvailabilityError, EnsureSupervisorAvailableInput, ensure_supervisor_available,
};
use crate::supervisor::mail::{
    SupervisorAddress, SupervisorReplyWatcher, SupervisorRequestInput, cancel_submitted_supervisor_request,
    submit_supervisor_request, watch_supervisor_replies,
};

#[cfg(target_os = "linux")]
mod project;

pub const SUPERVISOR_REQUEST_CANCELLED_REASON: &str = "Supervisor request cancelled";
pub const DEFAULT_SUPERVISOR_POLL_INTERVAL_MS: f64 = 300.0;
const SUPERVISOR_RESTART_GRACE_MS: f64 = 3.0 * 60_000.0;
const MILLISECONDS_PER_SECOND: f64 = 1_000.0;
const NANOSECONDS_PER_MILLISECOND: f64 = 1_000_000.0;
const NANOSECONDS_PER_SECOND: u32 = 1_000_000_000;

#[derive(Debug, Clone)]
pub struct RequestSupervisorDecisionInput {
    pub control_db_path: JsString,
    pub kind: SupervisorRequestKind,
    pub payload: JsObject,
    pub project_id: JsString,
    pub sender_session_id: JsString,
    pub sender_agent_id: Option<JsString>,
    pub timeout_ms: f64,
    pub signal: Option<AbortSignal>,
}

pub type EnsureSupervisorAvailable = Arc<
    dyn Fn(JsString) -> BoxFuture<'static, Result<SupervisorAddress, EnsureSupervisorAvailabilityError>> + Send + Sync,
>;

#[derive(Clone, Default)]
pub struct SupervisorClientDependencies {
    pub ensure_running: Option<EnsureSupervisorAvailable>,
    pub restart_grace_ms: Option<f64>,
}

fn database_error(error: ControlDbError) -> NativeNodeError {
    NativeNodeError::new("Error", error.message().clone())
}

fn cancelled() -> SupervisorResponse {
    SupervisorResponse::Error {
        reason: SUPERVISOR_REQUEST_CANCELLED_REASON.into(),
    }
}

fn aborted(signal: Option<&AbortSignal>) -> bool {
    signal.is_some_and(AbortSignal::aborted)
}

fn timeout_duration(milliseconds: f64) -> Duration {
    let milliseconds = normalize_timeout_delay(milliseconds);
    let seconds = (milliseconds / MILLISECONDS_PER_SECOND) as u64;
    let nanos =
        ((milliseconds - seconds as f64 * MILLISECONDS_PER_SECOND) * NANOSECONDS_PER_MILLISECOND).round() as u32;
    let carry = if nanos == NANOSECONDS_PER_SECOND { 1 } else { 0 };
    Duration::new(seconds + carry, nanos % NANOSECONDS_PER_SECOND)
}

fn supervisor_not_running_reason(address: &SupervisorAddress) -> JsString {
    js_format!(
        "Supervisor startup failed: the Supervisor session {} is not running",
        address.session_id
    )
}

fn request_deadline(milliseconds: f64) -> Result<String, NativeNodeError> {
    let deadline = now_millis() as f64 + milliseconds;
    pi_js_compat::date::to_iso_string_value(deadline)
        .map_err(|_| NativeNodeError::from_constructor(NativeErrorClass::RangeError, "Invalid time value"))
}

fn failed_reply(message: impl Into<JsString>) -> SupervisorResponse {
    SupervisorResponse::Error { reason: message.into() }
}

fn reply_response(reply: &JsObject) -> Option<&JsValue> {
    reply.get("response")
}

fn is_unexpected_inspection(reply: &JsObject) -> bool {
    reply_response(reply)
        .and_then(JsValue::as_object)
        .and_then(|response| response.get("kind"))
        .and_then(JsValue::as_string)
        .is_some_and(|kind| kind == "inspection")
}

fn not_running_reply_reason(reply: &JsObject) -> Option<JsString> {
    if reply.get("notRunning").and_then(JsValue::as_bool) != Some(true) {
        return None;
    }
    let response = reply_response(reply)?.as_object()?;
    if response.get("kind").and_then(JsValue::as_string)? != "error" {
        return None;
    }
    response.get("reason")?.as_string().cloned()
}

async fn wait_for_restart_grace(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => pending::<()>().await,
    }
}

struct RequestWaitContext<'a> {
    input: &'a RequestSupervisorDecisionInput,
    dependencies: &'a SupervisorClientDependencies,
    supervisor: &'a SupervisorAddress,
    route: &'a SupervisorReplyRoute,
    overall_deadline: tokio::time::Instant,
    not_running_reason: Option<JsString>,
}

async fn resolve_supervisor(
    input: &RequestSupervisorDecisionInput,
    dependencies: &SupervisorClientDependencies,
) -> Result<(SupervisorAddress, Option<JsString>), SupervisorResponse> {
    let ensure_running = dependencies.ensure_running.clone().unwrap_or_else(|| {
        Arc::new(|path| {
            Box::pin(async move {
                ensure_supervisor_available(EnsureSupervisorAvailableInput { control_db_path: path }).await
            })
        })
    });
    match ensure_running(input.control_db_path.clone()).await {
        Ok(address) => Ok((address, None)),
        Err(EnsureSupervisorAvailabilityError::NotRunning(address)) => {
            let reason = supervisor_not_running_reason(&address);
            Ok((address, Some(reason)))
        }
        Err(EnsureSupervisorAvailabilityError::Error(error)) => {
            Err(failed_reply(js_format!("Supervisor startup failed: {}", error.message)))
        }
    }
}

fn response_from_reply(reply: &JsObject) -> Result<SupervisorResponse, NativeNodeError> {
    if is_unexpected_inspection(reply) {
        return Ok(failed_reply("Unexpected session inspection reply"));
    }
    let response =
        reply_response(reply).ok_or_else(|| NativeNodeError::new("Error", "Supervisor reply has no response"))?;
    pi_js_compat::js_json::from_value(response).map_err(|error| NativeNodeError::new("Error", error.to_string()))
}

async fn wait_for_cancellation(signal: Option<&AbortSignal>) {
    match signal {
        Some(signal) => {
            signal.wait().await;
        }
        None => pending::<()>().await,
    }
}

fn cancel_request(
    input: &RequestSupervisorDecisionInput,
    supervisor: &SupervisorAddress,
    route: &SupervisorReplyRoute,
) -> Result<SupervisorResponse, NativeNodeError> {
    cancel_submitted_supervisor_request(
        &input.control_db_path,
        supervisor,
        route,
        &SUPERVISOR_REQUEST_CANCELLED_REASON.into(),
        None,
        &[],
    )
    .map_err(database_error)?;
    Ok(cancelled())
}

fn timed_out_reply(not_running_reason: Option<JsString>) -> SupervisorResponse {
    failed_reply(not_running_reason.unwrap_or_else(|| "Supervisor request timed out".into()))
}

fn restart_grace_expired(not_running_reason: Option<JsString>) -> Result<SupervisorResponse, NativeNodeError> {
    not_running_reason
        .map(failed_reply)
        .ok_or_else(|| NativeNodeError::new("Error", "Supervisor restart grace expired without a not-running reason"))
}

async fn wait_for_request_reply(
    context: RequestWaitContext<'_>,
    mut watcher: SupervisorReplyWatcher,
) -> Result<SupervisorResponse, NativeNodeError> {
    let RequestWaitContext {
        input,
        dependencies,
        supervisor,
        route,
        overall_deadline,
        mut not_running_reason,
    } = context;
    let restart_grace = timeout_duration(dependencies.restart_grace_ms.unwrap_or(SUPERVISOR_RESTART_GRACE_MS));
    let mut restart_deadline = not_running_reason
        .as_ref()
        .map(|_| tokio::time::Instant::now() + restart_grace);
    let mut overall_timeout = Box::pin(tokio::time::sleep_until(overall_deadline));
    let cancellation = wait_for_cancellation(input.signal.as_ref());
    tokio::pin!(cancellation);

    loop {
        tokio::select! {
            biased;
            _ = &mut cancellation => {
                return cancel_request(input, supervisor, route);
            }
            _ = &mut overall_timeout => return Ok(timed_out_reply(not_running_reason)),
            _ = wait_for_restart_grace(restart_deadline) => return restart_grace_expired(not_running_reason),
            reply = watcher.recv() => {
                let reply = reply.ok_or_else(|| NativeNodeError::new("Error", "Supervisor reply watcher stopped"))?;
                let Some(reason) = not_running_reply_reason(&reply) else {
                    return response_from_reply(&reply);
                };
                not_running_reason = Some(reason);
                restart_deadline.get_or_insert_with(|| tokio::time::Instant::now() + restart_grace);
            }
        }
    }
}

pub async fn request_supervisor_decision(
    input: &RequestSupervisorDecisionInput,
) -> Result<SupervisorResponse, NativeNodeError> {
    request_supervisor_decision_with_dependencies(input, &SupervisorClientDependencies::default()).await
}

/// Starts watching for replies, then queues the request; returns the route, watcher and overall deadline.
fn submit_watched_request(
    input: &RequestSupervisorDecisionInput,
    supervisor: &SupervisorAddress,
) -> Result<(SupervisorReplyRoute, SupervisorReplyWatcher, tokio::time::Instant), NativeNodeError> {
    let deadline_at = request_deadline(input.timeout_ms)?;
    let request_id = pi_ai::utils::random_uuid::random_uuid()?;
    let route = SupervisorReplyRoute {
        session_id: input.sender_session_id.clone(),
        agent_id: input.sender_agent_id.clone(),
        request_id: request_id.into(),
        host: None,
    };
    let overall_deadline = tokio::time::Instant::now() + timeout_duration(input.timeout_ms);
    let watcher = watch_supervisor_replies(&input.control_db_path, &route).map_err(database_error)?;
    let request = SupervisorRequestInput {
        deadline_at,
        kind: input.kind,
        payload: input.payload.clone(),
        project_id: input.project_id.clone(),
        reply_to: route.clone(),
    };
    submit_supervisor_request(&input.control_db_path, supervisor, &request).map_err(database_error)?;
    Ok((route, watcher, overall_deadline))
}

/// Optional dependencies; the default resolves the configured Supervisor session.
pub async fn request_supervisor_decision_with_dependencies(
    input: &RequestSupervisorDecisionInput,
    dependencies: &SupervisorClientDependencies,
) -> Result<SupervisorResponse, NativeNodeError> {
    if aborted(input.signal.as_ref()) {
        return Ok(cancelled());
    }
    #[cfg(target_os = "linux")]
    if input.kind != SupervisorRequestKind::ApprovalReview
        && std::env::current_exe().is_ok_and(|exe| exe == std::path::Path::new("/opt/pi-project/pi-rust"))
    {
        return project::request_via_socket("/opt/pi-project/models/supervisor.sock".as_ref(), input).await;
    }
    let (supervisor, not_running_reason) = match resolve_supervisor(input, dependencies).await {
        Ok(resolved) => resolved,
        Err(response) => return Ok(response),
    };
    if aborted(input.signal.as_ref()) {
        return Ok(cancelled());
    }

    let (route, watcher, overall_deadline) = submit_watched_request(input, &supervisor)?;
    wait_for_request_reply(
        RequestWaitContext {
            input,
            dependencies,
            supervisor: &supervisor,
            route: &route,
            overall_deadline,
            not_running_reason,
        },
        watcher,
    )
    .await
}

/// `payload` object key order follows the caller's insertion order.
pub fn advisory_payload(question: &JsString, context: Option<&JsString>) -> JsObject {
    let mut payload = JsObject::new();
    payload.insert("question".into(), JsValue::String(question.clone()));
    if let Some(context) = context {
        payload.insert("context".into(), JsValue::String(context.clone()));
    }
    payload
}

#[cfg(test)]
mod timing_gap_tests {
    use super::*;

    #[test]
    fn supervisor_timing_clips_deadline_and_preserves_invalid_date() {
        let before = now_millis() as f64;
        let deadline = request_deadline(1_234.75).unwrap();
        let after = now_millis() as f64;
        let parsed = pi_js_compat::date::date_parse_utf16(JsString::from(deadline).units());
        assert!(
            parsed >= before + 1234.0 && parsed <= after + 1234.0,
            "{parsed} not within {before}..{after} plus 1234"
        );
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 9e15] {
            let error = request_deadline(invalid).unwrap_err();
            assert_eq!(error.name, "RangeError");
            assert_eq!(error.message, "Invalid time value");
        }
    }
}
