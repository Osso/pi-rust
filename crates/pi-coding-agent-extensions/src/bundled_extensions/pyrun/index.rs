//! Port of `packages/coding-agent/extensions/pyrun/src/index.ts` (non-detached
//! paths plus the shared dispatcher and tool definition).

use pi_js_compat::js_format;
use std::path::Path;
use std::sync::{Arc, Mutex};

use pi_agent_core::AgentToolResult;
use pi_agent_core::harness::types::ThinkingLevel;
use pi_agent_core::uuidv7;
use pi_ai::types::{TextOrImageContent, ToolCallExecution};
use pi_js_compat::{
    js_json as json,
    js_json::{self, JsObject as Map, JsString, JsValue as Value, encode_node_utf8},
};
use pi_tui::components::text::Text;
use pi_tui::tui::ComponentRef;

use crate::bundled_extensions::bwrap::backend::{
    BwrapRunnerCommandOptions, create_bwrap_runner_command, create_bwrap_runner_environment,
    resolve_bwrap_sandbox_profile,
};
use crate::core::extensions::loader::ExtensionFactory;
use crate::core::extensions::types::{
    BoxFuture, CompactOptions, ExtensionApi, ExtensionContext, HandlerError, PrepareExecution, RestartOptions,
    SendUserMessageOptions, ToolDefinition, ToolRenderContext, ToolRenderResultOptions, ToolRenderer,
    ToolResultRenderer, UserMessageContent, UserMessageDelivery, infallible_render_result,
};
use crate::core::permissions::presets::SandboxProfileName;
use crate::core::remote_host::run_remote_tool;
use crate::core::session_manager::{SessionInfo, SessionManager};
use crate::modes::interactive::theme::{Theme, ThemeColor, highlight_code};

use super::eval_tool::{PyrunEvalParams, PyrunPiRequestDispatcher, create_pyrun_eval_executor};
use super::runner::{PiRequest, PyrunRunnerClient, PyrunRunnerOptions, resolve_pyrun_runner_options};

const PYRUN_PROMPT_SNIPPET: &str = "Evaluate Python through the canonical Pyrun JSONL runtime adapter";
const PYRUN_PROMPT_GUIDELINES: [&str; 19] = [
    "Use host to run Pyrun on another pi server machine; cwd can select its working directory.",
    "Each pyrun_eval runs in a fresh Python with an empty ctx. To keep ctx across calls, pass the same session_id; only ctx persists, other globals start empty on each call. A call to a session that is still running fails at once. Omit session_id for one-off calls; never use it to label or describe a call, because each distinct name keeps a Python process alive for up to an hour.",
    "Pi delegates Python/Pyrun runtime semantics to the Pyrun JSONL runner; Pi does not implement helper behavior locally.",
    "Do not use MCP for Pi's built-in pyrun_eval path; use the JSONL runner boundary.",
    "Use pi.footer.snapshot() to read the current Pi footer snapshot inside Pyrun.",
    "Use pi.compact(...) to trigger Pi session compaction from Pyrun.",
    "Use pi.restart(...) to restart Pi and resume the same session from Pyrun.",
    "Use pi.sessions.resume({ path | id | name }) to switch Pi to a target session from Pyrun.",
    "Use pi.models.scoped() to list the current session scoped models for model cycling and pi.models.set(provider, model_id, thinking_level=None) to switch the current session model.",
    "Use pi.tools.call(name, params) to call active Pi tools from Pyrun, and pi.web_search(query) as a web_search shortcut.",
    "Use pi.commands.list() to list slash commands and pi.commands.run(name, args=\"\") to run registered slash commands from Pyrun.",
    "Use Pyrun helpers directly: host, fs, cli, run, http, rg, fd, sqlite, kubectl, tools, text, seq, obj, and hr.",
    "When a bwrap sandbox profile is active, Pyrun executes inside that sandbox and Pi bridge helpers are unavailable.",
    "run.<program>(*args) executes immediately, sends stdout/stderr to the tool output by default, and returns ONLY the exit code (int). Example: `exit_code = run.git('status')`.",
    "cli.<program>(*args) returns a chainable CommandBuilder. cli.* builders forward output and return an exit code by default; use `.capture().run()` only when stdout/stderr or a structured CommandResult must be inspected. Example: `result = cli.git('status').capture().run()`.",
    "Use tools.ssh({ host, user, port, password }) for SSH commands that need password auth; it wraps sshpass automatically.",
    "run.* and cli.*.run() display output through the tool result and return only the exit code. Use cli.*.capture().run() for captured stdout/stderr and structured command results.",
    "Agents MUST NOT rerun the same command only to recover logs; inspect the saved CommandResult/full logs instead.",
    "Do not compose shell strings for Pyrun command helpers; call argv-style helpers instead.",
];

pub const PYRUN_PROMPT_GUIDELINE_COUNT: usize = PYRUN_PROMPT_GUIDELINES.len();

#[derive(Clone, Default)]
pub struct PyrunExtensionOptions {
    pub background_jobs_store: Option<Arc<crate::core::multi_agent_store::MultiAgentStore>>,
    pub bwrap_command: Option<JsString>,
    pub detach_registry: Option<Arc<crate::core::tool_detach_registry::ToolDetachRegistry>>,
    pub pi_request_handlers: Vec<PyrunPiRequestHandler>,
}

/// Native representation of the source dispatcher's callable and optional `dispose` property.
#[derive(Clone)]
pub struct PyrunPiRequestHandler {
    pub dispatch: PyrunPiRequestDispatcher,
    pub dispose: Option<Arc<dyn Fn() -> Result<(), HandlerError> + Send + Sync>>,
}

#[derive(Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PyrunToolDefinitionOptions {
    pub prompt_guidelines: Option<Vec<JsString>>,
    pub prompt_snippet: Option<JsString>,
}

pub type PyrunEvaluate = Arc<
    dyn Fn(
            PyrunEvalParams,
            ExtensionContext,
            Option<super::eval_tool::PyrunProgressUpdateCallback>,
            Option<pi_js_compat::abort::AbortSignal>,
            Option<String>,
        ) -> BoxFuture<'static, Result<AgentToolResult, HandlerError>>
        + Send
        + Sync,
>;

struct ExecutorState {
    evaluate: PyrunEvaluate,
    key: JsString,
    pi_bridge_enabled: bool,
    runner: PyrunRunnerClient,
    runner_options: PyrunRunnerOptions,
}

struct ExecutorSlot {
    state: Mutex<Option<ExecutorState>>,
}

impl ExecutorSlot {
    fn new() -> Self {
        Self {
            state: Mutex::new(None),
        }
    }
}

fn settings_profile(ctx: &ExtensionContext) -> Result<SandboxProfileName, HandlerError> {
    Ok(ctx
        .settings_manager()?
        .and_then(|settings| {
            settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_explicit_sandbox_profile()
        })
        .unwrap_or(SandboxProfileName::FullAccess))
}

fn process_env() -> indexmap::IndexMap<JsString, JsString> {
    pi_js_compat::process_env::vars()
        .into_iter()
        .map(|(key, value)| (key.into(), value.into()))
        .collect()
}

fn create_executor_state(
    ctx: &ExtensionContext,
    dispatch_pi_request: &PyrunPiRequestDispatcher,
    bwrap_command: &JsString,
) -> Result<ExecutorState, HandlerError> {
    let cwd = ctx.cwd()?;
    let profile = resolve_bwrap_sandbox_profile(settings_profile(ctx)?);
    let key = js_format!(
        "{}\0{}",
        profile.map(|profile| profile.as_str()).unwrap_or("full-access"),
        cwd
    );
    let resolved = resolve_pyrun_runner_options(None).map_err(|error| HandlerError::new(error.message()))?;
    let Some(profile) = profile else {
        let runner_options = PyrunRunnerOptions {
            command: Some(resolved.command),
            args: Some(resolved.args),
            cwd: Some(cwd.clone()),
            env: Some(resolved.env.into_iter().collect()),
            ..Default::default()
        };
        let runner = PyrunRunnerClient::new(runner_options.clone());
        let evaluate = create_pyrun_eval_executor(
            runner.clone(),
            Some(Arc::clone(dispatch_pi_request)),
            super::eval_tool::PyrunEvalExecutorOptions::default(),
        );
        return Ok(ExecutorState {
            evaluate,
            key,
            pi_bridge_enabled: true,
            runner,
            runner_options,
        });
    };
    let host_env = process_env();
    let runner_env = create_bwrap_runner_environment(
        &host_env,
        resolved
            .env
            .iter()
            .find(|(key, _)| key == "PYTHONPATH")
            .map(|(_, value)| value),
    );
    let wrapped = create_bwrap_runner_command(BwrapRunnerCommandOptions {
        bwrap_command: bwrap_command.to_owned(),
        cwd: cwd.clone(),
        extra_read_only_paths: None,
        profile,
        runner_args: resolved.args,
        runner_command: resolved.command,
        runner_env: Some(runner_env),
    })
    .map_err(HandlerError::new)?;
    let runner_options = PyrunRunnerOptions {
        args: Some(wrapped.args),
        command: Some(wrapped.command),
        cwd: Some(cwd),
        detached: None,
        env: Some(wrapped.env.into_iter().collect()),
        inherit_env: Some(false),
        inherited_process_group_id: None,
    };
    let runner = PyrunRunnerClient::new(runner_options.clone());
    let evaluate = create_pyrun_eval_executor(
        runner.clone(),
        None,
        super::eval_tool::PyrunEvalExecutorOptions {
            enable_pi_bridge: Some(false),
        },
    );
    Ok(ExecutorState {
        evaluate,
        key,
        pi_bridge_enabled: false,
        runner,
        runner_options,
    })
}

fn executor_for(
    slot: &ExecutorSlot,
    ctx: &ExtensionContext,
    dispatch_pi_request: &PyrunPiRequestDispatcher,
    bwrap_command: &JsString,
) -> Result<(PyrunEvaluate, bool, PyrunRunnerOptions), HandlerError> {
    let cwd = ctx.cwd()?;
    let profile = resolve_bwrap_sandbox_profile(settings_profile(ctx)?);
    let key = js_format!(
        "{}\0{}",
        profile.map(|profile| profile.as_str()).unwrap_or("full-access"),
        cwd
    );
    let mut state = slot.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.as_ref().is_some_and(|state| state.key == key) {
        let state = state.as_ref().expect("state checked");
        return Ok((
            Arc::clone(&state.evaluate),
            state.pi_bridge_enabled,
            state.runner_options.clone(),
        ));
    }
    if let Some(old) = state.take() {
        old.runner.dispose();
    }
    let created = create_executor_state(ctx, dispatch_pi_request, bwrap_command)?;
    let result = (
        Arc::clone(&created.evaluate),
        created.pi_bridge_enabled,
        created.runner_options.clone(),
    );
    *state = Some(created);
    Ok(result)
}

fn dispose_executor(slot: &ExecutorSlot) {
    let old = slot
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(old) = old {
        old.runner.dispose();
    }
}

fn read_string_arg(args: &Value, key: &str) -> Option<JsString> {
    args.get(key).and_then(Value::as_string).cloned()
}

fn format_pyrun_result(text: &JsString, executed: Option<&JsString>, is_error: bool, theme: &Theme) -> JsString {
    let Some(executed) = executed.filter(|executed| !executed.is_empty()) else {
        return theme.fg(ThemeColor::ToolOutput, text);
    };
    if !text.starts_with(executed) {
        let prefix = if is_error && !text.starts_with("Error:") {
            "Error: "
        } else {
            ""
        };
        return theme.fg(ThemeColor::ToolOutput, js_format!("{}{}", prefix, text));
    }
    let newlines = text.units()[executed.len()..]
        .iter()
        .take_while(|unit| **unit == u16::from(b'\n'))
        .count();
    theme.fg(
        ThemeColor::ToolOutput,
        text.slice(executed.len() + newlines, text.len()),
    )
}

fn get_executed_code(details: Option<&Value>) -> Option<JsString> {
    details?.get("executed").and_then(Value::as_string).cloned()
}

fn normalize_restart_params(params: Option<&Value>) -> Result<RestartOptions, HandlerError> {
    let Some(params) = params else {
        return Ok(RestartOptions {
            notice: None,
            process: Some(true),
        });
    };
    if params.is_null() {
        return Ok(RestartOptions {
            notice: None,
            process: Some(true),
        });
    }
    if let Some(notice) = params.as_string() {
        return Ok(RestartOptions {
            notice: Some(notice.to_owned()),
            process: Some(true),
        });
    }
    let Some(record) = params.as_object() else {
        return Err(HandlerError::new(
            "pi.restart requires no argument, a notice string, or { notice } object",
        ));
    };
    let notice = match record.get("notice") {
        Some(Value::String(notice)) => Some(notice.clone()),
        Some(_) => return Err(HandlerError::new("pi.restart notice must be a string")),
        None => None,
    };
    Ok(RestartOptions {
        notice,
        process: Some(true),
    })
}

fn normalize_compact_params(params: Option<&Value>) -> Result<CompactOptions, HandlerError> {
    let Some(params) = params else {
        return Ok(CompactOptions::default());
    };
    if params.is_null() {
        return Ok(CompactOptions::default());
    }
    if let Some(custom_instructions) = params.as_string() {
        return Ok(CompactOptions {
            custom_instructions: Some(custom_instructions.to_owned()),
            on_complete: None,
            on_error: None,
        });
    }
    let Some(record) = params.as_object() else {
        return Err(HandlerError::new(
            "pi.compact requires no argument, a custom instructions string, or { customInstructions } object",
        ));
    };
    let custom_instructions = match record.get("customInstructions") {
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => return Err(HandlerError::new("pi.compact customInstructions must be a string")),
        None => None,
    };
    Ok(CompactOptions {
        custom_instructions,
        on_complete: None,
        on_error: None,
    })
}

#[derive(Debug, Clone, Default)]
struct ResumeSessionParams {
    id: Option<JsString>,
    name: Option<JsString>,
    path: Option<JsString>,
}

fn read_non_empty_string(record: &Map, key: &str) -> Result<Option<JsString>, HandlerError> {
    let Some(value) = record.get(key) else {
        return Ok(None);
    };
    let Some(value) = value.as_string() else {
        return Err(HandlerError::new(format!(
            "pi.sessions.resume {key} must be a non-empty string"
        )));
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(HandlerError::new(format!(
            "pi.sessions.resume {key} must be a non-empty string"
        )));
    }
    Ok(Some(trimmed))
}

#[cfg(test)]
mod lossless_tests {
    use super::*;
    #[test]
    fn result_renderer_strips_executed_units_without_repairing_remaining_output() {
        let theme_path =
            JsString::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent")) + "/theme/dark.json";
        let theme = crate::modes::interactive::theme::load_theme_from_path(
            &theme_path,
            Some(crate::modes::interactive::theme::ColorMode::Truecolor),
        )
        .unwrap();
        let executed = JsString::from("code-") + JsString::from_utf16(vec![0xd800]);
        let output = JsString::from("output-") + JsString::from_utf16(vec![0xdfff]);
        let rendered = format_pyrun_result(&(executed.clone() + "\n\n" + &output), Some(&executed), false, &theme);
        assert_eq!(crate::utils::ansi::strip_ansi(&rendered), output);
    }

    #[test]
    fn resume_name_remains_a_utf16_lookup_value() {
        let params = js_json::parse_lossless(r#"{"name":"session-\ud800"}"#).unwrap();
        let normalized = normalize_resume_session_params(Some(&params)).unwrap();
        assert_eq!(normalized.name, params["name"].as_string().cloned());
    }
}

fn normalize_resume_session_params(params: Option<&Value>) -> Result<ResumeSessionParams, HandlerError> {
    let Some(Value::Object(record)) = params else {
        return Err(HandlerError::new(
            "pi.sessions.resume requires { path }, { id }, or { name }",
        ));
    };
    let target = ResumeSessionParams {
        id: read_non_empty_string(record, "id")?,
        name: read_non_empty_string(record, "name")?,
        path: read_non_empty_string(record, "path")?,
    };
    let target_count = [&target.id, &target.name, &target.path]
        .into_iter()
        .filter(|value| value.is_some())
        .count();
    if target_count != 1 {
        return Err(HandlerError::new(
            "pi.sessions.resume requires exactly one of path, id, or name",
        ));
    }
    Ok(target)
}

fn assert_resume_session_path(path: &JsString) -> Result<JsString, HandlerError> {
    if !Path::new(&encode_node_utf8(path)).is_file() {
        return Err(HandlerError::new(js_format!("Session file does not exist: {}", path)));
    }
    if !path.ends_with(".jsonl") {
        return Err(HandlerError::new(js_format!(
            "Session file must be a .jsonl file: {}",
            path
        )));
    }
    Ok(path.to_owned())
}

fn find_unique_session_match(
    sessions: &[SessionInfo],
    label: &JsString,
    matches: impl Fn(&SessionInfo) -> bool,
) -> Result<SessionInfo, HandlerError> {
    let matched: Vec<&SessionInfo> = sessions.iter().filter(|session| matches(session)).collect();
    match matched.len() {
        0 => Err(HandlerError::new(JsString::from("No session found matching ") + label)),
        1 => Ok(matched[0].clone()),
        _ => Err(HandlerError::new(
            JsString::from("Ambiguous session match for ") + label,
        )),
    }
}

fn list_resolvable_sessions(ctx: &ExtensionContext) -> Result<Vec<SessionInfo>, HandlerError> {
    let session = ctx.session_manager()?;
    let (cwd, session_dir) = {
        let manager = session;
        (manager.get_cwd().to_owned(), manager.get_session_dir().to_owned())
    };
    let control_db_path = ctx.control_db_path()?;
    let local = SessionManager::list(&cwd, Some(&session_dir), None, control_db_path.as_ref())
        .map_err(|error| HandlerError::new(error.message()))?;
    let all = SessionManager::list_all(None, None, control_db_path.as_ref())
        .map_err(|error| HandlerError::new(error.message()))?;
    let mut merged: indexmap::IndexMap<JsString, SessionInfo> = indexmap::IndexMap::new();
    for session in local.into_iter().chain(all) {
        merged.insert(session.path.clone(), session);
    }
    Ok(merged.into_values().collect())
}

fn resolve_resume_session_file(params: &ResumeSessionParams, ctx: &ExtensionContext) -> Result<JsString, HandlerError> {
    if let Some(path) = &params.path {
        let cwd = ctx.cwd()?;
        let resolved = crate::utils::paths::resolve_path(path, &cwd, &Default::default())
            .map_err(|error| HandlerError::new(error.message()))?;
        return assert_resume_session_path(&resolved);
    }
    let sessions = list_resolvable_sessions(ctx)?;
    if let Some(name) = &params.name {
        return Ok(
            find_unique_session_match(&sessions, &(JsString::from("name '") + name + "'"), |session| {
                session.name.as_ref() == Some(name)
            })?
            .path,
        );
    }
    let Some(id) = &params.id else {
        return Err(HandlerError::new(
            "pi.sessions.resume requires { path }, { id }, or { name }",
        ));
    };
    let exact_matches: Vec<&SessionInfo> = sessions.iter().filter(|session| id == &session.id).collect();
    if exact_matches.len() == 1 {
        return Ok(exact_matches[0].path.clone());
    }
    if exact_matches.len() > 1 {
        return Err(HandlerError::new(
            JsString::from("Ambiguous session match for id '") + id + "'",
        ));
    }
    Ok(
        find_unique_session_match(&sessions, &(JsString::from("id '") + id + "'"), |session| {
            session.id.starts_with(id)
        })?
        .path,
    )
}

fn list_scoped_models(ctx: &ExtensionContext) -> Result<Value, HandlerError> {
    let scoped = ctx.scoped_models()?;
    let models: Vec<Value> = scoped
        .into_iter()
        .map(|scoped| {
            let mut model = Map::new();
            model.insert("id".into(), Value::String(scoped.model.id.clone().into()));
            if !scoped.model.name.is_empty() {
                model.insert("name".into(), Value::String(scoped.model.name.clone()));
            }
            model.insert(
                "provider".into(),
                Value::String(scoped.model.provider.to_string().into()),
            );
            if let Some(thinking_level) = scoped.thinking_level {
                model.insert(
                    "thinkingLevel".into(),
                    Value::String(thinking_level.as_str().to_owned().into()),
                );
            }
            Value::Object(model)
        })
        .collect();
    Ok(Value::Array(models))
}

async fn set_session_model(
    params: Option<&Value>,
    pi: &ExtensionApi,
    ctx: &ExtensionContext,
) -> Result<Value, HandlerError> {
    let Some(Value::Object(record)) = params else {
        return Err(HandlerError::new(
            "pi.models.set requires { provider, id, thinkingLevel? }",
        ));
    };
    let provider = record
        .get("provider")
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default();
    if provider.trim().is_empty() {
        return Err(HandlerError::new("pi.models.set requires a non-empty provider"));
    }
    let id = record.get("id").and_then(Value::as_string).cloned().unwrap_or_default();
    if id.trim().is_empty() {
        return Err(HandlerError::new("pi.models.set requires a non-empty id"));
    }
    let thinking_level = match record.get("thinkingLevel") {
        Some(Value::String(value)) => Some(
            value
                .to_utf8()
                .ok()
                .as_deref()
                .and_then(ThinkingLevel::parse)
                .ok_or_else(|| {
                    HandlerError::new(
                        "pi.models.set thinkingLevel must be off, minimal, low, medium, high, xhigh, max, or ultra",
                    )
                })?,
        ),
        Some(_) => {
            return Err(HandlerError::new(
                "pi.models.set thinkingLevel must be off, minimal, low, medium, high, xhigh, max, or ultra",
            ));
        }
        None => None,
    };
    let provider = provider.trim().to_owned();
    let id = id.trim().to_owned();
    let model = ctx
        .model_registry()?
        .get_available()?
        .into_iter()
        .find(|model| provider == model.provider.as_str() && id == model.id)
        .ok_or_else(|| {
            HandlerError::new(JsString::from("Model not found or not authenticated: ") + &provider + "/" + &id)
        })?;
    if !pi.set_model(model.clone()).await? {
        return Err(HandlerError::new(
            JsString::from("No API key for ") + &provider + "/" + &id,
        ));
    }
    if let Some(level) = thinking_level {
        pi.set_thinking_level(level)?;
    }
    let mut result = Map::new();
    result.insert("model".into(), js_json::to_value(&model).unwrap_or(Value::Null));
    if let Some(level) = thinking_level {
        result.insert("thinkingLevel".into(), Value::String(level.as_str().to_owned().into()));
    }
    Ok(Value::Object(result))
}

fn normalize_tool_call_params(params: Option<&Value>) -> Result<(String, Value), HandlerError> {
    let Some(Value::Object(record)) = params else {
        return Err(HandlerError::new("pi.tools.call requires { name, params }"));
    };
    let name = record.get("name").or_else(|| record.get("toolName"));
    let Some(name) = name.and_then(Value::as_string) else {
        return Err(HandlerError::new("pi.tools.call requires a non-empty tool name"));
    };
    let name = name.trim();
    if name.is_empty() {
        return Err(HandlerError::new("pi.tools.call requires a non-empty tool name"));
    }
    Ok((
        name.to_utf8().map_err(|error| HandlerError::new(error.to_string()))?,
        record.get("params").cloned().unwrap_or(Value::Null),
    ))
}

fn normalize_command_run_params(params: Option<&Value>) -> Result<(JsString, JsString), HandlerError> {
    let Some(Value::Object(record)) = params else {
        return Err(HandlerError::new("pi.commands.run requires { name, args }"));
    };
    let Some(name) = record.get("name").and_then(Value::as_string) else {
        return Err(HandlerError::new("pi.commands.run requires a non-empty command name"));
    };
    let name = name.trim();
    if name.is_empty() {
        return Err(HandlerError::new("pi.commands.run requires a non-empty command name"));
    }
    let args = match record.get("args") {
        Some(Value::String(args)) => args.clone(),
        Some(_) => return Err(HandlerError::new("pi.commands.run args must be a string when provided")),
        None => JsString::default(),
    };
    Ok((name, args))
}

fn normalize_message_params(params: Option<&Value>) -> Result<(JsString, Option<UserMessageDelivery>), HandlerError> {
    let Some(params) = params else {
        return Err(HandlerError::new(
            "pi.messages.enqueue requires a message string or { message } object",
        ));
    };
    if let Some(message) = params.as_string() {
        return Ok((message.to_owned(), None));
    }
    let Some(record) = params.as_object() else {
        return Err(HandlerError::new(
            "pi.messages.enqueue requires a message string or { message } object",
        ));
    };
    let Some(message) = record.get("message").and_then(Value::as_string) else {
        return Err(HandlerError::new("pi.messages.enqueue requires a string message"));
    };
    let deliver_as = match record.get("deliverAs").and_then(Value::as_string) {
        Some(value) if value == "steer" => Some(UserMessageDelivery::Steer),
        Some(value) if value == "followUp" => Some(UserMessageDelivery::FollowUp),
        _ => None,
    };
    Ok((message.to_owned(), deliver_as))
}

async fn dispatch_builtin_pyrun_request(
    request: &PiRequest,
    pi: &ExtensionApi,
    ctx: &ExtensionContext,
    signal: Option<pi_js_compat::abort::AbortSignal>,
    active_tool_call_id: Option<&str>,
) -> Result<Option<Value>, HandlerError> {
    match request.method.to_utf8().as_deref() {
        Ok("models.scoped") => Ok(Some(list_scoped_models(ctx)?)),
        Ok("models.set") => Ok(Some(set_session_model(Some(&request.params), pi, ctx).await?)),
        Ok("tools.call") => {
            let (name, params) = normalize_tool_call_params(Some(&request.params))?;
            let result = pi
                .call_tool(name, params, signal, active_tool_call_id.map(str::to_owned))
                .await?;
            Ok(Some(js_json::to_value(&result).unwrap_or(Value::Null)))
        }
        Ok("commands.list") => Ok(Some(js_json::to_value(&pi.get_commands()?).unwrap_or(Value::Null))),
        Ok("compact") => {
            ctx.compact(Some(normalize_compact_params(Some(&request.params))?))?;
            Ok(Some(json!({"started": true})))
        }
        Ok("messages.enqueue") => {
            let (message, deliver_as) = normalize_message_params(Some(&request.params))?;
            pi.send_user_message(
                UserMessageContent::Text(message),
                Some(SendUserMessageOptions {
                    deliver_as,
                    expand_prompt_templates: None,
                }),
            )?;
            Ok(Some(json!({"enqueued": true})))
        }
        Ok("restart") => {
            let future = ctx.restart(Some(normalize_restart_params(Some(&request.params))?))?;
            future.await?;
            Ok(Some(json!({"started": true})))
        }
        Ok("sessions.resume") => {
            let params = normalize_resume_session_params(Some(&request.params))?;
            let session_file = resolve_resume_session_file(&params, ctx)?;
            let result = ctx.switch_session(session_file, None).await?;
            Ok(Some(json!({
                "cancelled": result.cancelled,
                "resumed": !result.cancelled
            })))
        }
        _ => Ok(None),
    }
}

fn agent_message_tool(method: &JsString) -> Option<&'static str> {
    match method.to_utf8().as_deref() {
        Ok("agents.send_message") => Some("send_agent_message"),
        Ok("agents.steer") => Some("steer_agent"),
        _ => None,
    }
}

/// Frozen dispatcher: a failed tool result or a failed message status throws the joined text content.
fn agent_message_result(result: AgentToolResult) -> Result<Option<Value>, HandlerError> {
    let failed_status = result
        .details
        .as_ref()
        .and_then(|details| details.get("message"))
        .and_then(|message| message.get("status"))
        .and_then(Value::as_string)
        .is_some_and(|status| status == "failed");
    if result.is_error == Some(true) || failed_status {
        let texts: Vec<JsString> = result
            .content
            .iter()
            .filter_map(|item| match item {
                TextOrImageContent::Text(text) => Some(text.text.clone()),
                _ => None,
            })
            .collect();
        return Err(HandlerError::new(JsString::join(texts.iter(), "\n")));
    }
    Ok(result.details)
}

fn required_agent_bridge_tool(method: &JsString) -> Option<&'static str> {
    match method.to_utf8().as_deref() {
        Ok("agents.spawn") => Some("spawn_agent"),
        Ok("agents.wait") => Some("wait_agent"),
        Ok("agents.attachSession") => Some("attach_session_agent"),
        Ok("agents.list") => Some("list_agents"),
        Ok("agents.current" | "agents.select") => Some("agent_viewer"),
        Ok("messages.send") => Some("send_agent_message"),
        _ => None,
    }
}

/// `createPyrunPiDispatcher`.
pub fn create_pyrun_pi_dispatcher(pi: &ExtensionApi, options: &PyrunExtensionOptions) -> PyrunPiRequestDispatcher {
    let pi = pi.clone();
    let handlers = options.pi_request_handlers.clone();
    Arc::new(move |request, ctx, signal, active_tool_call_id| {
        let pi = pi.clone();
        let handlers = handlers.clone();
        Box::pin(async move {
            let requires_supervisor = request.method.starts_with("agents.")
                || request.method == "messages.send"
                || request.method == "sessions.resume";
            if ctx.no_supervisor()? && requires_supervisor {
                return Err(HandlerError::new(js_format!(
                    "Pi API {} is unavailable in standalone worker mode",
                    request.method
                )));
            }
            if let Some(tool) = agent_message_tool(&request.method) {
                let result = pi
                    .call_tool(tool.to_owned(), request.params.clone(), signal, active_tool_call_id)
                    .await?;
                return agent_message_result(result);
            }
            if request.method == "commands.run" {
                let (name, args) = normalize_command_run_params(Some(&request.params))?;
                return pi.call_command(name, Some(args)).await;
            }
            if let Some(result) =
                dispatch_builtin_pyrun_request(&request, &pi, &ctx, signal.clone(), active_tool_call_id.as_deref())
                    .await?
            {
                return Ok(Some(result));
            }
            if let Some(required) = required_agent_bridge_tool(&request.method)
                && !pi.get_active_tools()?.iter().any(|tool| tool == required)
            {
                return Err(HandlerError::new(format!("Tool is not active: {required}")));
            }
            for handler in &handlers {
                let result = (handler.dispatch)(
                    request.clone(),
                    ctx.clone(),
                    signal.clone(),
                    active_tool_call_id.clone(),
                )
                .await?;
                if result.is_some() {
                    return Ok(result);
                }
            }
            Err(HandlerError::new(pi_js_compat::js_format!(
                "Pi capability is unavailable: {}",
                request.method
            )))
        }) as BoxFuture<'static, Result<Option<Value>, HandlerError>>
    })
}

fn pyrun_parameters() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "host": {"type":"string", "description":"pi server host ID; omit to run on this machine."},
            "cwd": {"type":"string", "description":"Working directory on the remote host; defaults to the current cwd."},
            "code": {"type": "string", "description": "Python source to evaluate."},
            "session_id": {"type": "string", "description": "Name of a Pyrun session whose Python process and ctx persist across calls in this Pi session; other globals start empty on each call, so keep values in ctx. Omit unless a later call reuses this ctx: it is not a label, and each name keeps a Python process for up to an hour."}
        },
        "required": ["code"]
    })
}

fn update_existing_text(context: &ToolRenderContext, text: JsString) -> Option<ComponentRef> {
    let component = context.last_component.clone()?;
    {
        let mut borrowed = component.try_borrow_mut().ok()?;
        let existing = borrowed.as_any_mut()?.downcast_mut::<Text>()?;
        existing.set_text(text);
    }
    Some(component)
}

fn render_call(args: &Value, theme: &Theme, context: &ToolRenderContext) -> Result<ComponentRef, HandlerError> {
    let session_id = read_string_arg(args, "session_id");
    let label = match session_id {
        Some(session_id) if !session_id.is_empty() && session_id != "default" => {
            js_format!("pyrun_eval({})", session_id)
        }
        _ => "pyrun_eval".into(),
    };
    let code = read_string_arg(args, "code");
    let highlighted = code
        .as_ref()
        .filter(|code| !code.is_empty())
        .map(|code| highlight_code(code, Some(&"python".into())).map(|lines| JsString::join(lines, "\n")))
        .transpose()?;
    let text = match highlighted {
        Some(highlighted) => js_format!("{}\n{}", theme.bold(&label), highlighted),
        None => theme.bold(&label),
    };
    if let Some(component) = update_existing_text(context, text.clone()) {
        return Ok(component);
    }
    Ok(std::rc::Rc::new(std::cell::RefCell::new(Text::new(text, 0, 0))) as ComponentRef)
}

fn render_result(
    result: &AgentToolResult,
    _options: &ToolRenderResultOptions,
    theme: &Theme,
    context: &ToolRenderContext,
) -> ComponentRef {
    let output = JsString::join(
        result
            .content
            .iter()
            .filter_map(|item| match item {
                TextOrImageContent::Text(text) => Some(text.text.clone()),
                TextOrImageContent::Image(_) => None,
            })
            .collect::<Vec<_>>(),
        "\n",
    );
    let executed = get_executed_code(result.details.as_ref()).or_else(|| read_string_arg(&context.args, "code"));
    let text = format_pyrun_result(&output, executed.as_ref(), context.is_error, theme);
    if let Some(component) = update_existing_text(context, text.clone()) {
        return component;
    }
    std::rc::Rc::new(std::cell::RefCell::new(Text::new(text, 0, 0))) as ComponentRef
}

/// `createPyrunToolDefinition`.
pub fn create_pyrun_tool_definition(evaluate: PyrunEvaluate, options: PyrunToolDefinitionOptions) -> ToolDefinition {
    let execute = Arc::new(
        move |_tool_call_id: String, params: Value, signal, on_update, ctx: Option<ExtensionContext>| {
            let evaluate = Arc::clone(&evaluate);
            Box::pin(async move {
                let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
                let params = PyrunEvalParams {
                    code: params
                        .get("code")
                        .and_then(Value::as_string)
                        .cloned()
                        .unwrap_or_default(),
                    session_id: params.get("session_id").and_then(Value::as_string).cloned(),
                    host: params.get("host").and_then(Value::as_string).cloned(),
                    cwd: params.get("cwd").and_then(Value::as_string).cloned(),
                };
                evaluate(params, ctx, on_update, signal, Some(_tool_call_id)).await
            }) as BoxFuture<'static, Result<AgentToolResult, HandlerError>>
        },
    );
    let prepare_execution: PrepareExecution =
        Arc::new(|_tool_call_id, _signal, _ctx| Box::pin(async { Ok(Some(ToolCallExecution { agent_id: uuidv7() })) }));
    let render_call: ToolRenderer = Arc::new(render_call);
    let render_result: ToolResultRenderer = infallible_render_result(render_result);
    ToolDefinition {
        name: "pyrun_eval".into(),
        label: "Pyrun Eval".into(),
        description: "Evaluate Python/Pyrun code locally or on a pi server host through the canonical Pyrun JSONL runtime adapter.".into(),
        prompt_snippet: Some(options.prompt_snippet.unwrap_or_else(|| PYRUN_PROMPT_SNIPPET.into())),
        prompt_guidelines: Some(
            options
                .prompt_guidelines
                .unwrap_or_else(|| PYRUN_PROMPT_GUIDELINES.iter().map(|line| (*line).into()).collect()),
        ),
        approval_required: Some(true),
        approval_kind: None,
        parameters: pyrun_parameters(),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: Some(prepare_execution),
        execution_mode: None,
        execute,
        render_call: Some(render_call),
        render_result: Some(render_result),
    }
}

fn register_detached_pyrun_bridge(pi: &ExtensionApi, dispatch: PyrunPiRequestDispatcher) -> Result<(), HandlerError> {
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
    use super::detached_bridge::{
        BridgeRequestState, ValidateDetachedPyrunBridgeRequestInput, parse_detached_pyrun_bridge_request,
        read_bridge_request_state,
    };
    let Some(request) = parse_detached_pyrun_bridge_request(&event.message) else {
        return Ok(crate::core::extensions::types::RuntimeMailboxEventResult { handled: false });
    };
    let control_db_path = ctx
        .control_db_path()?
        .filter(|path| !path.is_empty())
        .ok_or_else(|| HandlerError::new("Detached Pyrun bridge requires the control database"))?;
    let session_path = &event.message.store_ref.session_path;
    let state = read_bridge_request_state(ValidateDetachedPyrunBridgeRequestInput {
        control_db_path: &control_db_path,
        message: &event.message,
        request: &request,
        session_path,
        supervisor_session_id: &ctx.session_manager()?.get_session_id(),
    })
    .map_err(HandlerError::new)?;
    match state {
        BridgeRequestState::Running => {}
        // The job settled after queueing this request; its runner can no longer receive a reply.
        BridgeRequestState::Terminal => {
            return Ok(crate::core::extensions::types::RuntimeMailboxEventResult { handled: true });
        }
        BridgeRequestState::Invalid => {
            return Err(HandlerError::new(
                JsString::from("Detached Pyrun bridge request is stale or foreign: ") + &request.request_id,
            ));
        }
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

async fn respond_to_detached_pyrun_bridge_request(
    control_db_path: &JsString,
    ctx: &ExtensionContext,
    dispatch: &PyrunPiRequestDispatcher,
    request: &super::detached_bridge::DetachedPyrunBridgeRequest,
    session_path: &JsString,
    supervisor: &crate::core::session_control_db::RuntimeMailboxAddress,
) -> Result<(), HandlerError> {
    use super::detached_bridge::{EnqueueDetachedPyrunBridgeResponseInput, enqueue_detached_pyrun_bridge_response};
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

async fn evaluate_remote_pyrun(
    params: &PyrunEvalParams,
    ctx: &ExtensionContext,
    signal: Option<&pi_js_compat::abort::AbortSignal>,
) -> Result<Option<AgentToolResult>, HandlerError> {
    let cwd = match &params.cwd {
        Some(cwd) => cwd.clone(),
        None => ctx.cwd()?,
    };
    let host = params.host.clone().map(Value::String);
    let mut forwarded = Map::from([("code".into(), Value::String(params.code.clone()))]);
    if let Some(session_id) = params.session_id.as_ref().filter(|session_id| !session_id.is_empty()) {
        forwarded.insert("session_id".into(), Value::String(session_id.clone()));
    }
    run_remote_tool(ctx, host.as_ref(), cwd, "pyrun_eval", Value::Object(forwarded), signal).await
}

/// `pyrunExtension`.
pub fn install_pyrun_extension(pi: &ExtensionApi, options: PyrunExtensionOptions) -> Result<(), HandlerError> {
    let command = super::runner::resolve_pyrun_runner_command(None);
    if !crate::utils::executable::is_executable_available(&command, &Default::default())
        .map_err(|error| HandlerError::new(error.message.clone()))?
    {
        return Ok(());
    }
    let dispatch_pi_request = create_pyrun_pi_dispatcher(pi, &options);
    register_detached_pyrun_bridge(pi, dispatch_pi_request.clone())?;
    let bwrap_command = options
        .bwrap_command
        .clone()
        .or_else(|| pi_js_compat::process_env::get("PI_BWRAP_COMMAND").map(JsString::from))
        .unwrap_or_else(|| "bwrap".into());
    let slot = Arc::new(ExecutorSlot::new());
    let slot_for_evaluate = Arc::clone(&slot);
    let dispatch_for_evaluate = Arc::clone(&dispatch_pi_request);
    let options_for_evaluate = options.clone();
    let evaluate: PyrunEvaluate = Arc::new(move |params, ctx, on_update, signal, tool_call_id| {
        let slot = Arc::clone(&slot_for_evaluate);
        let dispatch = Arc::clone(&dispatch_for_evaluate);
        let options = options_for_evaluate.clone();
        let bwrap_command = bwrap_command.clone();
        Box::pin(async move {
            if let Some(remote) = evaluate_remote_pyrun(&params, &ctx, signal.as_ref()).await? {
                return Ok(remote);
            }
            let (evaluate, _pi_bridge, _runner_options) = executor_for(&slot, &ctx, &dispatch, &bwrap_command)?;
            let store = match options.background_jobs_store {
                Some(store) => Some(store),
                None => ctx.multi_agent_store()?,
            };
            let detach_registry = match options.detach_registry {
                Some(registry) => Some(registry),
                None => ctx.tool_detach_registry()?,
            };
            let persisted_store = store.filter(|store| store.get_persistence_target().is_some());
            let agent_id = ctx.tool_execution_agent_id.clone().map(JsString::from);
            let (Some(store), Some(detach_registry), Some(agent_id)) = (persisted_store, detach_registry, agent_id)
            else {
                return evaluate(params, ctx, on_update, signal, tool_call_id).await;
            };
            super::detached_evaluation::run_durable_detachable_pyrun_evaluation(
                super::detached_evaluation::DurablePyrunEvaluationInput {
                    agent_id: Some(agent_id),
                    ctx,
                    detach_registry,
                    dispatch_pi_request: dispatch,
                    on_update,
                    params,
                    pi_bridge_enabled: _pi_bridge,
                    tool_call_id: tool_call_id.map(JsString::from),
                    runner_options: _runner_options,
                    signal,
                    store,
                },
            )
            .await
        }) as BoxFuture<'static, Result<AgentToolResult, HandlerError>>
    });
    pi.register_tool(create_pyrun_tool_definition(evaluate, Default::default()))?;
    let slot_for_shutdown = Arc::clone(&slot);
    let handlers_for_shutdown = options.pi_request_handlers.clone();
    pi.on_session_shutdown(move |_event, _ctx| {
        let slot = Arc::clone(&slot_for_shutdown);
        let handlers = handlers_for_shutdown.clone();
        Box::pin(async move {
            dispose_executor(&slot);
            for handler in handlers {
                if let Some(dispose) = handler.dispose {
                    dispose()?;
                }
            }
            Ok(None)
        }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
    })?;
    Ok(())
}

#[cfg(test)]
mod native_command_tests {
    use super::*;

    #[test]
    fn local_command_names_and_arguments_preserve_unpaired_units() {
        let params = js_json::parse_lossless(r#"{"name":"  command-\ud800  ","args":"arg-\udfff"}"#).unwrap();
        let (name, args) = normalize_command_run_params(Some(&params)).unwrap();
        assert_eq!(name, JsString::from("command-") + JsString::from_utf16(vec![0xd800]));
        assert_eq!(args, JsString::from("arg-") + JsString::from_utf16(vec![0xdfff]));
    }
}

/// Registered factory for `<first-party:pyrun>`.
pub fn pyrun_extension_factory(options: PyrunExtensionOptions) -> ExtensionFactory {
    Arc::new(move |pi| {
        let result = install_pyrun_extension(pi, options.clone());
        Box::pin(async move { result })
    })
}
