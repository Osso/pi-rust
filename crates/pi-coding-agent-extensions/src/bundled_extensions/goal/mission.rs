//! User-owned continuous missions that are restored from session history.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use pi_js_compat::js_json::{JsObject, JsString, JsValue as Value};

use crate::core::extensions::types::{
    BoxFuture, ExtensionApi, ExtensionCommandContext, ExtensionContext, HandlerError, NotifyType,
};
use crate::core::footer_data_provider::ExtensionStatus;
use crate::core::readonly_session_manager::ReadonlySessionManager;

use super::goal_presentation::goal_footer_status;
use super::goal_state::{
    USER_PAUSE_REASON, clear_goal, create_goal, load_or_migrate_active_goal, load_or_migrate_goal, pause_goal,
    save_goal,
};
use super::goal_types::Goal;
use super::goal_work::GoalWorkStarter;
use pi_js_compat::string::split_js_whitespace;

const MISSION_ENTRY_TYPE: &str = "mission";
const MISSION_PAUSE_REASON: &str = "Mission paused by user.";
const IMPROVEMENT_OBJECTIVE: &str = "Continuously improve this repository. Fix bugs, improve readability, and refactor without separate approval. Preserve intended behavior. Before adding a feature or changing intended behavior, use ask_questions to get user approval.";
pub const MISSION_GOAL_COMPLETION_REJECTED: &str = "Mission goals are continuous; only the user stops a mission.";

#[derive(Debug, Clone, PartialEq)]
struct Mission {
    objective: JsString,
    paused_at: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MissionSessionKey {
    session_id: JsString,
    session_file: Option<JsString>,
}

#[derive(Debug, Clone, Default)]
struct SessionMissionState {
    hydrated: bool,
    version: u64,
    mission: Option<Mission>,
}

/// Owns in-memory mission state for each session and its persisted history entries.
#[derive(Clone, Default)]
pub struct MissionController {
    sessions: Arc<Mutex<HashMap<MissionSessionKey, SessionMissionState>>>,
}

fn parse_mission(data: Option<&Value>) -> Option<Mission> {
    let Value::Object(record) = data? else {
        return None;
    };
    let objective = record.get("objective")?.as_string()?.trim();
    if objective.is_empty() {
        return None;
    }
    Some(Mission {
        objective,
        paused_at: record.get("pausedAt").and_then(Value::as_string).cloned(),
    })
}

fn mission_entry_data(mission: Option<&Mission>) -> Value {
    let mut data = JsObject::new();
    if let Some(mission) = mission {
        data.insert("objective".into(), Value::String(mission.objective.clone()));
        if let Some(paused_at) = &mission.paused_at {
            data.insert("pausedAt".into(), Value::String(paused_at.clone()));
        }
    }
    Value::Object(data)
}

fn mission_session_key(session: &ReadonlySessionManager) -> MissionSessionKey {
    MissionSessionKey {
        session_id: session.get_session_id(),
        session_file: session.get_session_file(),
    }
}

fn has_value(value: Option<&JsString>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

fn mission_is_paused(mission: &Mission) -> bool {
    has_value(mission.paused_at.as_ref())
}

fn mission_replaces_goal(goal: Option<&Goal>) -> bool {
    let Some(goal) = goal else {
        return true;
    };
    if has_value(goal.completed_at.as_ref()) {
        return true;
    }
    let user_pause_reason = JsString::from(USER_PAUSE_REASON);
    has_value(goal.paused_at.as_ref()) && goal.pause_reason.as_ref() != Some(&user_pause_reason)
}

/// `/mission set` amends the mission: an existing mission goal takes the new objective and keeps
/// its history and continuation count. Any pause ends, because the user asked for this mission.
fn amend_mission_goal(
    cwd: &JsString,
    session: &ReadonlySessionManager,
    objective: &JsString,
) -> Result<bool, HandlerError> {
    let Some(goal) = load_or_migrate_active_goal(cwd, session)?.filter(|goal| goal.mission == Some(true)) else {
        return Ok(false);
    };
    let amended = Goal {
        objective: objective.clone(),
        paused_at: None,
        pause_reason: None,
        ..goal
    };
    save_goal(session, &amended)?;
    Ok(true)
}

fn mission_footer_status(mission: &Mission) -> JsString {
    let label = if mission_is_paused(mission) {
        "mission paused: "
    } else {
        "mission: "
    };
    JsString::from(label) + pi_tui::utils::blank_control_characters(&mission.objective)
}

fn read_latest_mission(session: &ReadonlySessionManager) -> Result<Option<Mission>, HandlerError> {
    let latest = session
        .custom_entry_data_reverse(MISSION_ENTRY_TYPE)
        .next()
        .transpose()
        .map_err(|error| HandlerError::from(pi_ai::request::CallbackError::from(error)))?;
    Ok(latest.and_then(|data| parse_mission(data.as_ref())))
}

impl MissionController {
    fn load_mission(&self, ctx: &ExtensionContext) -> Result<Option<Mission>, HandlerError> {
        let session = ctx.session_manager()?;
        let key = mission_session_key(&session);
        let sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(sessions
            .get(&key)
            .filter(|state| state.hydrated)
            .and_then(|state| state.mission.clone()))
    }

    fn hydrate(&self, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        let session = ctx.session_manager()?;
        let key = mission_session_key(&session);
        let version = {
            let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let state = sessions.entry(key.clone()).or_default();
            if state.hydrated {
                return Ok(());
            }
            state.version
        };

        let mission = read_latest_mission(&session)?;
        let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = sessions.entry(key).or_default();
        if state.version == version {
            state.mission = mission;
            state.hydrated = true;
        }
        Ok(())
    }

    fn append_mission(
        &self,
        mission: Option<Mission>,
        ctx: &ExtensionCommandContext,
        pi: &ExtensionApi,
    ) -> Result<(), HandlerError> {
        let session = ctx.session_manager()?;
        let key = mission_session_key(&session);
        pi.append_entry(&MISSION_ENTRY_TYPE.into(), Some(mission_entry_data(mission.as_ref())))?;
        let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = sessions.entry(key).or_default();
        state.version += 1;
        state.mission = mission;
        state.hydrated = true;
        Ok(())
    }

    pub fn restore_to_goal(&self, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        self.hydrate(ctx)?;
        self.copy_mission_to_goal(ctx)?;
        Ok(())
    }

    pub fn update_footer_status(&self, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        let mission = self.load_mission(ctx)?;
        let cwd = ctx.cwd()?;
        let session = ctx.session_manager()?;
        let goal = load_or_migrate_active_goal(&cwd, &session)?;
        let ui = ctx.ui()?;
        ui.set_status(
            &"mission".into(),
            mission.as_ref().map(mission_footer_status).map(ExtensionStatus::Text),
        )?;
        ui.set_status(
            &"goal".into(),
            goal.as_ref().map(goal_footer_status).map(ExtensionStatus::Text),
        )?;
        Ok(())
    }

    fn copy_mission_to_goal(&self, ctx: &ExtensionContext) -> Result<Option<Goal>, HandlerError> {
        let Some(mission) = self.load_mission(ctx)? else {
            return Ok(None);
        };
        if mission_is_paused(&mission) {
            return Ok(None);
        }
        let cwd = ctx.cwd()?;
        let session = ctx.session_manager()?;
        let existing = load_or_migrate_goal(&cwd, &session)?;
        if !mission_replaces_goal(existing.as_ref()) {
            return Ok(None);
        }
        let mut goal = create_goal(mission.objective, &cwd);
        goal.mission = Some(true);
        save_goal(&session, &goal)?;
        Ok(Some(goal))
    }

    pub fn continue_mission(&self, ctx: &ExtensionContext, goal_work: &GoalWorkStarter) -> Result<(), HandlerError> {
        let goal = self.copy_mission_to_goal(ctx)?;
        self.update_footer_status(ctx)?;
        if goal.is_some() {
            goal_work.start(ctx)?;
        }
        Ok(())
    }

    fn set_mission(
        &self,
        objective: &JsString,
        ctx: &ExtensionCommandContext,
        pi: &ExtensionApi,
        goal_work: &GoalWorkStarter,
    ) -> Result<(), HandlerError> {
        self.append_mission(
            Some(Mission {
                objective: objective.clone(),
                paused_at: None,
            }),
            ctx,
            pi,
        )?;
        let amended = amend_mission_goal(&ctx.cwd()?, &ctx.session_manager()?, objective)?;
        ctx.ui()?
            .notify(&(JsString::from("Mission set: ") + objective), Some(NotifyType::Info))?;
        if !amended {
            return self.continue_mission(ctx, goal_work);
        }
        self.update_footer_status(ctx)?;
        goal_work.start(ctx)
    }

    fn pause_mission(
        &self,
        mission: &Mission,
        ctx: &ExtensionCommandContext,
        pi: &ExtensionApi,
    ) -> Result<(), HandlerError> {
        self.append_mission(
            Some(Mission {
                objective: mission.objective.clone(),
                paused_at: Some(crate::utils::iso_time::now_iso_string().into()),
            }),
            ctx,
            pi,
        )?;
        let cwd = ctx.cwd()?;
        let session = ctx.session_manager()?;
        if load_or_migrate_active_goal(&cwd, &session)?.is_some_and(|goal| goal.mission == Some(true)) {
            pause_goal(&cwd, &session, MISSION_PAUSE_REASON)?;
        }
        ctx.ui()?.notify(
            &(JsString::from("Mission paused: ") + &mission.objective),
            Some(NotifyType::Info),
        )?;
        self.update_footer_status(ctx)
    }

    fn resume_mission(
        &self,
        mission: &Mission,
        ctx: &ExtensionCommandContext,
        pi: &ExtensionApi,
        goal_work: &GoalWorkStarter,
    ) -> Result<(), HandlerError> {
        self.append_mission(
            Some(Mission {
                objective: mission.objective.clone(),
                paused_at: None,
            }),
            ctx,
            pi,
        )?;
        ctx.ui()?.notify(
            &(JsString::from("Mission resumed: ") + &mission.objective),
            Some(NotifyType::Info),
        )?;
        self.continue_mission(ctx, goal_work)
    }

    fn clear_mission(&self, ctx: &ExtensionCommandContext, pi: &ExtensionApi) -> Result<(), HandlerError> {
        self.append_mission(None, ctx, pi)?;
        let cwd = ctx.cwd()?;
        let session = ctx.session_manager()?;
        if load_or_migrate_active_goal(&cwd, &session)?.is_some_and(|goal| goal.mission == Some(true)) {
            clear_goal(&cwd, &session)?;
        }
        ctx.ui()?.notify(&"Mission cleared".into(), Some(NotifyType::Info))?;
        self.update_footer_status(ctx)
    }

    fn show_mission(mission: Option<Mission>, ctx: &ExtensionCommandContext) -> Result<(), HandlerError> {
        let message = match mission {
            Some(mission) if mission_is_paused(&mission) => JsString::from("Mission paused: ") + &mission.objective,
            Some(mission) => JsString::from("Mission: ") + &mission.objective,
            None => "No mission — use /mission set <objective>".into(),
        };
        ctx.ui()?.notify(&message, Some(NotifyType::Info))?;
        Ok(())
    }

    fn dispatch_command(
        &self,
        args: &JsString,
        ctx: &ExtensionCommandContext,
        pi: &ExtensionApi,
        goal_work: &GoalWorkStarter,
    ) -> Result<(), HandlerError> {
        let parts = split_js_whitespace(&args.trim());
        let action = parts.first().cloned().unwrap_or_default();
        let rest = parts.get(1..).unwrap_or_default();
        let mission = self.load_mission(ctx)?;
        let objective = JsString::join(rest.iter(), " ");
        if action == "set" && !objective.is_empty() {
            return self.set_mission(&objective, ctx, pi, goal_work);
        }
        if !rest.is_empty() {
            return Self::notify_command_usage(ctx);
        }
        if action.is_empty() {
            return Self::show_mission(mission, ctx);
        }
        self.dispatch_lifecycle_action(&action, mission, ctx, pi, goal_work)
    }

    fn notify_command_usage(ctx: &ExtensionCommandContext) -> Result<(), HandlerError> {
        ctx.ui()?.notify(
            &"Use /mission set <objective> to set a mission".into(),
            Some(NotifyType::Error),
        )?;
        Ok(())
    }

    fn dispatch_lifecycle_action(
        &self,
        action: &JsString,
        mission: Option<Mission>,
        ctx: &ExtensionCommandContext,
        pi: &ExtensionApi,
        goal_work: &GoalWorkStarter,
    ) -> Result<(), HandlerError> {
        if action == "clear" {
            return if mission.is_some() {
                self.clear_mission(ctx, pi)
            } else {
                ctx.ui()?.notify(&"No mission".into(), Some(NotifyType::Info))?;
                Ok(())
            };
        }
        if action == "pause" {
            return match mission {
                Some(mission) if !mission_is_paused(&mission) => self.pause_mission(&mission, ctx, pi),
                _ => {
                    ctx.ui()?
                        .notify(&"No running mission to pause".into(), Some(NotifyType::Info))?;
                    Ok(())
                }
            };
        }
        if action == "resume" {
            return match mission {
                Some(mission) if mission_is_paused(&mission) => self.resume_mission(&mission, ctx, pi, goal_work),
                _ => {
                    ctx.ui()?
                        .notify(&"No paused mission to resume".into(), Some(NotifyType::Info))?;
                    Ok(())
                }
            };
        }
        Self::notify_command_usage(ctx)
    }

    fn execute_registered_command(
        &self,
        args: &JsString,
        ctx: &ExtensionCommandContext,
        pi: &ExtensionApi,
        goal_work: &GoalWorkStarter,
        clear_goal_schedules: &(dyn Fn(&JsString) + Send + Sync),
    ) -> Result<(), HandlerError> {
        let cwd = ctx.cwd()?;
        let session = ctx.session_manager()?;
        let before = load_or_migrate_goal(&cwd, &session)?;
        let mission_args = if args.trim() == "improve" {
            JsString::from("set ") + &JsString::from(IMPROVEMENT_OBJECTIVE)
        } else {
            args.clone()
        };
        self.dispatch_command(&mission_args, ctx, pi, goal_work)?;
        let after = load_or_migrate_goal(&cwd, &session)?;
        if before != after {
            clear_goal_schedules(&session.get_session_id());
        }
        Ok(())
    }

    pub fn register_command(
        &self,
        pi: &ExtensionApi,
        clear_goal_schedules: Arc<dyn Fn(&JsString) + Send + Sync>,
        goal_work: GoalWorkStarter,
    ) -> Result<(), HandlerError> {
        let controller = self.clone();
        let api = pi.clone();
        pi.register_command(
            "mission",
            Some("Set, view, pause, resume, or clear the user-owned continuous mission (/mission set <objective> | /mission improve | /mission | /mission pause | /mission resume | /mission clear)".into()),
            None,
            Arc::new(move |args, ctx| {
                let controller = controller.clone();
                let api = api.clone();
                let clear = Arc::clone(&clear_goal_schedules);
                let goal_work = goal_work.clone();
                Box::pin(async move {
                    controller.execute_registered_command(
                        &args,
                        &ctx,
                        &api,
                        &goal_work,
                        clear.as_ref(),
                    )
                }) as BoxFuture<'static, Result<(), HandlerError>>
            }),
        )
        .map_err(HandlerError::new)
    }
}

#[cfg(test)]
mod display_tests {
    use super::*;

    #[test]
    fn mission_footer_status_blanks_control_characters() {
        let mission = Mission {
            objective: "keep\u{1b}]0;X\u{7}going".into(),
            paused_at: None,
        };
        assert_eq!(
            mission_footer_status(&mission),
            JsString::from("mission: keep ]0;X going")
        );
    }
}
