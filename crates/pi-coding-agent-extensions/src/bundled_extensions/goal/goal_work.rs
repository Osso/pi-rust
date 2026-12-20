//! Coordinates the single outstanding follow-up prompt for an active goal.

use std::collections::HashSet;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use pi_js_compat::js_json::JsString;

use crate::core::extensions::types::{
    ExtensionApi, ExtensionContext, HandlerError, SendUserMessageOptions, UserMessageContent, UserMessageDelivery,
};

pub const GENERIC_GOAL_CONTINUATION: &str =
    "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.";

#[derive(Default)]
struct GoalWorkState {
    pending_starts: HashSet<JsString>,
    ending_runs: HashSet<JsString>,
}

/// Sends one follow-up prompt per session until the run it starts begins.
#[derive(Clone)]
pub struct GoalWorkStarter {
    pi: ExtensionApi,
    state: Arc<Mutex<GoalWorkState>>,
}

impl GoalWorkStarter {
    fn lock_state(&self) -> MutexGuard<'_, GoalWorkState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn claim_start(&self, session_id: &JsString, ctx: &ExtensionContext) -> Result<bool, HandlerError> {
        if crate::core::extensions::types::worker_resume_scheduled(session_id) {
            return Ok(false);
        }
        if self.lock_state().pending_starts.contains(session_id) {
            return Ok(false);
        }
        if ctx.has_pending_messages()? {
            return Ok(false);
        }
        let is_idle = ctx.is_idle()?;
        let mut state = self.lock_state();
        if state.pending_starts.contains(session_id) {
            return Ok(false);
        }
        let is_ending = state.ending_runs.contains(session_id);
        if !is_idle && !is_ending {
            return Ok(false);
        }
        state.pending_starts.insert(session_id.clone());
        Ok(true)
    }

    pub fn new(pi: ExtensionApi) -> Self {
        Self {
            pi,
            state: Arc::new(Mutex::new(GoalWorkState::default())),
        }
    }

    pub fn start(&self, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        let session_id = ctx.session_manager()?.get_session_id();
        if !self.claim_start(&session_id, ctx)? {
            return Ok(());
        }
        self.pi
            .send_user_message(
                UserMessageContent::Text(GENERIC_GOAL_CONTINUATION.into()),
                Some(SendUserMessageOptions {
                    deliver_as: Some(UserMessageDelivery::FollowUp),
                    expand_prompt_templates: None,
                }),
            )
            .map_err(|error| HandlerError::new(error.to_string()))
    }

    pub fn run_started(&self, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        let session_id = ctx.session_manager()?.get_session_id();
        self.lock_state().pending_starts.remove(&session_id);
        Ok(())
    }

    pub async fn run_ending<F>(&self, ctx: &ExtensionContext, handle_agent_end: F) -> Result<(), HandlerError>
    where
        F: Future<Output = Result<(), HandlerError>>,
    {
        let session_id = ctx.session_manager()?.get_session_id().clone();
        self.lock_state().ending_runs.insert(session_id.clone());
        let result = handle_agent_end.await;
        self.lock_state().ending_runs.remove(&session_id);
        result
    }

    pub fn clear_all(&self) {
        let mut state = self.lock_state();
        state.pending_starts.clear();
        state.ending_runs.clear();
    }
}
