//! Bundled `periodic-checks` extension (`packages/coding-agent/extensions/periodic-checks/src/index.ts`).

use std::fs::{File, TryLockError};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant as StdInstant};
use tokio::time::Instant;

use pi_js_compat::date::{date_parse_utf16, js_now_millis};
use pi_js_compat::js_json::{JsString, JsValue};

use crate::core::extensions::types::{
    AgentToolResult, BoxFuture, ExtensionApi, ExtensionCommandContext, ExtensionContext, ExtensionMode, HandlerError,
    NotifyType, SessionShutdownEvent, SessionStartEvent,
};

mod checklist;
mod project_root;
use checklist::{assert_audit_dispatched, audit_prompt, encode_node_string, read_checklist_interval};
use project_root::{RootQueryError, query_project_root};

const CHECKLIST_NAME: &str = "periodic-checks.md";
pub(super) const AUDIT_NAME: &str = "periodic-checks-audit";
const MAX_TIMER_MS: u64 = 2_147_483_647;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const MILLIS_PER_SECOND: u64 = 1_000;
const MILLIS_PER_MINUTE: u64 = 60_000;
const GIT_TIMEOUT: Duration = Duration::from_secs(5);
const GIT_MAX_BUFFER: usize = 64 * 1024;
const GIT_READ_BUFFER_SIZE: usize = 8 * 1024;
const COMMAND_DESCRIPTION: &str = "Show periodic checklist scheduler status or run an audit";

struct ChecklistSchedule {
    project_root: PathBuf,
    checklist: PathBuf,
    interval_ms: u64,
}

#[derive(Clone)]
struct ScheduledAudit {
    project_root: PathBuf,
    checklist: PathBuf,
    session_id: JsString,
    generation: u64,
}

struct SchedulerState {
    generation: u64,
    timer: Option<tokio::task::JoinHandle<()>>,
    scheduled_audit: Option<ScheduledAudit>,
    checklist: Option<PathBuf>,
    interval_ms: Option<u64>,
    next_tick: Option<Instant>,
    disabled_reason: String,
    in_flight: bool,
    /// Held while this session runs the scheduled audits of the project; the system frees it with the process.
    project_lock: Option<File>,
    clock_origin: Option<(Instant, f64)>,
}

impl Default for SchedulerState {
    fn default() -> Self {
        Self {
            generation: 0,
            timer: None,
            scheduled_audit: None,
            checklist: None,
            interval_ms: None,
            next_tick: None,
            disabled_reason: "Session not started".to_owned(),
            in_flight: false,
            project_lock: None,
            clock_origin: None,
        }
    }
}

impl SchedulerState {
    fn stop_timer(&mut self, reason: &str) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
        self.scheduled_audit = None;
        self.interval_ms = None;
        self.next_tick = None;
        self.disabled_reason = reason.to_owned();
        self.in_flight = false;
        self.project_lock = None;
        self.generation = self.generation.wrapping_add(1);
    }
}

#[derive(Clone)]
struct PeriodicChecks {
    state: Arc<Mutex<SchedulerState>>,
    api: ExtensionApi,
}

impl PeriodicChecks {
    fn lock(&self) -> std::sync::MutexGuard<'_, SchedulerState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn start_timer(&self, ctx: ExtensionContext) -> Result<(), HandlerError> {
        let now_millis = self.stop_timer_and_read_epoch_millis();
        let result = self.start_session_timer(ctx, now_millis);
        if let Err(error) = &result {
            self.lock().disabled_reason = encode_node_string(&error.message);
        }
        result
    }

    fn start_session_timer(&self, ctx: ExtensionContext, now_millis: f64) -> Result<(), HandlerError> {
        let Some(checklist) = self.discover_checklist(&ctx)? else {
            return Ok(());
        };
        let session_id = ctx.session_manager()?.get_session_id();
        let previous_start = query_latest_audit_start(&ctx)?;
        let delay = first_tick_delay(now_millis, previous_start, checklist.interval_ms);
        let audit = ScheduledAudit {
            project_root: checklist.project_root,
            checklist: checklist.checklist,
            session_id,
            generation: self.lock().generation,
        };
        self.arm_timer(ctx, audit, checklist.interval_ms, delay)
    }

    fn stop_timer_and_read_epoch_millis(&self) -> f64 {
        let mut state = self.lock();
        state.stop_timer("Session starting");
        state.checklist = None;
        let (origin, wall_millis) = state
            .clock_origin
            .get_or_insert_with(|| (Instant::now(), js_now_millis()));
        *wall_millis + Instant::now().duration_since(*origin).as_millis() as f64
    }

    fn discover_checklist(&self, ctx: &ExtensionContext) -> Result<Option<ChecklistSchedule>, HandlerError> {
        let disabled_reason = read_audit_disabled_reason(&self.api, ctx)?;
        self.lock().disabled_reason = disabled_reason.clone().unwrap_or_else(|| "No checklist".to_owned());
        if disabled_reason.is_some() {
            return Ok(None);
        }

        let cwd = ctx.cwd()?;
        self.read_project_checklist_schedule(&cwd)
    }

    fn read_project_checklist_schedule(&self, cwd: &JsString) -> Result<Option<ChecklistSchedule>, HandlerError> {
        let project_root = match query_project_root(cwd) {
            Ok(root) => root,
            Err(error) => {
                self.lock().disabled_reason = error.message.clone();
                return Err(HandlerError::new(error.message));
            }
        };
        let checklist = project_root.join(CHECKLIST_NAME);
        self.lock().checklist = Some(checklist.clone());
        if !checklist.exists() {
            return Ok(None);
        }

        let interval_ms = match read_checklist_interval(&checklist) {
            Ok(interval_ms) => interval_ms,
            Err(reason) => {
                self.lock().disabled_reason = reason.clone();
                return Err(HandlerError::new(reason));
            }
        };
        Ok(Some(ChecklistSchedule {
            project_root,
            checklist,
            interval_ms,
        }))
    }

    fn arm_timer(
        &self,
        ctx: ExtensionContext,
        audit: ScheduledAudit,
        interval_ms: u64,
        delay: Duration,
    ) -> Result<(), HandlerError> {
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|error| HandlerError::new(format!("Cannot arm periodic checks timer: {error}")))?;
        {
            let mut state = self.lock();
            state.interval_ms = Some(interval_ms);
            state.next_tick = Some(Instant::now() + delay);
            state.scheduled_audit = Some(audit.clone());
        }
        let generation = audit.generation;
        let periodic = self.clone();
        let task_ctx = ctx;
        let timer = runtime.spawn(async move { periodic.run_timer(task_ctx, audit).await });
        let mut state = self.lock();
        if state.generation == generation {
            state.timer = Some(timer);
        } else {
            timer.abort();
        }
        Ok(())
    }

    async fn run_timer(&self, ctx: ExtensionContext, audit: ScheduledAudit) {
        while let Some(next_tick) = self.scheduled_tick(audit.generation) {
            tokio::time::sleep_until(next_tick).await;
            if !self.is_current_generation(audit.generation) {
                return;
            }
            if let Err(error) = self.dispatch_audit_tick(ctx.clone(), audit.clone()) {
                Self::notify_refused_audit(&ctx, &audit, &error);
            }
        }
    }

    fn scheduled_tick(&self, generation: u64) -> Option<Instant> {
        let state = self.lock();
        if state.generation != generation {
            return None;
        }
        state.next_tick
    }

    fn notify_refused_audit(ctx: &ExtensionContext, audit: &ScheduledAudit, error: &RootQueryError) {
        let cause = error
            .cause
            .as_deref()
            .map(|cause| format!(": {cause}"))
            .unwrap_or_default();
        let message = format!(
            "Periodic audit refused for session {}: {}{}",
            encode_node_string(&audit.session_id),
            error.message,
            cause
        );
        if let Err(error) = notify(ctx, &message, NotifyType::Error) {
            crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message);
        }
    }

    fn dispatch_audit_tick(&self, ctx: ExtensionContext, audit: ScheduledAudit) -> Result<(), RootQueryError> {
        if !self.is_current_generation(audit.generation) {
            return Ok(());
        }
        self.advance_scheduled_tick(audit.generation);
        if !conversation_started(&ctx)? || !self.hold_project_lock(&audit.project_root)? {
            return Ok(());
        }
        self.dispatch_audit(ctx, audit, false).map(|_| ())
    }

    /// Only one open session per project runs the scheduled audits. Returns whether it is this one.
    fn hold_project_lock(&self, project_root: &Path) -> Result<bool, RootQueryError> {
        let mut state = self.lock();
        if state.project_lock.is_none() {
            state.project_lock = try_lock_project(project_root)
                .map_err(|error| RootQueryError::new(format!("Cannot lock {}: {error}", project_root.display())))?;
        }
        Ok(state.project_lock.is_some())
    }

    fn advance_scheduled_tick(&self, generation: u64) {
        let mut state = self.lock();
        if state.generation != generation {
            return;
        }
        let (Some(interval_ms), Some(next_tick)) = (state.interval_ms, state.next_tick) else {
            return;
        };
        let now = Instant::now();
        if now < next_tick {
            return;
        }
        let interval = Duration::from_millis(interval_ms);
        let elapsed_intervals = now.duration_since(next_tick).as_millis() / u128::from(interval_ms) + 1;
        let elapsed_intervals = u32::try_from(elapsed_intervals).unwrap_or(u32::MAX);
        state.next_tick = Some(next_tick + interval.saturating_mul(elapsed_intervals));
    }

    fn dispatch_audit(
        &self,
        ctx: ExtensionContext,
        audit: ScheduledAudit,
        manual: bool,
    ) -> Result<Option<String>, RootQueryError> {
        if let Some(reason) = self.enforce_dispatch_gate(&ctx, &audit)? {
            return Ok(Some(reason));
        }
        if manual {
            notify(&ctx, "Periodic audit starting", NotifyType::Info)
                .map_err(|error| RootQueryError::new(encode_node_string(&error.message)))?;
        }

        let params = pi_js_compat::js_json!({
            "agentType":"explore",
            "context":"fresh",
            "displayName":AUDIT_NAME,
            "prompt":audit_prompt(&audit.checklist, &audit.session_id),
        });
        let result = self.api.call_tool("spawn_agent".to_owned(), params, None, None);
        let periodic = self.clone();
        tokio::spawn(async move { periodic.finish_spawn(ctx, audit, manual, result).await });
        Ok(None)
    }

    fn enforce_dispatch_gate(
        &self,
        ctx: &ExtensionContext,
        audit: &ScheduledAudit,
    ) -> Result<Option<String>, RootQueryError> {
        let mut state = self.lock();
        if !audit.checklist.exists() {
            state.stop_timer("Checklist removed");
            return Ok(Some("Checklist removed".to_owned()));
        }
        if state.in_flight {
            return Ok(Some("Audit already starting".to_owned()));
        }
        if let Some(reason) = session_dispatch_reason(&self.api, ctx, audit)? {
            return Ok(Some(reason));
        }
        let cwd = ctx
            .cwd()
            .map_err(|error| RootQueryError::new(encode_node_string(&error.message)))?;
        if query_project_root(&cwd)? != audit.project_root {
            return Ok(Some("Project changed".to_owned()));
        }
        if query_live_audit(ctx).map_err(|error| RootQueryError::new(encode_node_string(&error.message)))? {
            return Ok(Some("Audit already live".to_owned()));
        }
        state.in_flight = true;
        Ok(None)
    }

    fn run_manual_audit(&self, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        let scheduled = self.lock().scheduled_audit.clone();
        let reason = if let Some(audit) = scheduled {
            self.dispatch_audit(ctx.clone(), audit, true)
                .map_err(|error| HandlerError::new(error.message))?
        } else {
            Some(self.lock().disabled_reason.clone())
        };
        if let Some(reason) = reason {
            notify(
                ctx,
                &format!("Cannot run periodic audit: {reason}"),
                NotifyType::Warning,
            )?;
        }
        Ok(())
    }

    fn notify_status(&self, ctx: &ExtensionContext) -> Result<(), HandlerError> {
        let state = self.lock();
        let mut lines = vec![format!(
            "Periodic checks: {}",
            if state.timer.is_some() { "armed" } else { "disabled" }
        )];
        if let Some(checklist) = &state.checklist {
            lines.push(format!("Checklist: {}", checklist.display()));
        }
        if let (Some(interval_ms), Some(next_tick)) = (state.interval_ms, state.next_tick) {
            lines.push(format!("interval_seconds: {}", interval_ms / MILLIS_PER_SECOND));
            lines.push(format!(
                "Next run: {}",
                format_remaining_time(next_tick.saturating_duration_since(Instant::now()))
            ));
        } else {
            lines.push(format!("Reason: {}", state.disabled_reason));
        }
        drop(state);
        notify(ctx, &lines.join("\n"), NotifyType::Info)
    }

    fn should_discover_checklist(&self) -> bool {
        let state = self.lock();
        state.timer.is_none() && state.disabled_reason == "No checklist"
    }

    fn is_current_generation(&self, generation: u64) -> bool {
        self.lock().generation == generation
    }

    async fn finish_spawn(
        &self,
        ctx: ExtensionContext,
        audit: ScheduledAudit,
        manual: bool,
        result: BoxFuture<'static, Result<AgentToolResult, HandlerError>>,
    ) {
        let outcome = result
            .await
            .map_err(|error| encode_node_string(&error.message))
            .and_then(|result| assert_audit_dispatched(&result));
        let notification_error = self.spawn_notification(&ctx, &audit, manual, outcome);
        self.release_in_flight(audit.generation);
        if let Some(error) = notification_error {
            crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message);
        }
    }

    fn spawn_notification(
        &self,
        ctx: &ExtensionContext,
        audit: &ScheduledAudit,
        manual: bool,
        outcome: Result<(), String>,
    ) -> Option<HandlerError> {
        if !self.is_current_audit(ctx, audit) {
            return None;
        }
        match outcome {
            Ok(()) if manual => notify(ctx, "Periodic audit started", NotifyType::Info).err(),
            Ok(()) => None,
            Err(reason) => {
                let message = format!(
                    "Periodic audit spawn_agent failed for session {} at {}: {reason}",
                    encode_node_string(&audit.session_id),
                    audit.checklist.display()
                );
                notify(ctx, &message, NotifyType::Error).err()
            }
        }
    }

    fn release_in_flight(&self, generation: u64) {
        let mut state = self.lock();
        if state.generation == generation {
            state.in_flight = false;
        }
    }

    fn is_current_audit(&self, ctx: &ExtensionContext, audit: &ScheduledAudit) -> bool {
        if !self.is_current_generation(audit.generation) {
            return false;
        }
        ctx.session_manager()
            .ok()
            .is_some_and(|session| session.get_session_id() == audit.session_id)
    }
}

/// Register the bundled first-party `periodic-checks` extension.
pub fn periodic_checks_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let periodic = PeriodicChecks {
        state: Arc::new(Mutex::new(SchedulerState::default())),
        api: pi.clone(),
    };
    register_status_command(pi, periodic.clone())?;
    register_session_hooks(pi, periodic)
}

fn register_status_command(pi: &ExtensionApi, periodic: PeriodicChecks) -> Result<(), HandlerError> {
    pi.register_command(
        "periodic-checks",
        Some(COMMAND_DESCRIPTION.into()),
        None,
        Arc::new(move |args: JsString, ctx: ExtensionCommandContext| {
            let periodic = periodic.clone();
            Box::pin(async move {
                let action = args.trim();
                if action == "run" {
                    return periodic.run_manual_audit(&ctx.context);
                }
                if !action.is_empty() && action != "status" {
                    return notify(&ctx.context, "Usage: /periodic-checks status|run", NotifyType::Warning);
                }
                if periodic.should_discover_checklist() {
                    periodic.start_timer(ctx.context.clone())?;
                }
                periodic.notify_status(&ctx.context)
            })
        }),
    )
    .map_err(HandlerError::from)
}

fn register_session_hooks(pi: &ExtensionApi, periodic: PeriodicChecks) -> Result<(), HandlerError> {
    let shutdown = periodic.clone();
    pi.on_session_shutdown(
        move |_event: SessionShutdownEvent,
              _ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            shutdown.lock().stop_timer("Session shutdown");
            Box::pin(async { Ok(None) })
        },
    )
    .map_err(HandlerError::new)?;
    pi.on_session_start(
        move |_event: SessionStartEvent,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let periodic = periodic.clone();
            Box::pin(async move {
                periodic.start_timer(ctx)?;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)
}

fn notify(ctx: &ExtensionContext, message: &str, notify_type: NotifyType) -> Result<(), HandlerError> {
    ctx.ui()?
        .notify(&message.into(), Some(notify_type))
        .map_err(HandlerError::from)
}

fn read_audit_disabled_reason(pi: &ExtensionApi, ctx: &ExtensionContext) -> Result<Option<String>, HandlerError> {
    if ctx.is_child_agent_runtime()? {
        return Ok(Some("Child session".to_owned()));
    }
    let mode = ctx.mode()?;
    if !matches!(mode, ExtensionMode::Tui | ExtensionMode::Rpc) {
        return Ok(Some(format!("Unsupported runtime mode: {}", extension_mode_name(mode))));
    }
    if ctx.multi_agent_store()?.is_none() {
        return Ok(Some("Missing multi-agent runtime store".to_owned()));
    }
    let tools = pi.get_active_tools()?;
    let missing: Vec<&str> = ["spawn_agent", "send_agent_message"]
        .into_iter()
        .filter(|required| !tools.iter().any(|tool| tool == required))
        .collect();
    if missing.is_empty() {
        Ok(None)
    } else {
        Ok(Some(format!("Missing required tools: {}", missing.join(", "))))
    }
}

/// Locks the folder itself, so no lock file stays behind.
fn try_lock_project(project_root: &Path) -> std::io::Result<Option<File>> {
    let folder = File::open(project_root)?;
    match folder.try_lock() {
        Ok(()) => Ok(Some(folder)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

fn conversation_started(ctx: &ExtensionContext) -> Result<bool, RootQueryError> {
    let session = ctx
        .session_manager()
        .map_err(|error| RootQueryError::new(encode_node_string(&error.message)))?;
    Ok(session
        .get_entries()
        .iter()
        .any(|entry| entry.entry_type() == "message" || entry.entry_type() == "compaction"))
}

fn session_dispatch_reason(
    pi: &ExtensionApi,
    ctx: &ExtensionContext,
    audit: &ScheduledAudit,
) -> Result<Option<String>, RootQueryError> {
    let session_id = ctx
        .session_manager()
        .map_err(|error| RootQueryError::new(encode_node_string(&error.message)))?
        .get_session_id();
    if session_id != audit.session_id {
        return Ok(Some("Session identity changed".to_owned()));
    }
    read_audit_disabled_reason(pi, ctx).map_err(|error| RootQueryError::new(encode_node_string(&error.message)))
}

fn extension_mode_name(mode: ExtensionMode) -> &'static str {
    match mode {
        ExtensionMode::Tui => "tui",
        ExtensionMode::Rpc => "rpc",
        ExtensionMode::Json => "json",
        ExtensionMode::Print => "print",
    }
}

fn query_live_audit(ctx: &ExtensionContext) -> Result<bool, HandlerError> {
    Ok(ctx.multi_agent_store()?.is_some_and(|store| {
        store.list_agents().iter().any(|agent| {
            agent.display_name == AUDIT_NAME
                && !matches!(
                    agent.lifecycle,
                    pi_coding_agent_core::core::multi_agent_store::AgentLifecycle::Completed
                        | pi_coding_agent_core::core::multi_agent_store::AgentLifecycle::Failed
                        | pi_coding_agent_core::core::multi_agent_store::AgentLifecycle::Aborted
                )
        })
    }))
}

fn query_latest_audit_start(ctx: &ExtensionContext) -> Result<Option<f64>, HandlerError> {
    let Some(store) = ctx.multi_agent_store()? else {
        return Ok(None);
    };
    let starts = store
        .list_agents()
        .into_iter()
        .filter(|agent| agent.display_name == AUDIT_NAME)
        .map(|agent| date_parse_utf16(agent.created_at.units()))
        .filter(|start| start.is_finite());
    Ok(starts.reduce(f64::max))
}

fn first_tick_delay(now: f64, previous_start: Option<f64>, interval_ms: u64) -> Duration {
    let interval = interval_ms as f64;
    let first_tick = previous_start.map_or(now + interval, |start| now.max(start + interval));
    Duration::from_millis((first_tick - now).max(0.0) as u64)
}

fn format_remaining_time(remaining: Duration) -> String {
    if remaining < Duration::from_millis(MILLIS_PER_MINUTE) {
        return "in less than a minute".to_owned();
    }
    let minutes = remaining.as_millis().div_ceil(u128::from(MILLIS_PER_MINUTE));
    format!("in {minutes} {}", if minutes == 1 { "minute" } else { "minutes" })
}

#[cfg(test)]
mod tests {
    use super::checklist::parse_checklist_interval;
    use super::project_root::{capture_stream, run_git_program};
    use super::*;

    #[test]
    fn checklist_interval_requires_safe_positive_integer_seconds_with_valid_timer_delay() {
        assert_eq!(
            parse_checklist_interval("---\ntype: checks\ninterval_seconds: 60\n---\n"),
            Ok(60_000)
        );
        assert_eq!(
            parse_checklist_interval("---\ntype: checks\ninterval_seconds: 2147483\n---\n"),
            Ok(2_147_483_000)
        );
        for content in [
            "body without metadata",
            "---\ntype: checks\n---\n",
            "---\ntype: checks\ninterval_seconds: 0\n---\n",
            "---\ntype: checks\ninterval_seconds: 1.5\n---\n",
            "---\ntype: checks\ninterval_seconds: 2147484\n---\n",
            "---\ntype: ''\ninterval_seconds: 60\n---\n",
        ] {
            assert!(parse_checklist_interval(content).is_err(), "accepted {content:?}");
        }
    }

    #[test]
    fn frontmatter_accepts_crlf_yaml_and_unknown_mapping_fields() {
        assert_eq!(
            parse_checklist_interval(
                "---\r\ntype: checks\r\ninterval_seconds: 60 # seconds\r\nfuture: [one, two]\r\n---\r\nbody\r\n"
            ),
            Ok(60_000)
        );
        assert_eq!(
            parse_checklist_interval(
                "---\ntype: >-\n  Custom Checks\ninterval_seconds: &delay 60\nfuture: {copied_delay: *delay, tags: [one, two]}\nnotes: |\n  Unknown multiline metadata\n---\nbody\n"
            ),
            Ok(60_000)
        );
        for content in [
            "---\ntype: First\ntype: Second\ninterval_seconds: 60\n---\n",
            "---\ntype: checks\ninterval_seconds: 60\ninterval_seconds: 1800\n---\n",
            "---\n- checks\n- 60\n---\n",
        ] {
            assert!(parse_checklist_interval(content).is_err(), "accepted {content:?}");
        }
    }

    #[test]
    fn checklist_frontmatter_accepts_bom_and_whitespace_delimiters() {
        assert_eq!(
            parse_checklist_interval("\u{feff}---\r\ntype: checks\r\ninterval_seconds: 60\r\n---\r\nbody"),
            Ok(60_000)
        );
        assert_eq!(
            parse_checklist_interval("--- \ntype: checks\ninterval_seconds: 60\n---\t\nbody"),
            Ok(60_000)
        );
    }

    #[test]
    fn empty_or_non_mapping_frontmatter_uses_missing_metadata_error() {
        for content in ["---\n---\n", "---\n- checks\n- 60\n---\n", "---\nchecks\n---\n"] {
            assert_eq!(
                parse_checklist_interval(content),
                Err("Missing or malformed YAML frontmatter".to_owned()),
                "{content:?}"
            );
        }
    }

    #[test]
    fn captured_git_output_is_bounded() {
        let overflow = Arc::new(AtomicBool::new(false));
        let bytes = vec![b'x'; GIT_MAX_BUFFER + 1];
        let reader = capture_stream(std::io::Cursor::new(bytes), Arc::clone(&overflow));
        let captured = reader.join().unwrap().unwrap();
        assert_eq!(captured.len(), GIT_MAX_BUFFER);
        assert!(overflow.load(Ordering::Relaxed));
    }

    #[cfg(unix)]
    #[test]
    fn git_query_timeout_kills_the_child_and_reports_etimedout() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let program = directory.path().join("git");
        crate::executable_script::write_executable_script(&program, "#!/bin/sh\nexec sleep 10\n");

        let started = StdInstant::now();
        let result = run_git_program(directory.path(), &program);
        assert_eq!(result.err().as_deref(), Some("spawnSync git ETIMEDOUT"));
        assert!(started.elapsed() >= GIT_TIMEOUT);
        assert!(started.elapsed() < GIT_TIMEOUT + Duration::from_secs(1));
    }

    #[test]
    fn remaining_time_rounds_up_and_clamps_due_ticks() {
        assert_eq!(
            format_remaining_time(Duration::from_millis(59_999)),
            "in less than a minute"
        );
        assert_eq!(format_remaining_time(Duration::from_millis(60_000)), "in 1 minute");
        assert_eq!(format_remaining_time(Duration::from_millis(90_000)), "in 2 minutes");
    }

    #[test]
    fn prompt_uses_json_escaped_paths_and_parent_session_ids() {
        let prompt = audit_prompt(
            Path::new("/repo/a\"b/periodic-checks.md"),
            &JsString::from("main\nchild"),
        );
        assert!(prompt.contains("checklist at \"/repo/a\\\"b/periodic-checks.md\""));
        assert!(prompt.contains("toSessionId \"main\\nchild\""));
        let unpaired = JsString::from_utf16(vec![0xd800]);
        let unpaired_json = pi_js_compat::js_json::stringify_lossless(&JsValue::String(unpaired.clone()));
        let prompt = audit_prompt(Path::new("/repo/periodic-checks.md"), &unpaired);
        assert!(prompt.contains(&format!("toSessionId {unpaired_json}")));
    }

    #[test]
    fn git_project_root_falls_back_to_non_git_directory() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let cwd = JsString::from(directory.path().to_str().expect("UTF-8 temp directory"));
        assert_eq!(query_project_root(&cwd).unwrap(), directory.path());
    }

    #[test]
    fn overdue_previous_audit_starts_immediately() {
        let now = js_now_millis();
        let old_start = now - 120_000.0;
        let delay = first_tick_delay(now, Some(old_start), 60_000);
        assert!(delay < Duration::from_secs(1));
    }
}
