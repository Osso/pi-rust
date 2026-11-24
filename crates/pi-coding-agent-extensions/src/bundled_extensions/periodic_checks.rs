//! Bundled `periodic-checks` extension (`packages/coding-agent/extensions/periodic-checks/src/index.ts`).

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

const CHECKLIST_NAME: &str = "periodic-checks.md";
const AUDIT_NAME: &str = "periodic-checks-audit";
const MAX_TIMER_MS: u64 = 2_147_483_647;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const MILLIS_PER_SECOND: u64 = 1_000;
const MILLIS_PER_MINUTE: u64 = 60_000;
const GIT_TIMEOUT: Duration = Duration::from_secs(5);
const GIT_MAX_BUFFER: usize = 64 * 1024;
const COMMAND_DESCRIPTION: &str = "Show periodic checklist scheduler status or run an audit";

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
        let now_millis = {
            let mut state = self.lock();
            state.stop_timer("Session starting");
            let (origin, wall_millis) = state
                .clock_origin
                .get_or_insert_with(|| (Instant::now(), js_now_millis()));
            *wall_millis + Instant::now().duration_since(*origin).as_millis() as f64
        };
        let disabled_reason = audit_disabled_reason(&self.api, &ctx)?;
        {
            let mut state = self.lock();
            state.checklist = None;
            state.disabled_reason = disabled_reason.clone().unwrap_or_else(|| "No checklist".to_owned());
        }
        if disabled_reason.is_some() {
            return Ok(());
        }

        let cwd = ctx.cwd()?;
        let project_root = match query_project_root(&cwd) {
            Ok(root) => root,
            Err(error) => {
                self.lock().disabled_reason = error.message.clone();
                return Err(HandlerError::new(error.message));
            }
        };
        let checklist = project_root.join(CHECKLIST_NAME);
        self.lock().checklist = Some(checklist.clone());
        if !checklist.exists() {
            return Ok(());
        }

        let interval_ms = match read_checklist_interval(&checklist) {
            Ok(interval_ms) => interval_ms,
            Err(reason) => {
                self.lock().disabled_reason = reason.clone();
                return Err(HandlerError::new(reason));
            }
        };
        let session_id = ctx.session_manager()?.get_session_id().clone();
        let previous_start = latest_audit_start(&ctx)?;
        let delay = first_tick_delay(now_millis, previous_start, interval_ms);
        let generation = self.lock().generation;
        let audit = ScheduledAudit {
            project_root,
            checklist,
            session_id,
            generation,
        };
        {
            let mut state = self.lock();
            state.interval_ms = Some(interval_ms);
            state.next_tick = Some(Instant::now() + delay);
            state.scheduled_audit = Some(audit.clone());
        }

        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|error| HandlerError::new(format!("Cannot arm periodic checks timer: {error}")))?;
        let periodic = self.clone();
        let task_ctx = ctx.clone();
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
        loop {
            let next_tick = {
                let state = self.lock();
                if state.generation != audit.generation {
                    return;
                }
                let Some(next_tick) = state.next_tick else {
                    return;
                };
                next_tick
            };
            tokio::time::sleep_until(next_tick).await;
            if !self.is_current_generation(audit.generation) {
                return;
            }
            if let Err(error) = self.dispatch_audit_tick(ctx.clone(), audit.clone()) {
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
                if let Err(error) = notify(&ctx, &message, NotifyType::Error) {
                    crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message);
                }
            }
        }
    }

    fn dispatch_audit_tick(&self, ctx: ExtensionContext, audit: ScheduledAudit) -> Result<(), RootQueryError> {
        if !self.is_current_generation(audit.generation) {
            return Ok(());
        }
        self.advance_scheduled_tick(audit.generation);
        self.dispatch_audit(ctx, audit, false).map(|_| ())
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
        let elapsed = now.duration_since(next_tick).as_millis() / u128::from(interval_ms) + 1;
        let elapsed = u32::try_from(elapsed).unwrap_or(u32::MAX);
        state.next_tick = Some(next_tick + interval.saturating_mul(elapsed));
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
        let current_session_id = ctx
            .session_manager()
            .map_err(|error| RootQueryError::new(encode_node_string(&error.message)))?
            .get_session_id()
            .clone();
        if current_session_id != audit.session_id {
            return Ok(Some("Session identity changed".to_owned()));
        }
        if let Some(reason) = audit_disabled_reason(&self.api, ctx)
            .map_err(|error| RootQueryError::new(encode_node_string(&error.message)))?
        {
            return Ok(Some(reason));
        }
        let cwd = ctx
            .cwd()
            .map_err(|error| RootQueryError::new(encode_node_string(&error.message)))?;
        if query_project_root(&cwd)? != audit.project_root {
            return Ok(Some("Project changed".to_owned()));
        }
        if has_live_audit(ctx).map_err(|error| RootQueryError::new(encode_node_string(&error.message)))? {
            return Ok(Some("Audit already live".to_owned()));
        }
        state.in_flight = true;
        Ok(None)
    }

    fn run_manual_audit(&self, ctx: ExtensionContext) -> Result<(), HandlerError> {
        let scheduled = self.lock().scheduled_audit.clone();
        let reason = if let Some(audit) = scheduled {
            self.dispatch_audit(ctx.clone(), audit, true)
                .map_err(|error| HandlerError::new(error.message))?
        } else {
            Some(self.lock().disabled_reason.clone())
        };
        if let Some(reason) = reason {
            notify(
                &ctx,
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
        let notification_error = if self.is_current_audit(&ctx, &audit) {
            match outcome {
                Ok(()) if manual => notify(&ctx, "Periodic audit started", NotifyType::Info).err(),
                Ok(()) => None,
                Err(reason) => {
                    let message = format!(
                        "Periodic audit spawn_agent failed for session {} at {}: {reason}",
                        encode_node_string(&audit.session_id),
                        audit.checklist.display()
                    );
                    notify(&ctx, &message, NotifyType::Error).err()
                }
            }
        } else {
            None
        };
        let mut state = self.lock();
        if state.generation == audit.generation {
            state.in_flight = false;
        }
        drop(state);
        if let Some(error) = notification_error {
            crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message);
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

/// Register the manually installable `periodic-checks` extension.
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
                    return periodic.run_manual_audit(ctx.context);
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

fn audit_disabled_reason(pi: &ExtensionApi, ctx: &ExtensionContext) -> Result<Option<String>, HandlerError> {
    let child_id = ctx.multi_agent_agent_id()?;
    if child_id.is_some_and(|id| !id.is_empty()) || ctx.multi_agent_requires_agent_id()? {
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

fn extension_mode_name(mode: ExtensionMode) -> &'static str {
    match mode {
        ExtensionMode::Tui => "tui",
        ExtensionMode::Rpc => "rpc",
        ExtensionMode::Json => "json",
        ExtensionMode::Print => "print",
    }
}

fn has_live_audit(ctx: &ExtensionContext) -> Result<bool, HandlerError> {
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

fn latest_audit_start(ctx: &ExtensionContext) -> Result<Option<f64>, HandlerError> {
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

fn read_checklist_interval(checklist: &Path) -> Result<u64, String> {
    let path = checklist.display().to_string();
    let content = std::fs::read(checklist)
        .map_err(|error| error.to_string())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    let result = content.and_then(|content| parse_checklist_interval(&content));
    result.map_err(|reason| format!("Invalid periodic checks metadata at {path}: {reason}"))
}

fn parse_checklist_interval(content: &str) -> Result<u64, String> {
    let yaml = extract_frontmatter_yaml(content).ok_or_else(|| "Missing or malformed YAML frontmatter".to_owned())?;
    let header = format!("---\n{yaml}\n---\n");
    let parsed =
        pi_coding_agent_core::utils::frontmatter::parse_frontmatter(header).map_err(|error| error.to_string())?;
    let frontmatter = parsed.frontmatter;
    if frontmatter.as_object().is_none() {
        return Err("YAML frontmatter must be a mapping".to_owned());
    }
    let valid_type = frontmatter
        .get("type")
        .and_then(JsValue::as_string)
        .is_some_and(|value| !value.trim().is_empty());
    if !valid_type {
        return Err("type must be a nonempty string".to_owned());
    }
    let seconds = frontmatter.get("interval_seconds").and_then(JsValue::as_f64);
    let Some(seconds) =
        seconds.filter(|seconds| seconds.is_finite() && seconds.fract() == 0.0 && seconds.abs() <= MAX_SAFE_INTEGER)
    else {
        return Err("interval_seconds must be a positive finite safe integer".to_owned());
    };
    if seconds <= 0.0 || seconds * MILLIS_PER_SECOND as f64 > MAX_TIMER_MS as f64 {
        return Err(format!(
            "interval_seconds must yield timer milliseconds in 1..{MAX_TIMER_MS}"
        ));
    }
    Ok(seconds as u64 * MILLIS_PER_SECOND)
}

fn extract_frontmatter_yaml(content: &str) -> Option<&str> {
    let after_open = content
        .strip_prefix("---\r\n")
        .or_else(|| content.strip_prefix("---\n"))?;
    let mut offset = 0;
    while offset <= after_open.len() {
        let line_end = after_open[offset..]
            .find('\n')
            .map_or(after_open.len(), |relative| offset + relative);
        let line = &after_open[offset..line_end];
        if line.strip_suffix('\r').unwrap_or(line) == "---" {
            let yaml_end = if offset == 0 { 0 } else { offset - 1 };
            return Some(&after_open[..yaml_end]);
        }
        if line_end == after_open.len() {
            return None;
        }
        offset = line_end + 1;
    }
    None
}

fn audit_prompt(checklist: &Path, parent_session_id: &JsString) -> String {
    let checklist = stringify_js_string(&checklist.display().to_string());
    let parent_session_id = stringify_js_string(&encode_node_string(parent_session_id));
    [
        format!("Perform one read-only, bounded project audit. Reread the current project's checklist at {checklist} for this audit. Follow only the checklist; do not invent unrelated task scope."),
        "Report this project's worktree/disk/build/error/delegation state and host headroom only as requested by the checklist. Count other agents and resource usage when requested. Report missing checklist or unavailable evidence explicitly.".to_owned(),
        "Monitor report only: no nested spawn, no cleanup, no blocking, no cancellation, no steering, no edits or deployment, no builds, no operational mutation. Do not cancel audit children or restart main.".to_owned(),
        format!("Send child findings through send_agent_message with toAgentId \"main\" AND toSessionId {parent_session_id}, the originating parent session ID. Check the tool result and confirm successful delivery; a failed tool call is not delivery. Report delivery failure explicitly; no wait_agent recovery."),
        "Start the findings message with one line \"[periodic-checks: <fact> · <fact> · …]\" that lists each reported fact in a few words, for example \"[periodic-checks: 2 dirty repos · build cache 1.9 GB · 3 agents running]\". Main's chat shows only this line; put details and evidence on the lines after it.".to_owned(),
        "For checklist items about main's behavior, delegation, or child agents, use list_agents for main's agents and search_parent_session_history for main's messages and tool calls. search_current_session_history only searches this audit's own session.".to_owned(),
    ].join("\n")
}

fn stringify_js_string(value: &str) -> String {
    pi_js_compat::js_json::stringify_lossless(&JsValue::String(value.into()))
}

fn assert_audit_dispatched(result: &AgentToolResult) -> Result<(), String> {
    let dispatched =
        result.details.as_ref().and_then(|details| details.get("dispatched")) == Some(&JsValue::Bool(true));
    if result.is_error != Some(true) && dispatched {
        return Ok(());
    }
    let reason = result
        .content
        .iter()
        .filter_map(|content| match content {
            pi_ai::types::TextOrImageContent::Text(text) => Some(encode_node_string(&text.text)),
            pi_ai::types::TextOrImageContent::Image(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    Err(format!("Audit was not dispatched: {reason}"))
}

fn encode_node_string(value: &JsString) -> String {
    pi_js_compat::js_json::encode_node_utf8(value)
}

#[derive(Debug)]
struct RootQueryError {
    message: String,
    cause: Option<String>,
}

impl RootQueryError {
    fn new(message: String) -> Self {
        Self { message, cause: None }
    }
}

struct GitOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn query_project_root(cwd: &JsString) -> Result<PathBuf, RootQueryError> {
    let cwd_path = PathBuf::from(cwd.to_utf8().map_err(|_| {
        RootQueryError::new(format!(
            "Cannot discover Git project root at {}",
            encode_node_string(cwd)
        ))
    })?);
    let output = run_git_rev_parse(&cwd_path).map_err(|cause| RootQueryError {
        message: format!("Cannot discover Git project root at {}", encode_node_string(cwd)),
        cause: Some(cause),
    })?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.success() {
        let root = stdout.trim();
        return Ok(if root.is_empty() { cwd_path } else { PathBuf::from(root) });
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("not a git repository") {
        return Ok(cwd_path);
    }
    let reason = stderr.trim();
    let reason = if reason.is_empty() {
        match output.status.code() {
            Some(status) => format!("git exited with status {status}"),
            None => "git exited with status null".to_owned(),
        }
    } else {
        reason.to_owned()
    };
    Err(RootQueryError::new(format!(
        "Cannot discover Git project root at {}: {reason}",
        encode_node_string(cwd)
    )))
}

fn run_git_rev_parse(cwd: &Path) -> Result<GitOutput, String> {
    let program = find_git_program(cwd).ok_or_else(|| "spawn git ENOENT".to_owned())?;
    run_git_program(cwd, &program)
}

fn run_git_program(cwd: &Path, program: &Path) -> Result<GitOutput, String> {
    let mut child = Command::new(program)
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd)
        .env_clear()
        .envs(pi_js_compat::process_env::vars())
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("spawn git {error}"))?;
    let overflow = Arc::new(AtomicBool::new(false));
    let stdout = capture_stream(
        child.stdout.take().ok_or_else(|| "git stdout unavailable".to_owned())?,
        overflow.clone(),
    );
    let stderr = capture_stream(
        child.stderr.take().ok_or_else(|| "git stderr unavailable".to_owned())?,
        overflow.clone(),
    );
    let status = wait_for_git(&mut child, &overflow)?;
    let stdout = stdout
        .join()
        .map_err(|_| "git stdout reader failed".to_owned())?
        .map_err(|error| error.to_string())?;
    let stderr = stderr
        .join()
        .map_err(|_| "git stderr reader failed".to_owned())?
        .map_err(|error| error.to_string())?;
    if overflow.load(Ordering::Relaxed) {
        return Err("spawnSync git ENOBUFS".to_owned());
    }
    Ok(GitOutput { status, stdout, stderr })
}

fn find_git_program(cwd: &Path) -> Option<PathBuf> {
    let path = pi_js_compat::process_env::get("PATH").unwrap_or_else(|| "/usr/bin:/bin".to_owned());
    let file_names = git_file_names();
    for directory in std::env::split_paths(std::ffi::OsStr::new(&path)) {
        let directory = if directory.as_os_str().is_empty() {
            cwd.to_owned()
        } else if directory.is_absolute() {
            directory
        } else {
            cwd.join(directory)
        };
        for name in &file_names {
            let candidate = directory.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(windows)]
fn git_file_names() -> [&'static str; 2] {
    ["git.exe", "git"]
}

#[cfg(not(windows))]
fn git_file_names() -> [&'static str; 1] {
    ["git"]
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn capture_stream<R: Read + Send + 'static>(
    mut stream: R,
    overflow: Arc<AtomicBool>,
) -> thread::JoinHandle<Result<Vec<u8>, std::io::Error>> {
    thread::spawn(move || {
        let mut output = Vec::new();
        let mut buffer = [0_u8; 8 * 1024];
        loop {
            let count = stream.read(&mut buffer)?;
            if count == 0 {
                return Ok(output);
            }
            let remaining = GIT_MAX_BUFFER.saturating_sub(output.len());
            output.extend_from_slice(&buffer[..count.min(remaining)]);
            if count > remaining {
                overflow.store(true, Ordering::Relaxed);
            }
        }
    })
}

fn kill_and_reap_git(child: &mut Child) -> Result<(), String> {
    if let Err(kill_error) = child.kill() {
        return match child.try_wait() {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(format!("failed to terminate Git process: {kill_error}")),
            Err(wait_error) => Err(format!(
                "failed to terminate Git process: {kill_error}; status check failed: {wait_error}"
            )),
        };
    }
    child
        .wait()
        .map(|_| ())
        .map_err(|error| format!("failed to reap Git process: {error}"))
}

fn append_cleanup_error(reason: &str, cleanup: Result<(), String>) -> String {
    match cleanup {
        Ok(()) => reason.to_owned(),
        Err(error) => format!("{reason}; {error}"),
    }
}

fn wait_for_git(child: &mut Child, overflow: &AtomicBool) -> Result<std::process::ExitStatus, String> {
    let deadline = StdInstant::now() + GIT_TIMEOUT;
    loop {
        if overflow.load(Ordering::Relaxed) {
            let cleanup = kill_and_reap_git(child);
            return Err(append_cleanup_error("spawnSync git ENOBUFS", cleanup));
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if StdInstant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let cleanup = kill_and_reap_git(child);
                return Err(append_cleanup_error("spawnSync git ETIMEDOUT", cleanup));
            }
            Err(error) => {
                let reason = format!("spawnSync git {error}");
                let cleanup = kill_and_reap_git(child);
                return Err(append_cleanup_error(&reason, cleanup));
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("temporary directory");
        let program = directory.path().join("git");
        std::fs::write(&program, "#!/bin/sh\\nexec sleep 10\\n").expect("timeout script");
        let mut permissions = std::fs::metadata(&program).expect("script metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&program, permissions).expect("executable script");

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
