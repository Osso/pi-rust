//! Goal continuation retry scheduling.

use pi_js_compat::js_json::JsString;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::task::JoinHandle;

use crate::core::extensions::types::{ExtensionContext, HandlerError};

use super::stale_context::is_stale_context_error;

const EMPTY_RESPONSE_RETRY_DELAY_MS: u64 = 1_000;
const PROVIDER_INITIAL_DELAY_MS: u64 = 30_000;
const PROVIDER_MAX_BACKOFF_MS: u64 = 1_800_000;

#[derive(Clone, Copy)]
pub enum GoalRetry {
    Empty,
    Provider(Option<f64>),
}

pub type StartGoalWork = Arc<dyn Fn(&ExtensionContext) -> Result<(), HandlerError> + Send + Sync>;

pub struct EmptyResponseSchedulingOptions<TGoal> {
    pub start_goal_work: StartGoalWork,
    pub is_same_running_goal: Arc<dyn Fn(ExtensionContext, TGoal) -> Result<bool, HandlerError> + Send + Sync>,
}

struct RetryCancellation(Arc<dyn Fn() + Send + Sync>);

impl Drop for RetryCancellation {
    fn drop(&mut self) {
        (self.0)();
    }
}

#[derive(Clone)]
pub struct EmptyResponseScheduler<TGoal> {
    options: Arc<EmptyResponseSchedulingOptions<TGoal>>,
    timers: Arc<Mutex<HashMap<JsString, JoinHandle<()>>>>,
    next_backoffs: Arc<Mutex<HashMap<JsString, u64>>>,
}

impl<TGoal> EmptyResponseScheduler<TGoal>
where
    TGoal: Clone + Send + Sync + 'static,
{
    pub fn cancel_timer(&self, session_id: &JsString) {
        super::abort_session_timer(&self.timers, session_id);
    }

    pub fn clear_session(&self, session_id: &JsString) {
        self.cancel_timer(session_id);
        self.next_backoffs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }

    pub fn clear_all(&self) {
        super::abort_all_timers(&self.timers);
        self.next_backoffs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    fn retry_delay(&self, session_id: &JsString, retry: GoalRetry) -> u64 {
        let GoalRetry::Provider(reported_delay) = retry else {
            return EMPTY_RESPONSE_RETRY_DELAY_MS;
        };
        let mut backoffs = self
            .next_backoffs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = backoffs.entry(session_id.clone()).or_insert(PROVIDER_INITIAL_DELAY_MS);
        let delay = *next;
        *next = (delay * 2).min(PROVIDER_MAX_BACKOFF_MS);
        reported_delay
            .filter(|ms| ms.is_finite() && *ms > 0.0)
            .map_or(delay, |ms| (ms.ceil() as u64).max(EMPTY_RESPONSE_RETRY_DELAY_MS))
    }

    fn register_cancellation(
        &self,
        ctx: &ExtensionContext,
        session_id: &JsString,
    ) -> Result<RetryCancellation, HandlerError> {
        let scheduler = self.clone();
        let session_id = session_id.clone();
        ctx.register_supervisor_review_cancellation(Arc::new(move || scheduler.clear_session(&session_id)))
            .map(RetryCancellation)
    }

    pub fn schedule(&self, ctx: ExtensionContext, goal: TGoal, retry: GoalRetry) -> Result<u64, HandlerError> {
        let session_id = ctx.session_manager()?.get_session_id();
        self.cancel_timer(&session_id);
        let delay_ms = self.retry_delay(&session_id, retry);
        let mut timers = self.timers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let cancellation = if matches!(retry, GoalRetry::Provider(_)) {
            Some(self.register_cancellation(&ctx, &session_id)?)
        } else {
            None
        };
        let scheduler = self.clone();
        let task_session_id = session_id.clone();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(delay_ms);
        let handle = tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            let ready = scheduler.wait_until_ready(&ctx, &goal).await;
            drop(cancellation);
            if scheduler.claim_expired_timer(&task_session_id) && ready {
                scheduler.start_retry(&ctx);
            }
        });
        timers.insert(session_id, handle);
        Ok(delay_ms)
    }

    fn claim_expired_timer(&self, session_id: &JsString) -> bool {
        let mut timers = self.timers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if timers
            .get(session_id)
            .is_some_and(|timer| timer.id() == tokio::task::id())
        {
            timers.remove(session_id);
            return true;
        }
        false
    }

    async fn wait_until_ready(&self, ctx: &ExtensionContext, goal: &TGoal) -> bool {
        loop {
            let same_goal = match (self.options.is_same_running_goal)(ctx.clone(), goal.clone()) {
                Ok(same_goal) => same_goal,
                Err(error) if is_stale_context_error(&error.to_string()) => return false,
                Err(error) => {
                    crate::utils::uncaught::log_background_error("Goal retry", &error.to_string().into());
                    return false;
                }
            };
            if !same_goal || ctx.has_pending_messages().unwrap_or(false) {
                return false;
            }
            if ctx.is_idle().unwrap_or(false) && !ctx.has_active_retry().unwrap_or(false) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(EMPTY_RESPONSE_RETRY_DELAY_MS)).await;
        }
    }

    fn start_retry(&self, ctx: &ExtensionContext) {
        if let Err(error) = (self.options.start_goal_work)(ctx)
            && !is_stale_context_error(&error.to_string())
        {
            crate::utils::uncaught::log_background_error("Goal retry", &error.to_string().into());
        }
    }
}

/// `createEmptyResponseScheduler`.
pub fn create_empty_response_scheduler<TGoal>(
    options: EmptyResponseSchedulingOptions<TGoal>,
) -> EmptyResponseScheduler<TGoal>
where
    TGoal: Clone + Send + Sync + 'static,
{
    EmptyResponseScheduler {
        options: Arc::new(options),
        timers: Arc::new(Mutex::new(HashMap::new())),
        next_backoffs: Arc::new(Mutex::new(HashMap::new())),
    }
}
