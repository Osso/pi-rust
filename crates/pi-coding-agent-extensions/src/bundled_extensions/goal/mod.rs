//! Port of `packages/coding-agent/extensions/goal/src/*.ts`.

pub mod completion_scheduling;
pub mod empty_response_scheduling;
pub mod error_status_scheduling;
pub mod goal_agent_end;
pub mod goal_agent_end_scheduling;
pub mod goal_args;
pub mod goal_idle_selection;
pub mod goal_objective;
pub mod goal_parsing;
pub mod goal_presentation;
pub mod goal_review_evidence;
pub mod goal_scheduling;
pub mod goal_state;
pub mod goal_tool;
pub mod goal_turn;
pub mod goal_types;
pub mod goal_work;
pub mod index;
pub mod mission;
pub mod rendering;
pub mod stale_context;
pub mod supervisor_review;
pub mod wait_countdown;
pub mod wait_status;

pub use index::{goal_extension_factory, install_goal_extension};

use crate::core::extensions::ExtensionRegistry;
use pi_js_compat::js_json::JsString;

/// Registers `<first-party:goal>` with default options.
pub fn register(registry: &mut ExtensionRegistry) {
    registry.register(
        "<first-party:goal>",
        goal_extension_factory(goal_types::GoalExtensionOptions::default()),
    );
}

type SessionTimers = std::sync::Mutex<std::collections::HashMap<JsString, tokio::task::JoinHandle<()>>>;

/// Removes one session's timer under the lock, then aborts it after the lock is released.
fn abort_session_timer(timers: &SessionTimers, session_id: &JsString) {
    let timer = timers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(session_id);
    if let Some(timer) = timer {
        timer.abort();
    }
}

/// Drains and aborts every timer while holding the lock.
fn abort_all_timers(timers: &SessionTimers) {
    let mut timers = timers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for (_, timer) in timers.drain() {
        timer.abort();
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
